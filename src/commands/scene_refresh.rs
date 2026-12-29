//! One opt-in TVDB identity per schedule. A read has no side effects until its
//! complete mapping and outcome can be published in the same transaction.
use super::*;
use crate::metadata::{
    MetadataClient, MetadataError,
    scene::{Mapping, Number},
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const INTERVAL_SECONDS: i64 = 3 * 60 * 60;
const MAX_EPISODES: usize = 10_000;
const MAX_RETRY_SECONDS: i64 = 24 * 60 * 60;

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct SceneRefreshUpdate {
    tvdb_id: i64,
    enabled: bool,
    revision: Uuid,
}

#[derive(Serialize, ts_rs::TS)]
pub struct SceneRefreshSchedule {
    series_id: i64,
    tvdb_id: Option<i64>,
    scene_numbering: bool,
    enabled: bool,
    revision: Uuid,
    interval_seconds: i64,
    next_run_at: Option<i64>,
    running: bool,
    started_at: Option<i64>,
    completed_at: Option<i64>,
    outcome: Option<String>,
    mapped: i64,
}

pub(super) fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route(
            "/api/v1/tv/scene-refresh/{series_id}",
            get(status).put(update),
        )
        .layer(DefaultBodyLimit::max(1024))
        .with_state(db)
}

async fn read(c: &Connection, id: i64) -> Result<SceneRefreshSchedule> {
    if !(1..=MAX_REVISION).contains(&id) {
        return Err(bad());
    }
    let row = c.query("SELECT s.tvdb_id,l.use_scene_numbering,r.revision,
        CASE WHEN r.running=0 THEN r.next_run_at END,r.running,r.started_at,r.completed_at,r.outcome,r.mapped,
        r.tvdb_id IS NOT NULL
        FROM series s LEFT JOIN library_settings l ON l.series_id=s.id
        JOIN scene_refresh_schedules r ON r.series_id=s.id WHERE s.id=?",[id]).await?
        .next().await?.ok_or(Error(StatusCode::NOT_FOUND,"series_not_found"))?;
    Ok(SceneRefreshSchedule {
        series_id: id,
        tvdb_id: row
            .get::<Option<i64>>(0)?
            .filter(|v| (1..=i64::from(i32::MAX)).contains(v)),
        scene_numbering: row.get::<Option<i64>>(1)? == Some(1),
        enabled: row.get::<i64>(9)? == 1,
        revision: Uuid::parse_str(&row.get::<String>(2)?).map_err(|_| bad())?,
        interval_seconds: INTERVAL_SECONDS,
        next_run_at: row.get(3)?,
        running: row.get::<i64>(4)? == 1,
        started_at: row.get(5)?,
        completed_at: row.get(6)?,
        outcome: row.get(7)?,
        mapped: row.get(8)?,
    })
}

async fn status(
    State(db): State<Arc<Database>>,
    Path(id): Path<i64>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<SceneRefreshSchedule>> {
    q.map_err(|_| bad())?;
    bounded(read(&*connection(&db).await?, id).await?)
}

async fn update(
    State(db): State<Arc<Database>>,
    Path(id): Path<i64>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    body: std::result::Result<Json<SceneRefreshUpdate>, JsonRejection>,
) -> Result<Json<SceneRefreshSchedule>> {
    q.map_err(|_| bad())?;
    let Json(input) = body.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let current = read(&tx, id).await?;
        if current.tvdb_id != Some(input.tvdb_id)
            || !current.scene_numbering
            || current.revision != input.revision
        {
            return Err(Error(StatusCode::CONFLICT, "scene_refresh_target_changed"));
        }
        if input.enabled != current.enabled {
            // Replacing the row also retires any outstanding claim and its outcome.
            tx.execute(
                "INSERT OR REPLACE INTO scene_refresh_schedules(series_id,tvdb_id,revision,next_run_at)
                 VALUES(?,?,?,?)",
                params![
                    id,
                    input.enabled.then_some(input.tvdb_id),
                    Uuid::new_v4().to_string(),
                    input.enabled.then(now).transpose()?,
                ],
            )
            .await?;
        }
        bounded(read(&tx, id).await?)
    }
    .await;
    finish(tx, result).await
}

pub(super) struct Claim {
    revision: Uuid,
    series: i64,
    tvdb: i64,
}

pub(super) async fn claim(c: &Connection, revision: Uuid, timestamp: i64) -> Result<Claim> {
    let row = c
        .query(
            "UPDATE scene_refresh_schedules SET running=1,started_at=?
         WHERE revision=? AND running=0 RETURNING series_id,tvdb_id",
            params![timestamp, revision.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(conflict)?;
    let task = format!("scene-{}", row.get::<i64>(0)?);
    if c.execute("UPDATE system_task_passes SET status='running',started_at=? WHERE task=? AND status='queued'",
        params![timestamp,task.clone()]).await?==0 {
        c.execute("INSERT INTO system_task_passes(id,task,status,created_at,started_at) VALUES(?1,?2,'running',?3,?3)",
            params![Uuid::new_v4().to_string(),task,timestamp]).await?;
    }
    Ok(Claim {
        revision,
        series: row.get(0)?,
        tvdb: row.get(1)?,
    })
}

pub(super) async fn recover(c: &Connection, timestamp: i64, code: &str) -> Result<()> {
    // An interrupted read cannot have committed a partial mapping. Use the normal
    // interval after interruption to avoid hammering the service across restarts.
    c.execute(
        "UPDATE scene_refresh_schedules SET running=0,completed_at=?,next_run_at=?,outcome=?,mapped=0
         WHERE running=1",
        params![timestamp, timestamp + INTERVAL_SECONDS, code],
    ).await?;
    Ok(())
}

type Coordinate = (u16, u16);

fn index(
    rows: Vec<Mapping>,
) -> std::result::Result<BTreeMap<Coordinate, (Number, Number)>, &'static str> {
    if rows.is_empty() || rows.len() > MAX_EPISODES {
        return Err("unresolved");
    }
    let mut catalog = BTreeMap::new();
    let mut scenes = BTreeSet::new();
    let mut absolutes = BTreeSet::new();
    for row in rows {
        let (Some(tvdb), Some(scene)) = (row.tvdb, row.scene) else {
            return Err("unresolved");
        };
        if scene.episode == 0 || tvdb.episode == 0 || scene.absolute == Some(0) {
            return Err("unresolved");
        }
        if !scenes.insert((scene.season, scene.episode))
            || scene.absolute.is_some_and(|v| !absolutes.insert(v))
            || catalog
                .insert((tvdb.season, tvdb.episode), (tvdb, scene))
                .is_some()
        {
            return Err("ambiguous");
        }
    }
    Ok(catalog)
}

async fn publish(
    c: &Connection,
    series: i64,
    mut catalog: BTreeMap<Coordinate, (Number, Number)>,
) -> Result<(&'static str, i64)> {
    let mut episodes = c
        .query(
            "SELECT id,season,number,absolute_episode_number,scene_absolute_episode_number,
               scene_season_number,scene_episode_number,unverified_scene_numbering
             FROM episodes WHERE series_id=? ORDER BY season,number LIMIT 10001",
            [series],
        )
        .await?;
    let mapped = catalog.len() as i64;
    let mut updates = Vec::with_capacity(catalog.len());
    while let Some(row) = episodes.next().await? {
        let (Ok(season), Ok(episode)) = (
            u16::try_from(row.get::<i64>(1)?),
            u16::try_from(row.get::<i64>(2)?),
        ) else {
            return Ok(("unresolved", 0));
        };
        let Some((tvdb, scene)) = catalog.remove(&(season, episode)) else {
            return Ok(("unresolved", 0));
        };
        if let (Some(a), Some(b)) = (tvdb.absolute, row.get::<Option<i64>>(3)?)
            && i64::from(a) != b
        {
            return Ok(("unresolved", 0));
        }
        // Missing evidence cannot remove an earlier absolute number.
        if scene.absolute.is_none() && row.get::<Option<i64>>(4)?.is_some() {
            return Ok(("unresolved", 0));
        }
        if row.get::<Option<i64>>(4)? == scene.absolute.map(i64::from)
            && row.get::<Option<i64>>(5)? == Some(i64::from(scene.season))
            && row.get::<Option<i64>>(6)? == Some(i64::from(scene.episode))
            && row.get::<Option<i64>>(7)? == Some(0)
        {
            continue;
        }
        updates.push((
            row.get::<i64>(0)?,
            scene.season,
            scene.episode,
            scene.absolute,
        ));
    }
    drop(episodes);
    if !catalog.is_empty() {
        return Ok(("unresolved", 0));
    }
    if updates.is_empty() {
        return Ok(("succeeded", mapped));
    }
    let body = serde_json::to_string(&updates).map_err(|_| bad())?;
    // Use rowid lookups for this set. Letting the planner lead with the series
    // index can scan every JSON coordinate once per episode.
    let written = c.execute(
        "UPDATE episodes NOT INDEXED SET scene_season_number=json_extract(j.value,'$[1]'),
             scene_episode_number=json_extract(j.value,'$[2]'),
             scene_absolute_episode_number=json_extract(j.value,'$[3]'),unverified_scene_numbering=0
         FROM json_each(?) AS j WHERE episodes.id=json_extract(j.value,'$[0]') AND episodes.series_id=?",
        params![body, series],
    ).await?;
    if written != updates.len() as u64 {
        return Err(conflict());
    }
    Ok(("succeeded", mapped))
}

pub(super) async fn run(db: &Database, client: &MetadataClient, job: Claim) -> Result<()> {
    let mut delay = INTERVAL_SECONDS;
    let indexed = match client.scene_mappings(job.tvdb).await {
        Ok(rows) => index(rows),
        Err(MetadataError::RateLimited(retry)) => {
            delay = delay.max(i64::from(retry.unwrap_or(0)).min(MAX_RETRY_SECONDS));
            Err("rate_limited")
        }
        Err(MetadataError::NotFound | MetadataError::InvalidInput) => Err("unresolved"),
        Err(MetadataError::InvalidResponse) => Err("invalid_response"),
        Err(_) => Err("unavailable"),
    };
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        // A disabled, replaced or retargeted schedule can no longer publish.
        let current = tx
            .query(
                "SELECT 1 FROM scene_refresh_schedules r JOIN series s ON s.id=r.series_id
             JOIN library_settings l ON l.series_id=s.id
             WHERE r.revision=? AND r.running=1 AND r.series_id=? AND r.tvdb_id=?
               AND s.tvdb_id=r.tvdb_id AND l.use_scene_numbering=1",
                params![job.revision.to_string(), job.series, job.tvdb],
            )
            .await?
            .next()
            .await?;
        if current.is_none() {
            return Ok(());
        }
        let (code, mapped) = match indexed {
            Ok(catalog) => publish(&tx, job.series, catalog).await?,
            Err(code) => (code, 0),
        };
        let completed = now()?;
        let changed = tx
            .execute(
                "UPDATE scene_refresh_schedules
             SET running=0,completed_at=?,next_run_at=?,outcome=?,mapped=?
             WHERE revision=? AND running=1",
                params![
                    completed,
                    completed + delay,
                    code,
                    mapped,
                    job.revision.to_string()
                ],
            )
            .await?;
        if changed != 1 {
            return Err(conflict());
        }
        Ok(())
    }
    .await;
    finish(tx, result).await
}

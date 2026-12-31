//! The library sweep covers TVDB identities without a dedicated refresh schedule.
//! Both paths recheck identity and revision after the network reads.
use super::*;
use crate::metadata::{
    MetadataClient, MetadataError,
    scene::{Mapping, Number, replace_aliases},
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
    revision: String,
    series: i64,
    tvdb: i64,
    dedicated: bool,
}

pub(super) async fn scheduled(db: &Database, client: &MetadataClient) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(INTERVAL_SECONDS as u64));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if let Err(e) = sweep(db, client).await {
            eprintln!("event=scene_sweep_error code={}", e.1);
        }
    }
}

async fn sweep(db: &Database, client: &MetadataClient) -> Result<()> {
    // Keyset walk to a fixed high-water mark; never keep a reader open over HTTP.
    let end: i64 = connection(db)
        .await?
        .query("SELECT coalesce(max(id),0) FROM series", ())
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get(0)?;
    let mut after = 0;
    loop {
        let mut page = Vec::new();
        {
            let c = connection(db).await?;
            let mut rows = c.query(
                "SELECT s.id,s.tvdb_id,r.revision FROM series s JOIN scene_refresh_schedules r ON r.series_id=s.id
                 WHERE s.id>? AND s.id<=? AND s.tvdb_id BETWEEN 1 AND 2147483647
                 AND r.tvdb_id IS NULL ORDER BY s.id LIMIT 64",
                params![after,end],
            ).await?;
            while let Some(row) = rows.next().await? {
                after = row.get::<i64>(0)?;
                page.push(Claim {
                    revision: row.get(2)?,
                    series: after,
                    tvdb: row.get(1)?,
                    dedicated: false,
                });
            }
        }
        if page.is_empty() {
            return Ok(());
        }
        for job in page {
            if let Err(e) = run(db, client, job).await {
                eprintln!("event=scene_series_error code={}", e.1);
            }
        }
    }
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
        revision: revision.to_string(),
        series: row.get(0)?,
        tvdb: row.get(1)?,
        dedicated: true,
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

struct Catalog {
    numbers: BTreeMap<Coordinate, (Number, Number)>,
    scenes: BTreeSet<(i64, i64)>,
    absolutes: BTreeSet<u32>,
}

fn index(rows: Vec<Mapping>) -> std::result::Result<Catalog, &'static str> {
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
        if !scenes.insert((i64::from(scene.season), i64::from(scene.episode)))
            || scene.absolute.is_some_and(|v| !absolutes.insert(v))
            || catalog
                .insert((tvdb.season, tvdb.episode), (tvdb, scene))
                .is_some()
        {
            return Err("ambiguous");
        }
    }
    Ok(Catalog {
        numbers: catalog,
        scenes,
        absolutes,
    })
}

async fn publish(c: &Connection, series: i64, mut catalog: Catalog) -> Result<(&'static str, i64)> {
    let mut episodes = c
        .query(
            "SELECT id,season,number,absolute_episode_number,scene_absolute_episode_number,
               scene_season_number,scene_episode_number,unverified_scene_numbering
             FROM episodes WHERE series_id=? ORDER BY season,number LIMIT 10001",
            [series],
        )
        .await?;
    let mapped = catalog.numbers.len() as i64;
    let mut updates = Vec::with_capacity(catalog.numbers.len());
    let mut visited = 0;
    while let Some(row) = episodes.next().await? {
        let (Ok(season), Ok(episode)) = (
            u16::try_from(row.get::<i64>(1)?),
            u16::try_from(row.get::<i64>(2)?),
        ) else {
            return Ok(("unresolved", 0));
        };
        // A provider may not know the latest episodes yet. Only accept a
        // contiguous prefix; never clear an unmapped suffix or bridge a gap.
        visited += 1;
        if visited > MAX_EPISODES {
            return Ok(("unresolved", 0));
        }
        if catalog.numbers.is_empty() {
            let pair = row.get::<Option<i64>>(5)?.zip(row.get::<Option<i64>>(6)?);
            if pair.is_some_and(|p| catalog.scenes.contains(&p))
                || row
                    .get::<Option<u32>>(4)?
                    .is_some_and(|n| catalog.absolutes.contains(&n))
            {
                return Ok(("ambiguous", 0));
            }
            continue;
        }
        let Some((tvdb, scene)) = catalog.numbers.remove(&(season, episode)) else {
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
    if !catalog.numbers.is_empty() {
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
        Err(MetadataError::NotFound) => Err("not_found"),
        Err(MetadataError::InvalidInput) => Err("unresolved"),
        Err(MetadataError::InvalidResponse) => Err("invalid_response"),
        Err(_) => Err("unavailable"),
    };
    let aliases = if matches!(indexed, Err("rate_limited")) {
        None
    } else {
        match client.scene_aliases(job.tvdb).await {
            Ok(list) => Some(list),
            Err(MetadataError::RateLimited(retry)) => {
                delay = delay.max(i64::from(retry.unwrap_or(0)).min(MAX_RETRY_SECONDS));
                None
            }
            Err(_) => None,
        }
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
             LEFT JOIN library_settings l ON l.series_id=s.id
             WHERE r.revision=? AND r.series_id=? AND s.tvdb_id=? AND r.running=?
               AND ((r.running=1 AND r.tvdb_id=s.tvdb_id AND l.use_scene_numbering=1)
                 OR (r.running=0 AND r.tvdb_id IS NULL))",
                params![job.revision.as_str(), job.series, job.tvdb, job.dedicated],
            )
            .await?
            .next()
            .await?;
        if current.is_none() {
            return Ok(());
        }
        if let Some(list) = &aliases {
            replace_aliases(&tx, job.series, "xem", list).await?;
        }
        let (code, mapped) = match indexed {
            Ok(catalog) => publish(&tx, job.series, catalog).await?,
            Err("not_found") if aliases.is_some_and(|list| !list.is_empty()) => ("succeeded", 0),
            Err("not_found") => ("unresolved", 0),
            Err(code) => (code, 0),
        };
        if !job.dedicated {
            return Ok(());
        }
        let completed = now()?;
        let changed = tx
            .execute(
                "UPDATE scene_refresh_schedules
             SET running=0,completed_at=?,next_run_at=?,outcome=?,mapped=?
             WHERE revision=? AND running=1",
                params![completed, completed + delay, code, mapped, job.revision],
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::State, routing::get};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockState {
        mode: AtomicUsize,
    }

    async fn mock_map_all(State(s): State<Arc<MockState>>) -> axum::response::Response {
        if s.mode.load(Ordering::SeqCst) == 2 {
            return Json(json!({"result":"failure","message":"no episode mapping"}))
                .into_response();
        }
        Json(json!({
            "result": "success",
            "data": [
                {"tvdb":{"season":1,"episode":1,"absolute":1},"scene":{"season":2,"episode":5,"absolute":51},"anidb":{"season":1,"episode":1}}
            ]
        }))
        .into_response()
    }

    async fn mock_map_names(State(s): State<Arc<MockState>>) -> axum::response::Response {
        match s.mode.load(Ordering::SeqCst) {
            1 => Json(json!({
                "result": "success",
                "data": {"101": [{"Harbor Updated": 2}]}
            }))
            .into_response(),
            _ => Json(json!({
                "result": "success",
                "data": {"101": [{"Harbor Scene Name": -1}, {"Harbor S2": 2}]}
            }))
            .into_response(),
        }
    }

    #[tokio::test]
    async fn library_sweep_loads_prefixes_and_searchable_names_without_opt_in() {
        let dir = std::env::temp_dir().join(format!("hrrdarr-sweep-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Database::open_local(dir.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,100,'First','/first'),(2,101,'Harbor','/harbor'),(3,102,'Last','/last');
             INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering) VALUES('tv',2,'standard',0);
             INSERT INTO seasons(series_id,number) VALUES(1,1),(2,1);
             INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'First'),(2,2,1,1,'Pilot'),(3,2,1,2,'Next');",
        ).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let app = Router::new()
                .route("/map/all", get(|state: State<Arc<MockState>>, uri: axum::http::Uri| async move {
                    if uri.query().unwrap().ends_with("id=102") {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    mock_map_all(state).await
                }))
                .route(
                    "/map/allNames",
                    get(|uri: axum::http::Uri| async move {
                        if uri.query().unwrap().ends_with("id=100") {
                            return StatusCode::SERVICE_UNAVAILABLE.into_response();
                        }
                        Json(json!({"result":"success","data":{"101":[{"Harbor Scene Name":-1}],"102":["Last Alternate"]}}))
                            .into_response()
                    }),
                )
                .with_state(Arc::new(MockState {
                    mode: AtomicUsize::new(0),
                }));
            axum::serve(listener, app).await.unwrap();
        });
        let client = MetadataClient::with_origins(&origin, &origin).unwrap();
        sweep(&db, &client).await.unwrap();
        server.abort();
        let row = c
            .query(
                "SELECT count(*) FROM episodes WHERE scene_episode_number=5 AND number=1",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 2);
        assert_eq!(
            crate::metadata::scene::series_search_aliases(&c, 3, "Last", None, 16)
                .await
                .unwrap(),
            ["Last Alternate"]
        );
        let (request, _) =
            crate::search::target_request(&c, &crate::db::MediaTarget::Episode(2), 0, 0, 100)
                .await
                .unwrap();
        assert!(
            matches!(request, crate::providers::indexer::IndexerSearch::Tv { aliases, .. } if aliases == ["Harbor Scene Name"])
        );
        let parsed = crate::parse::Titles::load(&db, true)
            .await
            .unwrap()
            .tv("Harbor.Scene.Name.S01E01.1080p.WEB-DL".into())
            .await
            .unwrap();
        assert_eq!(parsed.series.unwrap().id, 2);
        assert_eq!(parsed.episodes[0].id, 2);
        drop(c);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn scene_refresh_persists_refreshes_and_rolls_back_series_scene_aliases() {
        let dir = std::env::temp_dir().join(format!("hrrdarr-scene-refresh-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Arc::new(Database::open_local(dir.join("db")).await.unwrap());
        let state = Arc::new(MockState {
            mode: AtomicUsize::new(0),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let app = Router::new()
                .route("/map/all", get(mock_map_all))
                .route("/map/allNames", get(mock_map_names))
                .with_state(state);
            axum::serve(listener, app).await.unwrap();
        });
        let client = MetadataClient::with_origins(&origin, &origin).unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/harbor');
             INSERT INTO seasons(series_id,number) VALUES(1,1);
             INSERT INTO episodes(id,series_id,season,number,title,absolute_episode_number) VALUES(1,1,1,1,'Pilot',1);
             INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering) VALUES('tv',1,'standard',1);
             INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source) VALUES(1,'Manual Keep','manualkeep',NULL,'manual');",
        )
        .await
        .unwrap();
        let rev = Uuid::new_v4();
        c.execute(
            "INSERT OR REPLACE INTO scene_refresh_schedules(series_id,tvdb_id,revision,next_run_at) VALUES(1,101,?,0)",
            [rev.to_string()],
        )
        .await
        .unwrap();
        let claimed = claim(&c, rev, 100).await.unwrap();
        run(&db, &client, claimed).await.unwrap();

        let sched = read(&c, 1).await.unwrap();
        assert_eq!(sched.outcome.as_deref(), Some("succeeded"));
        assert_eq!(sched.mapped, 1);
        let mut rows = c
            .query(
                "SELECT alias,scene_season,source FROM series_scene_aliases WHERE series_id=1 ORDER BY source,alias",
                (),
            )
            .await
            .unwrap();
        let mut got = Vec::new();
        while let Some(r) = rows.next().await.unwrap() {
            got.push((
                r.get::<String>(0).unwrap(),
                r.get::<Option<i64>>(1).unwrap(),
                r.get::<String>(2).unwrap(),
            ));
        }
        drop(rows);
        assert_eq!(
            got,
            vec![
                ("Manual Keep".into(), None, "manual".into()),
                ("Harbor S2".into(), Some(2), "xem".into()),
                ("Harbor Scene Name".into(), Some(-1), "xem".into()),
            ]
        );
        server.abort();
        let _ = server.await;
        drop(c);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

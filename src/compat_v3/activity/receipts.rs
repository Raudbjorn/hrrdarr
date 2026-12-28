//! A snapshot download ID is not authority to fail a live job. Only expose
//! actionable IDs for native observations, pinned to the retained refresh
//! command, client revision, failure policy, receipt and typed target.
use super::*;
use crate::commands::failures::{MarkFailedInput, mark_observed_failed};
use axum::extract::Path;
use libsql::{Connection, params};
use uuid::Uuid;

const MAX_ROWS: i64 = 4096;
const OBSERVATIONS: &str = "
 SELECT r.id,r.client_id,r.client_revision,r.movie_id,e.episode_id,r.series_id,
        r.observed_hash,r.title,r.updated_at,s.command_id,p.revision,f.failed_at
 FROM rss_candidates r
 LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
 LEFT JOIN download_refresh_snapshots s ON s.provider_id=r.client_id
    AND s.media_type=r.media_type AND s.provider_revision=r.client_revision
 LEFT JOIN download_failure_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
 LEFT JOIN download_failures f ON f.candidate_id=r.id
 WHERE r.status='observed' AND r.media_type=?1 AND (?2 IS NULL OR r.observed_hash=?2)
 AND EXISTS (SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id)
 ORDER BY r.id,e.episode_id LIMIT ?3";

struct Receipt {
    key: String,
    input: Option<MarkFailedInput>,
    series: Option<i64>,
    episode: Option<i64>,
    movie: Option<i64>,
    hash: String,
    title: String,
    at: i64,
    failed: Option<i64>,
}
fn parse(raw: String) -> Result<Uuid> {
    raw.parse().map_err(|_| unavailable())
}

fn receipt(row: libsql::Row, app: &Application) -> Result<Receipt> {
    let receipt_id = parse(row.get(0)?)?;
    let provider_id = parse(row.get(1)?)?;
    let provider_revision: i64 = row.get(2)?;
    let movie = row.get(3)?;
    let episode = row.get(4)?;
    let series = row.get(5)?;
    let target = match (app.is_tv(), series, episode, movie) {
        (true, Some(_), Some(id), None) => MediaTarget::Episode(id),
        (false, None, None, Some(id)) => MediaTarget::Movie(id),
        _ => return Err(unavailable()),
    };
    let hash: String = row.get(6)?;
    let command = row.get::<Option<String>>(9)?.map(parse).transpose()?;
    let policy_revision = row.get(10)?;
    let key = ids::digest(&(
        "receipt",
        receipt_id,
        provider_id,
        provider_revision,
        &target,
        &hash,
        command,
        policy_revision,
    ))?;
    let input = command.map(|command_id| MarkFailedInput {
        receipt_id,
        provider_id,
        provider_revision,
        media_type: app.domain,
        target,
        command_id,
        policy_revision,
        confirm: true,
    });
    Ok(Receipt {
        key,
        input,
        series,
        episode,
        movie,
        hash,
        title: row.get(7)?,
        at: row.get(8)?,
        failed: row.get(11)?,
    })
}

pub(super) async fn fail(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: Filters,
    body: axum::body::Bytes,
) -> Result<StatusCode> {
    Args::new(query)?.finish()?;
    let id = parse_id(&raw)?;
    if id <= 0 || !body.is_empty() {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let key:String=c.query("SELECT identity_hash FROM v3_wire_ids WHERE id=? AND resource='history' AND media_type=?",params![id,app.media()]).await?.next().await?.ok_or_else(missing)?.get(0)?;
    let mut rows = c
        .query(
            OBSERVATIONS,
            params![app.media(), None::<String>, MAX_ROWS + 1],
        )
        .await?;
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        count += 1;
        if count > MAX_ROWS {
            return Err(unavailable());
        }
        let observed = receipt(row, &app)?;
        if observed.key == key {
            drop(rows);
            drop(c);
            let input = observed.input.ok_or(Failure::new(StatusCode::CONFLICT))?;
            mark_observed_failed(app.db, input)
                .await
                .map_err(Failure::native)?;
            return Ok(StatusCode::OK);
        }
    }
    Err(missing())
}

type Events = Vec<(chrono::DateTime<chrono::Utc>, String, Value)>;

fn date(seconds: i64) -> Result<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp(seconds, 0).ok_or_else(unavailable)
}
fn target(
    row: &mut Value,
    series: Option<i64>,
    episode: Option<i64>,
    movie: Option<i64>,
) -> Result<()> {
    if let (Some(s), Some(e)) = (series, episode) {
        row["seriesId"] = json!(wire_id(s)?);
        row["episodeId"] = json!(wire_id(e)?);
    } else {
        row["movieId"] = json!(wire_id(movie.ok_or_else(unavailable)?)?);
    }
    Ok(())
}

pub(super) async fn by_download(
    app: &Application,
    page: Page,
    download: String,
    event_types: Option<&[i64]>,
    embeds: Embeds,
) -> Result {
    if download.is_empty()
        || download.len() > 256
        || !download
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let mut events = vec![];
    snapshots(&tx, app, &download, &mut events, event_types).await?;
    let mut rows = tx
        .query(OBSERVATIONS, params![app.media(), download, MAX_ROWS + 1])
        .await?;
    let mut scanned = 0usize;
    while let Some(row) = rows.next().await? {
        scanned += 1;
        if scanned > MAX_ROWS as usize {
            return Err(unavailable());
        }
        let r = receipt(row, app)?;
        let mut record =
            json!({"eventType":"grabbed","sourceTitle":r.title,"downloadId":r.hash,"data":{}});
        target(&mut record, r.series, r.episode, r.movie)?;
        if let Some(failed) = r.failed
            && et_allows(event_types, 4)
        {
            let mut failure = record.clone();
            failure["eventType"] = json!("downloadFailed");
            events.push((
                date(failed)?,
                ids::digest(&("failure", &r.key, failed))?,
                failure,
            ));
        }
        if et_allows(event_types, 1) {
            events.push((date(r.at)?, r.key, record));
        }
        if events.len() > MAX_ROWS as usize {
            return Err(unavailable());
        }
    }
    drop(rows);
    tx.commit().await?;
    events.sort_by(|a, b| {
        let newest = b.0.cmp(&a.0);
        (if page.asc { newest.reverse() } else { newest }).then_with(|| a.1.cmp(&b.1))
    });
    let total = events.len() as i64;
    let items = events
        .into_iter()
        .skip(page.offset as usize)
        .take(page.limit as usize)
        .map(|(time, key, mut record)| {
            record["date"] = json!(time.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true));
            (key, record)
        })
        .collect();
    page.render(app, Resource::History, total, items, embeds)
        .await
}

async fn snapshots(
    c: &Connection,
    app: &Application,
    download: &str,
    events: &mut Events,
    event_types: Option<&[i64]>,
) -> Result<()> {
    use crate::snapshots::Application as Source;
    let (source, media) = if app.is_tv() {
        (Source::Sonarr, "episode")
    } else {
        (Source::Radarr, "movie")
    };
    let type_filter = match event_types {
        Some(types) => format!(
            " AND h.source_event_type IN ({})",
            types
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        None => String::new(),
    };
    let mut rows=c.query(&format!("SELECT h.fingerprint,h.source_id,h.event_type,h.source_title,h.occurred_at,e.series_id,h.episode_id,h.movie_id
      FROM snapshot_history_events h LEFT JOIN episodes e ON e.id=h.episode_id
      WHERE h.media_type=? AND h.download_id=?{type_filter} LIMIT ?"),params![media,download,MAX_ROWS+1]).await?;
    while let Some(row) = rows.next().await? {
        if events.len() >= MAX_ROWS as usize {
            return Err(unavailable());
        }
        let id = history::SourceHistoryIdentity {
            application: source,
            fingerprint: row.get(0)?,
            source_id: row.get(1)?,
        };
        let event: Event =
            serde_json::from_value(json!(row.get::<String>(2)?)).map_err(|_| unavailable())?;
        let timestamp =
            chrono::NaiveDateTime::parse_from_str(&row.get::<String>(4)?, "%Y-%m-%d %H:%M:%S%.f")
                .map_err(|_| unavailable())?
                .and_utc();
        let mut record = json!({"eventType":label(event,app.is_tv()),"sourceTitle":row.get::<Option<String>>(3)?,"downloadId":download,"data":{}});
        target(&mut record, row.get(5)?, row.get(6)?, row.get(7)?)?;
        events.push((timestamp, ids::digest(&("snapshot", id))?, record));
    }
    Ok(())
}

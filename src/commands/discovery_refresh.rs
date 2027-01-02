//! RefreshDiscovery (issue #122): fetches the remote movie discovery sources (the metadata
//! service's trending and popular lists, and the recommendations of library movies) and replaces
//! the feed snapshot in one transaction. Page reads never contact the service; they read the
//! snapshot and its revision. One active command at a time (unique index); a run completes within
//! one worker slice bounded by [`RUN_BUDGET`]. A source that fails keeps its previous snapshot rows
//! and fetch time, so a partial outage ages that source instead of erasing its suggestions.
use super::*;
use crate::metadata::{
    DiscoveryCandidate, MetadataClient, MetadataError,
    discovery::{MAX_BULK_CHUNK, MAX_BULK_IDS},
};
use std::collections::BTreeMap;

/// Wall time a run may spend on the network before it stops starting requests. The worker's idle
/// deadline is longer, and each request has its own transport timeout.
const RUN_BUDGET: std::time::Duration = std::time::Duration::from_secs(25);
/// Interrupted runs are retried until this many attempts, then fail as `interrupted`.
const MAX_ATTEMPTS: i64 = 3;
const RETAINED_TERMINAL: i64 = 20;
/// Recommended identities resolved per refresh, strongest first.
const MAX_RECOMMENDED: usize = MAX_BULK_IDS;
/// Snapshot rows across all sources: each source is bounded to one hundred entries.
const MAX_SNAPSHOT_ROWS: i64 = 300;
/// A snapshot older than this is stale. Compatibility reads queue a refresh for a stale or missing
/// snapshot; the native UI shows the age and offers the refresh instead.
pub(crate) const STALE_SECONDS: i64 = 24 * 60 * 60;

#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryRefreshName {
    RefreshDiscovery,
}
#[derive(Clone, Copy, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryRefreshOrigin {
    Manual,
    Automatic,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryRefreshInput {}
#[derive(Serialize, ts_rs::TS)]
pub struct DiscoveryRefreshCommand {
    pub id: Uuid,
    pub name: DiscoveryRefreshName,
    pub origin: DiscoveryRefreshOrigin,
    pub status: CommandStatus,
    pub attempts: i64,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub error_code: Option<String>,
    /// Candidates each source supplied in this run; null when the source failed or was skipped.
    pub trending: Option<i64>,
    pub popular: Option<i64>,
    pub recommendations: Option<i64>,
}
const COLUMNS: &str = "id,origin,status,attempts,created_at,started_at,completed_at,error_code,trending,popular,recommendations";
fn row(r: libsql::Row) -> Result<DiscoveryRefreshCommand> {
    Ok(DiscoveryRefreshCommand {
        id: Uuid::parse_str(&r.get::<String>(0)?).map_err(|_| bad())?,
        name: DiscoveryRefreshName::RefreshDiscovery,
        origin: match r.get::<String>(1)?.as_str() {
            "manual" => DiscoveryRefreshOrigin::Manual,
            "automatic" => DiscoveryRefreshOrigin::Automatic,
            _ => return Err(bad()),
        },
        status: CommandStatus::parse(&r.get::<String>(2)?)?,
        attempts: r.get(3)?,
        created_at: r.get(4)?,
        started_at: r.get(5)?,
        completed_at: r.get(6)?,
        error_code: r.get(7)?,
        trending: r.get(8)?,
        popular: r.get(9)?,
        recommendations: r.get(10)?,
    })
}
async fn read(c: &Connection, id: Uuid) -> Result<DiscoveryRefreshCommand> {
    row(c
        .query(
            &format!("SELECT {COLUMNS} FROM discovery_refresh_commands WHERE id=?"),
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(
            StatusCode::NOT_FOUND,
            "discovery_refresh_command_not_found",
        ))?)
}
/// The queued or running refresh, if any.
pub(crate) async fn active(c: &Connection) -> Result<Option<DiscoveryRefreshCommand>> {
    c.query(
        &format!(
            "SELECT {COLUMNS} FROM discovery_refresh_commands WHERE status IN ('queued','running')"
        ),
        (),
    )
    .await?
    .next()
    .await?
    .map(row)
    .transpose()
}
pub(super) fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route(
            "/api/v1/movies/discover/refresh-commands",
            get(list).post(create),
        )
        .route("/api/v1/movies/discover/refresh-commands/{id}", get(detail))
        .layer(DefaultBodyLimit::max(1024))
        .with_state(db)
}
/// Returns the active refresh, or queues one. The caller owns the transaction.
pub(crate) async fn enqueue(
    c: &Connection,
    origin: DiscoveryRefreshOrigin,
    timestamp: i64,
) -> Result<DiscoveryRefreshCommand> {
    if let Some(command) = active(c).await? {
        return Ok(command);
    }
    let id = Uuid::new_v4();
    let origin = match origin {
        DiscoveryRefreshOrigin::Manual => "manual",
        DiscoveryRefreshOrigin::Automatic => "automatic",
    };
    c.execute(
        "INSERT INTO discovery_refresh_commands(id,name,origin,status,next_attempt_at,created_at)VALUES(?,'refresh_discovery',?,'queued',?,?)",
        params![id.to_string(), origin, timestamp, timestamp],
    )
    .await?;
    read(c, id).await
}
/// Queues an automatic refresh when the snapshot is missing or stale and none is active or started
/// within the stale interval, so a failing source is retried once per interval rather than on every
/// read. Used by compatibility reads that must not contact the service themselves.
pub(crate) async fn request_if_stale(db: &Database) -> Result<()> {
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let timestamp = now()?;
        let stale = tx
            .query(
                "SELECT NOT EXISTS(SELECT 1 FROM movie_discovery_feed WHERE refreshed_at>?1) AND NOT EXISTS(SELECT 1 FROM discovery_refresh_commands WHERE status IN ('queued','running') OR started_at>?1)",
                [timestamp - STALE_SECONDS],
            )
            .await?
            .next()
            .await?
            .ok_or_else(bad)?
            .get::<i64>(0)?
            == 1;
        if stale {
            enqueue(&tx, DiscoveryRefreshOrigin::Automatic, timestamp).await?;
        }
        Ok(())
    }
    .await;
    finish(tx, outcome).await
}
async fn create(
    State(db): State<Arc<Database>>,
    input: std::result::Result<Json<DiscoveryRefreshInput>, JsonRejection>,
) -> Result<(StatusCode, Json<DiscoveryRefreshCommand>)> {
    let _ = input.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome =
        async { bounded(enqueue(&tx, DiscoveryRefreshOrigin::Manual, now()?).await?) }.await;
    Ok((StatusCode::ACCEPTED, finish(tx, outcome).await?))
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "DiscoveryRefreshQuery", optional_fields)]
pub struct ListParams {
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
}
async fn list(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<ListParams>, QueryRejection>,
) -> Result<Json<ApiPage<DiscoveryRefreshCommand>>> {
    let q = q.map_err(|_| bad())?.0;
    if !(1..=100).contains(&q.limit) {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let total = c
        .query("SELECT count(*) FROM discovery_refresh_commands", ())
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get(0)?;
    let mut rows = c
        .query(
            &format!(
                "SELECT {COLUMNS} FROM discovery_refresh_commands ORDER BY created_at DESC,id DESC LIMIT ? OFFSET ?"
            ),
            params![i64::from(q.limit), i64::from(q.offset)],
        )
        .await?;
    let mut items = vec![];
    while let Some(r) = rows.next().await? {
        items.push(row(r)?);
    }
    bounded(ApiPage {
        items,
        total,
        limit: q.limit,
        offset: q.offset,
    })
}
async fn detail(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
) -> Result<Json<DiscoveryRefreshCommand>> {
    bounded(
        read(
            &*connection(&db).await?,
            Uuid::parse_str(&id).map_err(|_| bad())?,
        )
        .await?,
    )
}
/// Inside the worker's claim transaction: once discovery has a snapshot, refresh it when it is a
/// day old. Before the first manual or compatibility-requested refresh nothing is fetched. Artwork
/// sources recorded from the feed expire after seven days unless recorded again, so the interval
/// must stay well below that. A run started within the interval is not repeated, which limits an
/// outage to one attempt per interval.
pub(super) async fn schedule_due(c: &Connection, timestamp: i64) -> Result<()> {
    let due = c
        .query(
            "SELECT EXISTS(SELECT 1 FROM movie_discovery_feed WHERE refreshed_at<=?1) AND NOT EXISTS(SELECT 1 FROM discovery_refresh_commands WHERE status IN ('queued','running') OR started_at>?1)",
            [timestamp - STALE_SECONDS],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get::<i64>(0)?;
    if due == 1 {
        enqueue(c, DiscoveryRefreshOrigin::Automatic, timestamp).await?;
    }
    Ok(())
}
/// Claims the queued refresh the worker selected through the shared priority ordering.
pub(super) async fn claim(
    c: &Connection,
    id: Uuid,
    timestamp: i64,
) -> Result<DiscoveryRefreshCommand> {
    c.execute(
        "UPDATE discovery_refresh_commands SET status='running',attempts=attempts+1,started_at=COALESCE(started_at,?),error_code=NULL WHERE id=? AND status='queued'",
        params![timestamp, id.to_string()],
    )
    .await?;
    read(c, id).await
}
/// A run interrupted before its snapshot commit is repeated from the start; nothing was written.
/// A run that exhausts its attempts settles as failed and is pruned like any other settled run.
pub(super) async fn recover(c: &Connection, timestamp: i64, code: &str) -> Result<()> {
    let _ = code;
    c.execute(
        "UPDATE discovery_refresh_commands SET status=CASE WHEN attempts<?1 THEN 'queued' ELSE 'failed' END,next_attempt_at=?2,completed_at=CASE WHEN attempts<?1 THEN NULL ELSE ?2 END,error_code=CASE WHEN attempts<?1 THEN NULL ELSE 'interrupted' END WHERE status='running'",
        params![MAX_ATTEMPTS, timestamp],
    )
    .await?;
    retain(c).await
}
/// Keeps the newest [`RETAINED_TERMINAL`] settled commands.
async fn retain(c: &Connection) -> Result<()> {
    c.execute(
        "DELETE FROM discovery_refresh_commands WHERE status IN ('succeeded','failed') AND id NOT IN (SELECT id FROM discovery_refresh_commands WHERE status IN ('succeeded','failed') ORDER BY created_at DESC,id DESC LIMIT ?)",
        [RETAINED_TERMINAL],
    )
    .await?;
    Ok(())
}

/// One snapshot row while a refresh merges sources in memory.
#[derive(Default)]
struct Row {
    title: String,
    year: Option<i64>,
    imdb_id: Option<String>,
    poster_url: Option<String>,
    fanart_url: Option<String>,
    overview: Option<String>,
    runtime: Option<i64>,
    in_cinemas: Option<String>,
    status: Option<String>,
    certification: Option<String>,
    certification_country: Option<String>,
    studio: Option<String>,
    genres_json: Option<String>,
    ratings_json: Option<String>,
    trending: Option<i64>,
    popular: Option<i64>,
    recommendation: Option<i64>,
    recommended_by: i64,
}
impl Row {
    fn facts(&mut self, movie: &DiscoveryCandidate) {
        self.title = movie.title.clone();
        self.year = movie.year;
        self.imdb_id = movie.imdb_id.clone();
        self.poster_url = movie.poster_url.clone();
        self.fanart_url = movie.fanart_url.clone();
        if movie.overview.is_some() {
            self.overview = movie.overview.clone();
        }
        if movie.runtime.is_some() {
            self.runtime = movie.runtime;
        }
        if movie.in_cinemas.is_some() {
            self.in_cinemas = movie.in_cinemas.clone();
        }
        if movie.status.is_some() {
            self.status = movie.status.clone();
        }
        if self.certification_country.as_deref() != Some(movie.certification_country.as_str()) {
            self.certification = None;
            self.certification_country = Some(movie.certification_country.clone());
        }
        if let Some(cert) = &movie.certification {
            self.certification = cert.clone();
            self.certification_country = Some(movie.certification_country.clone());
        }
        if movie.studio.is_some() {
            self.studio = movie.studio.clone();
        }
        if let Some(genres) = &movie.genres
            && let Ok(encoded) = serde_json::to_string(genres)
            && encoded.len() <= 65_536
        {
            self.genres_json = Some(encoded);
        }
        if let Some(ratings) = &movie.ratings {
            if ratings.is_empty() {
                self.ratings_json = Some("[]".into());
            } else if let Ok(encoded) = serde_json::to_string(ratings)
                && encoded.len() <= 8_192
            {
                self.ratings_json = Some(encoded);
            }
        }
    }
}
/// Sources fetched by one run; `None` keeps that source's previous snapshot.
#[derive(Default)]
struct Fetched {
    country: String,
    trending: Option<Vec<DiscoveryCandidate>>,
    popular: Option<Vec<DiscoveryCandidate>>,
    recommendations: Option<Vec<(DiscoveryCandidate, i64)>>,
    /// Some provider request succeeded. An empty recommendation set needs no request, so it
    /// alone never makes a run successful.
    contacted: bool,
}
fn source<T>(name: &str, result: std::result::Result<T, MetadataError>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!(
                "event=discovery_source_failed source={name} kind={:?}",
                std::mem::discriminant(&error)
            );
            None
        }
    }
}
/// Identities recommended by library movies, strongest first: the number of library movies that
/// recommend each, then its best position. Library and excluded titles are left out.
async fn recommended(c: &Connection) -> Result<Vec<(i64, i64)>> {
    let mut rows = c
        .query(
            "SELECT r.tmdb_id,count(DISTINCT m.id) FROM movie_recommendations r JOIN movies m ON m.metadata_id=r.metadata_id
             WHERE NOT EXISTS(SELECT 1 FROM movie_metadata d JOIN movies x ON x.metadata_id=d.id WHERE d.tmdb_id=r.tmdb_id)
               AND NOT EXISTS(SELECT 1 FROM import_list_exclusions e WHERE e.media_type='movies' AND e.external_id=r.tmdb_id)
             GROUP BY r.tmdb_id ORDER BY 2 DESC,min(r.position),r.tmdb_id LIMIT ?",
            [MAX_RECOMMENDED as i64],
        )
        .await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        ids.push((row.get::<i64>(0)?, row.get::<i64>(1)?));
    }
    Ok(ids)
}
async fn certification_country(c: &Connection) -> Result<String> {
    let mut rows = c
        .query(
            "SELECT country FROM movie_certification_settings WHERE id=1",
            (),
        )
        .await?;
    Ok(rows
        .next()
        .await?
        .and_then(|r| r.get::<String>(0).ok())
        .unwrap_or_else(|| "us".into()))
}
async fn fetch(
    c: &Connection,
    client: &MetadataClient,
    started: std::time::Instant,
) -> Result<Fetched> {
    let country = certification_country(c).await?;
    let mut fetched = Fetched {
        country: country.clone(),
        trending: source("trending", client.trending_movies_for(&country).await),
        ..Default::default()
    };
    if started.elapsed() < RUN_BUDGET {
        fetched.popular = source("popular", client.popular_movies_for(&country).await);
    }
    fetched.contacted = fetched.trending.is_some() || fetched.popular.is_some();
    let ranked = recommended(c).await?;
    let ids = ranked.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let strength = ranked.into_iter().collect::<BTreeMap<_, _>>();
    let mut resolved = Vec::new();
    let mut complete = true;
    for chunk in ids.chunks(MAX_BULK_CHUNK) {
        if started.elapsed() >= RUN_BUDGET {
            eprintln!("event=discovery_source_failed source=recommendations kind=budget");
            complete = false;
            break;
        }
        match source(
            "recommendations",
            client.bulk_movies_for(chunk, &country).await,
        ) {
            Some(movies) => {
                fetched.contacted = true;
                resolved.extend(movies);
            }
            None => {
                complete = false;
                break;
            }
        }
    }
    if complete {
        fetched.recommendations = Some(
            resolved
                .into_iter()
                .filter_map(|movie| {
                    let by = *strength.get(&movie.tmdb_id)?;
                    Some((movie, by))
                })
                .collect(),
        );
    }
    Ok(fetched)
}
/// Records a candidate's poster and fanart with the artwork registry. A library title's sources
/// belong to its own metadata refresh and are left alone. For any other movie the feed replaces
/// only the covers it supplies, so covers recorded by a collection graph survive a feed refresh.
async fn candidate_artwork(c: &Connection, tmdb_id: i64, row: &Row) -> Result<()> {
    use crate::artwork::{ArtworkOwner, CoverType, record_sources};
    let Some(owner) = ArtworkOwner::movie(tmdb_id) else {
        return Ok(());
    };
    if c.query(
        "SELECT 1 FROM movie_metadata d JOIN movies m ON m.metadata_id=d.id WHERE d.tmdb_id=?",
        [tmdb_id],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        return Ok(());
    }
    let supplied: Vec<(CoverType, String)> = [
        (CoverType::Poster, &row.poster_url),
        (CoverType::Fanart, &row.fanart_url),
    ]
    .into_iter()
    .filter_map(|(cover, url)| Some((cover, url.clone()?)))
    .collect();
    if supplied.is_empty() {
        return Ok(());
    }
    let mut rows = c
        .query(
            "SELECT cover_type,remote_url FROM artwork_sources WHERE domain='movie' AND owner_id=? ORDER BY cover_type",
            [tmdb_id],
        )
        .await?;
    let mut images = supplied.clone();
    while let Some(r) = rows.next().await? {
        let Some(cover) = CoverType::parse(&r.get::<String>(0)?) else {
            continue;
        };
        if !supplied.iter().any(|(kept, _)| *kept == cover) {
            images.push((cover, r.get(1)?));
        }
    }
    drop(rows);
    record_sources(c, owner, &images).await?;
    Ok(())
}
/// Merges the fetched sources into the snapshot and advances its revision. Inside the caller's
/// transaction; the snapshot is bounded, so it is rewritten whole.
async fn store(c: &Connection, fetched: &Fetched, timestamp: i64) -> Result<()> {
    let mut rows = c
        .query(
            "SELECT tmdb_id,title,year,imdb_id,poster_url,fanart_url,trending_rank,popular_rank,recommendation_rank,recommended_by,overview,runtime,in_cinemas,status,certification,certification_country,studio,genres_json,ratings_json FROM movie_discovery_candidates ORDER BY tmdb_id LIMIT ?",
            [MAX_SNAPSHOT_ROWS + 1],
        )
        .await?;
    let mut snapshot = BTreeMap::<i64, Row>::new();
    while let Some(r) = rows.next().await? {
        snapshot.insert(
            r.get(0)?,
            Row {
                title: r.get(1)?,
                year: r.get(2)?,
                imdb_id: r.get(3)?,
                poster_url: r.get(4)?,
                fanart_url: r.get(5)?,
                trending: r.get(6)?,
                popular: r.get(7)?,
                recommendation: r.get(8)?,
                recommended_by: r.get(9)?,
                overview: r.get(10)?,
                runtime: r.get(11)?,
                in_cinemas: r.get(12)?,
                status: r.get(13)?,
                certification: r.get(14)?,
                certification_country: r.get(15)?,
                studio: r.get(16)?,
                genres_json: r.get(17)?,
                ratings_json: r.get(18)?,
            },
        );
    }
    drop(rows);
    if snapshot.len() as i64 > MAX_SNAPSHOT_ROWS {
        return Err(bad());
    }
    // Clear every refreshed source first, then merge its new entries. Facts come from the most
    // recent fetch; within one run trending wins over popular, popular over recommendations.
    for row in snapshot.values_mut() {
        if !fetched.country.is_empty()
            && row.certification_country.as_deref() != Some(fetched.country.as_str())
        {
            row.certification = None;
            row.certification_country = Some(fetched.country.clone());
        }
        if fetched.trending.is_some() {
            row.trending = None;
        }
        if fetched.popular.is_some() {
            row.popular = None;
        }
        if fetched.recommendations.is_some() {
            row.recommendation = None;
            row.recommended_by = 0;
        }
    }
    if let Some(movies) = &fetched.recommendations {
        for (rank, (movie, by)) in movies.iter().enumerate() {
            let row = snapshot.entry(movie.tmdb_id).or_default();
            row.facts(movie);
            row.recommendation = Some(rank as i64);
            row.recommended_by = *by;
        }
    }
    for (list, popular) in [(&fetched.popular, true), (&fetched.trending, false)] {
        for (rank, movie) in list.iter().flatten().enumerate() {
            let row = snapshot.entry(movie.tmdb_id).or_default();
            row.facts(movie);
            if popular {
                row.popular = Some(rank as i64);
            } else {
                row.trending = Some(rank as i64);
            }
        }
    }
    snapshot.retain(|_, row| {
        row.trending.is_some() || row.popular.is_some() || row.recommendation.is_some()
    });
    c.execute("DELETE FROM movie_discovery_candidates", ())
        .await?;
    for (tmdb_id, row) in snapshot {
        candidate_artwork(c, tmdb_id, &row).await?;
        c.execute(
            "INSERT INTO movie_discovery_candidates(tmdb_id,title,year,imdb_id,poster_url,fanart_url,trending_rank,popular_rank,recommendation_rank,recommended_by,overview,runtime,in_cinemas,status,certification,certification_country,studio,genres_json,ratings_json) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                tmdb_id,
                row.title,
                row.year,
                row.imdb_id,
                row.poster_url,
                row.fanart_url,
                row.trending,
                row.popular,
                row.recommendation,
                row.recommended_by,
                row.overview,
                row.runtime,
                row.in_cinemas,
                row.status,
                row.certification,
                row.certification_country,
                row.studio,
                row.genres_json,
                row.ratings_json
            ],
        )
        .await?;
    }
    let at = |done: bool| done.then_some(timestamp);
    c.execute(
        "INSERT INTO movie_discovery_feed(id,revision,refreshed_at,trending_at,popular_at,recommendations_at) VALUES(1,1,?1,?2,?3,?4)
         ON CONFLICT(id) DO UPDATE SET revision=revision+1,refreshed_at=?1,trending_at=coalesce(?2,trending_at),popular_at=coalesce(?3,popular_at),recommendations_at=coalesce(?4,recommendations_at)",
        params![
            timestamp,
            at(fetched.trending.is_some()),
            at(fetched.popular.is_some()),
            at(fetched.recommendations.is_some())
        ],
    )
    .await?;
    Ok(())
}
pub(super) async fn run(
    db: &Arc<Database>,
    client: &MetadataClient,
    command: DiscoveryRefreshCommand,
) -> Result<()> {
    let id = command.id;
    let c = connection(db).await?;
    // Network work happens before the write transaction opens.
    let fetched = fetch(&c, client, std::time::Instant::now()).await?;
    let count = |n: Option<usize>| n.map(|n| n as i64);
    let counts = (
        count(fetched.trending.as_ref().map(Vec::len)),
        count(fetched.popular.as_ref().map(Vec::len)),
        count(fetched.recommendations.as_ref().map(Vec::len)),
    );
    let outage = !fetched.contacted;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let running = tx
            .query(
                "SELECT 1 FROM discovery_refresh_commands WHERE id=? AND status='running'",
                [id.to_string()],
            )
            .await?
            .next()
            .await?
            .is_some();
        if !running {
            return Ok(());
        }
        let timestamp = now()?;
        if !outage {
            store(&tx, &fetched, timestamp).await?;
        }
        tx.execute(
            "UPDATE discovery_refresh_commands SET status=?,completed_at=?,error_code=?,trending=?,popular=?,recommendations=? WHERE id=? AND status='running'",
            params![
                if outage { "failed" } else { "succeeded" },
                timestamp,
                outage.then_some("metadata_unavailable"),
                counts.0,
                counts.1,
                counts.2,
                id.to_string()
            ],
        )
        .await?;
        retain(&tx).await?;
        Ok(())
    }
    .await;
    finish(tx, outcome).await?;
    eprintln!(
        "event=discovery_refresh_settled command_id={id} trending={:?} popular={:?} recommendations={:?}",
        counts.0, counts.1, counts.2
    );
    Ok(())
}

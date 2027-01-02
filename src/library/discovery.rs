//! Movie discovery over enabled import-list snapshots and the remote feed snapshot (trending,
//! popular and recommendations; see `commands::discovery_refresh`). Reads never contact a
//! provider. Candidates are deduplicated by TMDB identity across every source: list membership is
//! unioned and source flags are OR-ed. Membership, exclusion, the feed revision and every add
//! default are checked again under the writer lock when a selection is applied.
use super::*;
use crate::naming::render::ItemNamingFacts;
use crate::{
    commands::discovery_refresh::{self, DiscoveryRefreshCommand},
    import_lists::{exclusions, model::ExclusionInput},
};

const MAX_BATCH: usize = 25;
const DEFAULT_LIMIT: u16 = 25;
const MAX_LIMIT: u16 = 100;
#[derive(Serialize, ts_rs::TS)]
pub struct DiscoveryMovie {
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub imdb_id: Option<String>,
    pub folder: String,
    /// False when only a list knows the movie: `folder` then follows the list's title and year, and
    /// adding the movie names it from the catalog.
    pub folder_final: bool,
    pub list_count: usize,
    /// Remote sources that currently offer this movie, from the feed snapshot.
    pub trending: bool,
    pub popular: bool,
    pub recommended: bool,
    /// Library movies that recommended it when the feed was refreshed.
    pub recommended_by: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub runtime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub in_cinemas: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub certification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub studio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub genres: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rating: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub popularity: Option<f64>,
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) lists: Vec<String>,
    /// The catalog's title and naming facts, when a library or feed record has them.
    #[serde(skip)]
    #[ts(skip)]
    catalog: Option<(String, ItemNamingFacts)>,
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) existing: bool,
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) excluded: bool,
}
#[derive(Clone, Copy, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
enum DiscoverySort {
    Title,
    Newest,
    Lists,
    /// Best position in any remote source, then recommendation strength.
    Rank,
    Popularity,
    Rating,
    InCinemas,
    Runtime,
}
#[derive(Default, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct DiscoveryQuery {
    q: Option<String>,
    sort: Option<DiscoverySort>,
    descending: Option<bool>,
    offset: Option<u32>,
    limit: Option<u16>,
    /// Source filters; each defaults to true. A candidate appears when any selected source
    /// offers it.
    lists: Option<bool>,
    trending: Option<bool>,
    popular: Option<bool>,
    recommended: Option<bool>,
    min_year: Option<i64>,
    max_year: Option<i64>,
    min_rating: Option<f64>,
    min_runtime: Option<i64>,
    max_runtime: Option<i64>,
    status: Option<String>,
    genre: Option<String>,
    certification: Option<String>,
    /// The feed revision of the first page. A later page of a different revision is refused so a
    /// refresh cannot silently shift rows between pages.
    revision: Option<i64>,
}
/// Which sources contribute candidates.
#[derive(Clone, Copy)]
pub(crate) struct Sources {
    pub lists: bool,
    pub trending: bool,
    pub popular: bool,
    pub recommended: bool,
}
impl Sources {
    const ALL: Self = Self {
        lists: true,
        trending: true,
        popular: true,
        recommended: true,
    };
}
/// Freshness of the remote feed snapshot. Revision 0 means no refresh has completed.
#[derive(Serialize, ts_rs::TS)]
pub struct DiscoveryFeed {
    pub revision: i64,
    pub refreshed_at: Option<i64>,
    pub trending_at: Option<i64>,
    pub popular_at: Option<i64>,
    pub recommendations_at: Option<i64>,
    /// No snapshot, or the last refresh is older than a day.
    pub stale: bool,
    /// The queued or running refresh, if any.
    pub refresh: Option<DiscoveryRefreshCommand>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct DiscoveryPage {
    pub items: Vec<DiscoveryMovie>,
    pub total: i64,
    pub limit: u16,
    pub offset: u32,
    pub feed: DiscoveryFeed,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct DiscoverySelection {
    tmdb_id: i64,
    title: String,
    year: Option<i64>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields, tag = "action", rename_all = "snake_case")]
pub enum DiscoveryBatch {
    Add {
        movies: Vec<DiscoverySelection>,
        /// Feed revision the selection was made from.
        revision: i64,
        root_folder_id: i64,
        quality_profile_id: i64,
        minimum_availability: Availability,
        monitored: bool,
        #[serde(default)]
        #[ts(as = "Option<Vec<i64>>", optional)]
        tags: Vec<i64>,
        /// Queue one background search per movie added by this batch. Requires `monitored`.
        #[serde(default)]
        #[ts(as = "Option<bool>", optional)]
        search_on_add: bool,
    },
    Exclude {
        movies: Vec<DiscoverySelection>,
        revision: i64,
    },
}
#[derive(Serialize, ts_rs::TS)]
pub struct DiscoveryResult {
    pub added: Vec<i64>,
    pub excluded: Vec<i64>,
    /// Added movies that received a durable search-on-add intent in the same commit.
    pub searches: Vec<i64>,
}

// Every source contributes identities; facts come from the catalog when it knows the movie, then
// from a single deterministic list row, then from the feed snapshot.
const FEED: &str = "WITH listed AS (
 SELECT i.tmdb_id, min(i.list_id||i.key) AS source, group_concat(DISTINCT i.list_id) AS lists, count(DISTINCT i.list_id) AS list_count
 FROM import_lists l JOIN import_list_items i ON i.list_id=l.id
 WHERE l.media_type='movies' AND l.enabled=1 AND i.tmdb_id IS NOT NULL
 AND (?1 IS NULL OR i.tmdb_id IN (SELECT value FROM json_each(?1)))
 GROUP BY i.tmdb_id
), remote AS (
 SELECT * FROM movie_discovery_candidates f WHERE ?1 IS NULL OR f.tmdb_id IN (SELECT value FROM json_each(?1))
), ids AS (
 SELECT tmdb_id FROM listed WHERE ?2
 UNION SELECT tmdb_id FROM remote WHERE (?3 AND trending_rank IS NOT NULL) OR (?4 AND popular_rank IS NOT NULL) OR (?5 AND recommendation_rank IS NOT NULL)
), candidates AS (
 SELECT x.tmdb_id, coalesce(d.title,i.title,f.title) AS title,
 CASE WHEN d.id IS NOT NULL THEN d.year WHEN i.list_id IS NOT NULL THEN i.year ELSE f.year END AS year,
 CASE WHEN d.id IS NOT NULL THEN d.imdb_id WHEN i.list_id IS NOT NULL THEN i.imdb_id ELSE f.imdb_id END AS imdb_id,
 coalesce(d.title,f.title) AS catalog_title,
 CASE WHEN d.id IS NOT NULL THEN d.year ELSE f.year END AS catalog_year,
 CASE WHEN d.id IS NOT NULL THEN d.imdb_id ELSE f.imdb_id END AS catalog_imdb_id,
 coalesce(g.lists,'') AS lists, coalesce(g.list_count,0) AS list_count,
 f.trending_rank IS NOT NULL AS trending, f.popular_rank IS NOT NULL AS popular,
 f.recommendation_rank IS NOT NULL AS recommended, coalesce(f.recommended_by,0) AS recommended_by,
 f.trending_rank AS trending_rank, f.popular_rank AS popular_rank,
 CASE WHEN f.tmdb_id IS NOT NULL THEN min(coalesce(f.trending_rank,1000),coalesce(f.popular_rank,1000),coalesce(f.recommendation_rank,1000)) END AS best_rank,
 coalesce(d.overview, f.overview) AS overview,
 coalesce(d.runtime, f.runtime) AS runtime,
 coalesce(d.in_cinemas, f.in_cinemas) AS in_cinemas,
 coalesce(d.status, f.status) AS status,
 coalesce(
   d.certification,
   CASE
     WHEN f.certification_country IS NULL
       OR f.certification_country = coalesce((SELECT country FROM movie_certification_settings WHERE id=1), 'us')
       THEN f.certification
     ELSE NULL
   END
 ) AS certification,
 coalesce(d.studio, f.studio) AS studio,
 coalesce(d.genres_json, f.genres_json) AS genres_json,
 (
   SELECT CASE
     WHEN lower(json_extract(r.value, '$.source')) IN ('metacritic', 'rotten_tomatoes')
       OR CAST(json_extract(r.value, '$.value') AS REAL) > 10.0
       THEN round(CAST(json_extract(r.value, '$.value') AS REAL) / 10.0, 2)
     ELSE round(CAST(json_extract(r.value, '$.value') AS REAL), 2)
   END
   FROM json_each(coalesce(d.ratings_json, f.ratings_json)) r
   WHERE json_extract(r.value, '$.value') IS NOT NULL
     AND CAST(json_extract(r.value, '$.value') AS REAL) >= 0.0
     AND CAST(json_extract(r.value, '$.value') AS REAL) <= 100.0
   ORDER BY
     CASE lower(json_extract(r.value, '$.source'))
       WHEN 'tmdb' THEN 0
       WHEN 'imdb' THEN 1
       WHEN 'trakt' THEN 2
       WHEN 'rotten_tomatoes' THEN 3
       WHEN 'metacritic' THEN 4
       ELSE 5
     END,
     r.key
   LIMIT 1
 ) AS rating,
 CASE
   WHEN f.popular_rank IS NOT NULL THEN 100.0 - f.popular_rank
   WHEN f.trending_rank IS NOT NULL THEN 50.0 - f.trending_rank * 0.5
   WHEN coalesce(f.recommended_by,0) > 0 OR coalesce(g.list_count,0) > 0 THEN CAST(coalesce(f.recommended_by,0) * 5 + coalesce(g.list_count,0) * 2 AS REAL)
   ELSE NULL
 END AS popularity,
 EXISTS(SELECT 1 FROM movies m WHERE m.metadata_id=d.id) AS existing,
 EXISTS(SELECT 1 FROM import_list_exclusions e WHERE e.media_type='movies' AND e.external_id=x.tmdb_id) AS excluded
 FROM ids x
 LEFT JOIN listed g ON g.tmdb_id=x.tmdb_id
 LEFT JOIN import_list_items i ON i.list_id=substr(g.source,1,36) AND i.key=substr(g.source,37)
 LEFT JOIN remote f ON f.tmdb_id=x.tmdb_id
 LEFT JOIN movie_metadata d ON d.tmdb_id=x.tmdb_id
)";

/// Library and excluded titles are hidden unless `known` asks for them (compatibility feeds mark
/// them instead, as the reference does).
async fn query(
    c: &Connection,
    q: DiscoveryQuery,
    sources: Sources,
    ids: Option<&[i64]>,
    limit: Option<u16>,
    known: bool,
) -> Result<(Vec<DiscoveryMovie>, i64)> {
    if let Some(term) = q.q.as_deref() {
        title(Some(term))?;
    }
    if q.min_year.is_some_and(|y| !(1..=9999).contains(&y))
        || q.max_year.is_some_and(|y| !(1..=9999).contains(&y))
    {
        return Err(bad("Year filter must be between 1 and 9999"));
    }
    if q.min_rating
        .is_some_and(|r| !r.is_finite() || !(0.0..=10.0).contains(&r))
    {
        return Err(bad("Minimum rating must be between 0 and 10"));
    }
    if q.min_runtime.is_some_and(|r| !(1..=10080).contains(&r))
        || q.max_runtime.is_some_and(|r| !(1..=10080).contains(&r))
    {
        return Err(bad("Runtime filter must be between 1 and 10080 minutes"));
    }
    let status = match q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(value) if matches!(value, "tba" | "announced" | "in_cinemas" | "released") => {
            Some(value.to_owned())
        }
        Some(_) => return Err(bad("Invalid discovery status filter")),
    };
    let genre = match q.genre.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(value) if value.len() <= 64 && !value.chars().any(char::is_control) => {
            Some(value.to_owned())
        }
        Some(_) => return Err(bad("Invalid discovery genre filter")),
    };
    let certification = match q
        .certification
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(value) if value.len() <= 32 && !value.chars().any(char::is_control) => {
            Some(value.to_owned())
        }
        Some(_) => return Err(bad("Invalid discovery certification filter")),
    };
    let offset = q.offset.unwrap_or(0);
    let title_expr = sort_title_sql("title");
    let by_title = format!("{title_expr},tmdb_id");
    let sort = q.sort.unwrap_or(DiscoverySort::Title);
    let default_desc = matches!(
        sort,
        DiscoverySort::Newest
            | DiscoverySort::Lists
            | DiscoverySort::Popularity
            | DiscoverySort::Rating
            | DiscoverySort::InCinemas
            | DiscoverySort::Runtime
    );
    let desc = q.descending.unwrap_or(default_desc);
    let dir = if desc { "DESC" } else { "ASC" };
    let inv_dir = if desc { "ASC" } else { "DESC" };
    let order = match sort {
        DiscoverySort::Title => format!("{title_expr} {dir},tmdb_id"),
        DiscoverySort::Newest => format!("year {dir} NULLS LAST,{by_title}"),
        DiscoverySort::Lists => format!("list_count {dir},{by_title}"),
        DiscoverySort::Rank => format!(
            "best_rank {dir} NULLS LAST,recommended_by {inv_dir},list_count {inv_dir},{by_title}"
        ),
        DiscoverySort::Popularity => format!(
            "popularity {dir} NULLS LAST,popular_rank {inv_dir} NULLS LAST,trending_rank {inv_dir} NULLS LAST,recommended_by {dir},list_count {dir},{by_title}"
        ),
        DiscoverySort::Rating => format!("rating {dir} NULLS LAST,{by_title}"),
        DiscoverySort::InCinemas => {
            format!("julianday(in_cinemas) {dir} NULLS LAST,year {dir} NULLS LAST,{by_title}")
        }
        DiscoverySort::Runtime => format!("runtime {dir} NULLS LAST,{by_title}"),
    };
    let selected = ids
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| bad("Invalid movie selection"))?;
    let sql=format!("{FEED}, filtered AS (SELECT * FROM candidates WHERE (?6 OR (existing=0 AND excluded=0)) AND (?7 IS NULL OR instr(lower(title),lower(?7))>0) AND (?10 IS NULL OR year>=?10) AND (?11 IS NULL OR year<=?11) AND (?12 IS NULL OR rating>=?12) AND (?13 IS NULL OR runtime>=?13) AND (?14 IS NULL OR runtime<=?14) AND (?15 IS NULL OR lower(status)=?15) AND (?16 IS NULL OR EXISTS(SELECT 1 FROM json_each(genres_json) gj WHERE lower(gj.value)=lower(?16))) AND (?17 IS NULL OR lower(certification)=lower(?17))),
 page AS (SELECT *,row_number() OVER (ORDER BY {order}) AS position FROM filtered ORDER BY {order} LIMIT ?8 OFFSET ?9)
 SELECT totals.n,p.tmdb_id,p.title,p.year,p.imdb_id,p.lists,p.trending,p.popular,p.recommended,p.recommended_by,p.existing,p.excluded,p.catalog_title,p.catalog_year,p.catalog_imdb_id,p.overview,p.runtime,p.in_cinemas,p.status,p.certification,p.studio,p.genres_json,p.rating,p.popularity
 FROM (SELECT count(*) AS n FROM filtered) totals LEFT JOIN page p ON true ORDER BY p.position");
    let flag = |value: bool| i64::from(value);
    let mut rows = c
        .query(
            &sql,
            params![
                selected,
                flag(sources.lists),
                flag(sources.trending),
                flag(sources.popular),
                flag(sources.recommended),
                flag(known),
                q.q,
                limit.map_or(-1, i64::from),
                i64::from(offset),
                q.min_year,
                q.max_year,
                q.min_rating,
                q.min_runtime,
                q.max_runtime,
                status,
                genre,
                certification
            ],
        )
        .await?;
    let folders = crate::naming::plan::TitleFolders::read(c, Domain::Movies)
        .await
        .map_err(|e| Error(e.0, e.1, e.2))?;
    let mut items = Vec::new();
    let mut total = 0;
    while let Some(row) = rows.next().await? {
        total = row.get(0)?;
        let Some(tmdb_id) = row.get::<Option<i64>>(1)? else {
            continue;
        };
        let title = row.get::<String>(2)?;
        let year = row.get(3)?;
        let imdb_id = row.get::<Option<String>>(4)?;
        let catalog = match row.get::<Option<String>>(12)? {
            Some(title) => Some((title, naming_facts(tmdb_id, row.get(13)?, row.get(14)?))),
            None => None,
        };
        let folder = match &catalog {
            Some((title, facts)) => folders.name(&c, title, facts.clone()).await,
            None => {
                folders
                    .name(&c, &title, naming_facts(tmdb_id, year, imdb_id.clone()))
                    .await
            }
        };
        let lists: Vec<_> = row
            .get::<String>(5)?
            .split(',')
            .filter(|list| !list.is_empty())
            .map(str::to_owned)
            .collect();
        let genres = row
            .get::<Option<String>>(21)?
            .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
            .filter(|list| !list.is_empty());
        items.push(DiscoveryMovie {
            tmdb_id,
            folder: folder.unwrap_or_default(),
            folder_final: catalog.is_some(),
            catalog,
            title,
            year,
            imdb_id,
            list_count: lists.len(),
            lists,
            trending: row.get::<i64>(6)? != 0,
            popular: row.get::<i64>(7)? != 0,
            recommended: row.get::<i64>(8)? != 0,
            recommended_by: row.get(9)?,
            overview: row
                .get::<Option<String>>(15)?
                .filter(|s| !s.trim().is_empty()),
            runtime: row.get(16)?,
            in_cinemas: row.get(17)?,
            status: row.get(18)?,
            certification: row.get(19)?,
            studio: row.get(20)?,
            genres,
            rating: row.get(22)?,
            popularity: row.get(23)?,
            existing: row.get::<i64>(10)? != 0,
            excluded: row.get::<i64>(11)? != 0,
        });
    }
    Ok((items, total))
}
/// The committed feed revision; 0 before the first refresh.
async fn revision(c: &Connection) -> Result<i64> {
    Ok(c.query(
        "SELECT coalesce((SELECT revision FROM movie_discovery_feed WHERE id=1),0)",
        (),
    )
    .await?
    .next()
    .await?
    .ok_or_else(missing)?
    .get(0)?)
}
async fn feed(c: &Connection) -> Result<DiscoveryFeed> {
    let now = chrono::Utc::now().timestamp();
    let row = c
        .query(
            "SELECT revision,refreshed_at,trending_at,popular_at,recommendations_at FROM movie_discovery_feed WHERE id=1",
            (),
        )
        .await?
        .next()
        .await?;
    let refresh = discovery_refresh::active(c)
        .await
        .map_err(|e| Error(e.0, e.1, "Discovery refresh state is unavailable"))?;
    let Some(row) = row else {
        return Ok(DiscoveryFeed {
            revision: 0,
            refreshed_at: None,
            trending_at: None,
            popular_at: None,
            recommendations_at: None,
            stale: true,
            refresh,
        });
    };
    let refreshed_at: i64 = row.get(1)?;
    Ok(DiscoveryFeed {
        revision: row.get(0)?,
        refreshed_at: Some(refreshed_at),
        trending_at: row.get(2)?,
        popular_at: row.get(3)?,
        recommendations_at: row.get(4)?,
        stale: now - refreshed_at >= discovery_refresh::STALE_SECONDS,
        refresh,
    })
}
fn feed_changed() -> Error {
    Error(
        StatusCode::CONFLICT,
        "discovery_feed_changed",
        "Discovery suggestions were refreshed. Reload from the first page.",
    )
}
pub(super) async fn page(
    State(ctx): State<Context>,
    q: std::result::Result<Query<DiscoveryQuery>, QueryRejection>,
) -> Result<Json<DiscoveryPage>> {
    let Query(q) = q.map_err(|_| bad("Invalid discovery query"))?;
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(bad("Limit must be 1 to 100"));
    }
    if q.revision.is_some_and(|revision| revision < 0) {
        return Err(bad("Revision must not be negative"));
    }
    let sources = Sources {
        lists: q.lists.unwrap_or(true),
        trending: q.trending.unwrap_or(true),
        popular: q.popular.unwrap_or(true),
        recommended: q.recommended.unwrap_or(true),
    };
    let c = ctx.db.connect().await?;
    // One read transaction keeps the page, its total and the feed revision consistent.
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Deferred)
        .await?;
    let result = async {
        let feed = feed(&tx).await?;
        if q.revision.is_some_and(|revision| revision != feed.revision) {
            return Err(feed_changed());
        }
        let offset = q.offset.unwrap_or(0);
        let (items, total) = query(&tx, q, sources, None, Some(limit), false).await?;
        Ok(DiscoveryPage {
            items,
            total,
            limit,
            offset,
            feed,
        })
    }
    .await;
    tx.rollback().await?;
    let page = result?;
    budget(&page)?;
    Ok(Json(page))
}
/// Every candidate of the requested sources, including library and excluded titles (marked), for
/// unpaged compatibility feeds.
pub(crate) async fn all(c: &Connection, sources: Sources) -> Result<Vec<DiscoveryMovie>> {
    Ok(
        query(c, DiscoveryQuery::default(), sources, None, None, true)
            .await?
            .0,
    )
}
async fn candidates(
    c: &Connection,
    ids: &[i64],
    wire: bool,
) -> Result<BTreeMap<i64, DiscoveryMovie>> {
    if ids.is_empty()
        || (!wire && ids.len() > MAX_BATCH)
        || ids.iter().any(|id| *id <= 0)
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
    {
        return Err(bad("Choose distinct movies within the batch limit"));
    }
    let (items, _) = query(
        c,
        DiscoveryQuery::default(),
        Sources::ALL,
        Some(ids),
        None,
        false,
    )
    .await?;
    if items.len() != ids.len() {
        return Err(changed());
    }
    Ok(items.into_iter().map(|m| (m.tmdb_id, m)).collect())
}
fn changed() -> Error {
    Error(
        StatusCode::CONFLICT,
        "discovery_changed",
        "Movie selection changed. Refresh discovery and review your choices.",
    )
}
pub(crate) struct WireAdd {
    pub request: Create,
    pub under_root: bool,
    pub search: bool,
    pub collection: bool,
}

pub(crate) async fn add_wire(db: &Database, requests: Vec<WireAdd>) -> Result<Vec<LibraryItem>> {
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let ids = requests
            .iter()
            .map(|r| r.request.tmdb_id.ok_or_else(changed))
            .collect::<Result<Vec<_>>>()?;
        let rows = candidates(&tx, &ids, true).await?;
        let current = revision(&tx).await?;
        let mut added = Vec::with_capacity(requests.len());
        for (mut add, id) in requests.into_iter().zip(ids) {
            let movie = &rows[&id];
            if add.under_root {
                let root = tx.query(
                    "SELECT path FROM root_folders WHERE media_type='movies' AND rtrim(path,'/')=rtrim(?,'/')",
                    [add.request.path.trim()],
                ).await?.next().await?.ok_or_else(|| bad("Unknown movie root folder"))?.get::<String>(0)?;
                let (title, facts) = match &movie.catalog {
                    Some((title, facts)) => (title, facts.clone()),
                    None => (&movie.title, naming_facts(id, movie.year, movie.imdb_id.clone())),
                };
                add.request.path = title_path(&tx, Domain::Movies, &root, title, facts).await?;
            }
            let item = insert_one(&tx, movie, add.request, i64::from(i32::MAX)).await?;
            if add.collection {
                monitor_collection(&tx, &item).await?;
            }
            record(&tx, &[item.id], add.search && item.monitored, current).await?;
            added.push(item);
        }
        Ok(added)
    }
    .await;
    match result {
        Ok(ids) => {
            tx.commit().await?;
            Ok(ids)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}
// Only a stored association can authorize enabling a collection, not a client echo.
async fn monitor_collection(c: &Connection, item: &LibraryItem) -> Result<()> {
    let metadata = item.metadata_id.ok_or_else(conflict)?;
    let mut rows = c
        .query(
            "SELECT c.tmdb_id,c.title,s.settings_revision FROM movie_collection_members m
         JOIN movie_collections c ON c.id=m.collection_id
         LEFT JOIN movie_collection_settings s ON s.collection_id=c.id
         WHERE m.metadata_id=? AND c.tmdb_id IS NOT NULL",
            [metadata],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(());
    };
    let summary = crate::metadata::CollectionSummary {
        tmdb_id: row.get(0)?,
        title: row.get(1)?,
    };
    let revision = row.get(2)?;
    drop(row);
    if rows.next().await?.is_some() {
        return Err(conflict());
    }
    drop(rows);
    crate::collections::repository::adopt(
        c,
        item.id,
        metadata,
        crate::metadata::CollectionAssociation::Present(summary),
        Some(revision),
    )
    .await
    .map_err(|e| match e {
        refresh::Error::Storage => Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database_error",
            "Could not monitor collection",
        ),
        _ => conflict(),
    })?;
    Ok(())
}
/// Catalog titles and naming facts by TMDb ID.
type Named = BTreeMap<i64, (String, ItemNamingFacts)>;
/// Looks up the movies of a selection that only a list knows. A folder is never named after the
/// text of a list, which can lack the year or hold a stand-in title. Runs before the write.
async fn look_up(ctx: &MetadataContext, movies: &[DiscoverySelection]) -> LookupHttp<Named> {
    let ids: Vec<_> = movies.iter().map(|movie| movie.tmdb_id).collect();
    let rows = async { candidates(&*ctx.db.connect().await?, &ids, false).await }
        .await
        .map_err(IntoResponse::into_response)?;
    let unknown: Vec<_> = rows
        .values()
        .filter(|movie| movie.catalog.is_none())
        .map(|movie| movie.tmdb_id)
        .collect();
    if unknown.is_empty() {
        return Ok(Named::new());
    }
    let found: Named = ctx
        .client
        .bulk_movies(&unknown)
        .await
        .map_err(IntoResponse::into_response)?
        .into_iter()
        .map(|movie| {
            let facts = naming_facts(movie.tmdb_id, movie.year, movie.imdb_id);
            (movie.tmdb_id, (movie.title, facts))
        })
        .collect();
    if unknown.iter().any(|id| !found.contains_key(id)) {
        return Err(Error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "discovery_movie_unknown",
            "The metadata service does not know one of the selected movies. No movies were added.",
        )
        .into_response());
    }
    Ok(found)
}
fn naming_facts(tmdb_id: i64, year: Option<i64>, imdb_id: Option<String>) -> ItemNamingFacts {
    ItemNamingFacts {
        year,
        tvdb_id: None,
        tmdb_id: Some(tmdb_id),
        imdb_id,
    }
}
async fn insert(
    c: &Connection,
    rows: &BTreeMap<i64, DiscoveryMovie>,
    requests: Vec<Create>,
    found: &Named,
) -> Result<Vec<LibraryItem>> {
    let mut added = Vec::new();
    for mut request in requests {
        let movie = rows
            .get(&request.tmdb_id.ok_or_else(changed)?)
            .ok_or_else(changed)?;
        let (title, facts) = movie
            .catalog
            .as_ref()
            .or_else(|| found.get(&movie.tmdb_id))
            .ok_or_else(changed)?;
        request.path = title_path(c, Domain::Movies, &request.path, title, facts.clone()).await?;
        added.push(insert_one(c, movie, request, i64::MAX).await?);
    }
    Ok(added)
}

async fn insert_one(
    c: &Connection,
    movie: &DiscoveryMovie,
    mut request: Create,
    max_id: i64,
) -> Result<LibraryItem> {
    if request.title.as_ref() != Some(&movie.title)
        || request.year != movie.year
        || request
            .imdb_id
            .as_ref()
            .is_some_and(|id| Some(id) != movie.imdb_id.as_ref())
    {
        return Err(changed());
    }
    request.imdb_id = movie.imdb_id.clone();
    let path = validate_create(Domain::Movies, &request)?;
    let item = create_record(c, Domain::Movies, &mut request, &path).await?;
    if item.id > max_id || item.tag_ids.iter().any(|id| *id > max_id) {
        return Err(conflict());
    }
    Ok(item)
}
/// Records discovery provenance for movies added in this transaction and, when requested, one
/// durable search intent each. The collection search admission turns intents into background
/// searches after a metadata refresh, so no search starts before the addition commits.
async fn record(c: &Connection, movies: &[i64], search: bool, revision: i64) -> Result<Vec<i64>> {
    let mut searches = Vec::new();
    let timestamp = chrono::Utc::now().timestamp();
    for movie in movies {
        c.execute(
            "INSERT INTO movie_discovery_additions(movie_id,search_on_add,feed_revision,created_at) VALUES(?,?,?,unixepoch())",
            params![*movie, i64::from(search), revision],
        )
        .await?;
        // Discovery summaries have no collection identity. Reuse this lookup for search-on-add.
        let refresh = crate::commands::metadata::enqueue(
            c,
            crate::commands::metadata::MetadataRefreshTarget::Movies { movie_id: *movie },
            crate::commands::CommandPriority::Normal,
            timestamp,
        )
        .await
        .map_err(|e| {
            Error(
                e.0,
                e.1,
                "Could not queue movie metadata. No movies were added.",
            )
        })?;
        if search {
            c.execute(
                "INSERT INTO collection_search_requests(movie_id,collection_id,refresh_command_id,next_attempt_at,created_at,metadata_command_id) VALUES(?,NULL,NULL,0,unixepoch(),?)",
                params![*movie, refresh.id.to_string()],
            )
            .await?;
            searches.push(*movie);
        }
    }
    Ok(searches)
}
pub(super) async fn change(
    State(ctx): State<MetadataContext>,
    q: RawQuery,
    payload: std::result::Result<Json<DiscoveryBatch>, JsonRejection>,
) -> LookupHttp<Json<DiscoveryResult>> {
    no_query(q).map_err(IntoResponse::into_response)?;
    let batch = body(payload).map_err(IntoResponse::into_response)?;
    let found = match &batch {
        DiscoveryBatch::Add {
            movies, revision, ..
        } => {
            let current = async { self::revision(&*ctx.db.connect().await?).await }.await;
            // The write checks this again. A stale selection needs no lookup.
            if current.map_err(IntoResponse::into_response)? != *revision {
                return Err(feed_changed().into_response());
            }
            look_up(&ctx, movies).await?
        }
        DiscoveryBatch::Exclude { .. } => Named::new(),
    };
    commit(&ctx.db, batch, &found)
        .await
        .map_err(IntoResponse::into_response)
}
async fn commit(
    db: &Database,
    batch: DiscoveryBatch,
    found: &Named,
) -> Result<Json<DiscoveryResult>> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = apply(&tx, batch, found).await;
    match result {
        Ok(output) => {
            tx.commit().await?;
            Ok(Json(output))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}
async fn apply(c: &Connection, batch: DiscoveryBatch, found: &Named) -> Result<DiscoveryResult> {
    let (selected, expected) = match &batch {
        DiscoveryBatch::Add {
            movies, revision, ..
        }
        | DiscoveryBatch::Exclude { movies, revision } => (movies, *revision),
    };
    if let DiscoveryBatch::Add {
        monitored: false,
        search_on_add: true,
        ..
    } = &batch
    {
        return Err(bad("Search on add requires monitored movies"));
    }
    let current = revision(c).await?;
    if expected != current {
        return Err(feed_changed());
    }
    let ids = selected.iter().map(|m| m.tmdb_id).collect::<Vec<_>>();
    let rows = candidates(c, &ids, false).await?;
    for item in selected {
        let row = rows.get(&item.tmdb_id).ok_or_else(changed)?;
        if row.title != item.title || row.year != item.year {
            return Err(changed());
        }
    }
    match batch {
        DiscoveryBatch::Exclude { movies, .. } => {
            for movie in movies {
                let input = ExclusionInput {
                    media_type: Domain::Movies,
                    external_id: movie.tmdb_id,
                    title: movie.title,
                    year: movie.year,
                };
                exclusions::add_in(c, &input).await.map_err(|e| {
                    Error(e.status, e.code, "Could not exclude the selected movies")
                })?;
            }
            Ok(DiscoveryResult {
                added: vec![],
                excluded: ids,
                searches: vec![],
            })
        }
        DiscoveryBatch::Add {
            movies,
            root_folder_id,
            quality_profile_id,
            minimum_availability,
            monitored,
            tags,
            search_on_add,
            ..
        } => {
            let tags = crate::tags::Assignment {
                mode: crate::tags::Mode::Replace,
                ids: tags,
            };
            crate::tags::validate(&tags).map_err(bad)?;
            // Defaults are read here, under the writer lock: a root, profile or tag removed since
            // the client's preview fails the whole batch instead of adding with other defaults.
            let root = c
                .query(
                    "SELECT path FROM root_folders WHERE media_type='movies' AND id=?",
                    [positive(root_folder_id)?],
                )
                .await?
                .next()
                .await?
                .ok_or_else(missing)?
                .get::<String>(0)?;
            let profile = positive(quality_profile_id)?;
            let requests = movies
                .into_iter()
                .map(|m| Create {
                    tmdb_id: Some(m.tmdb_id),
                    title: Some(m.title),
                    year: m.year,
                    imdb_id: None,
                    tvdb_id: None,
                    metadata_id: None,
                    // `insert` names each folder below this root.
                    path: root.clone(),
                    settings: Patch {
                        monitored: Change::Value(monitored),
                        quality_profile_id: Change::Value(profile),
                        minimum_availability: Change::Value(minimum_availability.clone()),
                        tags: Change::Value(tags.clone()),
                        ..Default::default()
                    },
                })
                .collect();
            let added = insert(c, &rows, requests, found)
                .await?
                .into_iter()
                .map(|item| item.id)
                .collect::<Vec<_>>();
            let searches = record(c, &added, search_on_add, current).await?;
            Ok(DiscoveryResult {
                added,
                excluded: vec![],
                searches,
            })
        }
    }
}

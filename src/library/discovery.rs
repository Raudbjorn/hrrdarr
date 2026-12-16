//! Read enabled movie list snapshots without contacting a provider. The live
//! membership and exclusion checks also run under the writer lock on selection.
use super::*;
use crate::{
    api::ApiPage,
    import_lists::{exclusions, model::ExclusionInput, sync::folder_name},
};

const MAX_BATCH: usize = 25;
#[derive(Serialize, ts_rs::TS)]
pub struct DiscoveryMovie {
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub imdb_id: Option<String>,
    pub folder: String,
    pub list_count: usize,
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) lists: Vec<String>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
enum DiscoverySort {
    Title,
    Newest,
    Lists,
}
#[derive(Default, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct DiscoveryQuery {
    q: Option<String>,
    sort: Option<DiscoverySort>,
    offset: Option<u32>,
    limit: Option<u16>,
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
        root_folder_id: i64,
        quality_profile_id: i64,
        minimum_availability: Availability,
        monitored: bool,
    },
    Exclude {
        movies: Vec<DiscoverySelection>,
    },
}
#[derive(Serialize, ts_rs::TS)]
pub struct DiscoveryResult {
    pub added: Vec<i64>,
    pub excluded: Vec<i64>,
}

// A single deterministic list row supplies the title, year and IMDb ID together when
// the local catalog does not already know this TMDB identity.
const FEED:&str="WITH grouped AS (
 SELECT i.tmdb_id, min(i.list_id||i.key) AS source, group_concat(DISTINCT i.list_id) AS lists, count(DISTINCT i.list_id) AS sources
 FROM import_lists l JOIN import_list_items i ON i.list_id=l.id
 WHERE l.media_type='movies' AND l.enabled=1 AND i.tmdb_id IS NOT NULL
 AND (?1 IS NULL OR i.tmdb_id IN (SELECT value FROM json_each(?1)))
 GROUP BY i.tmdb_id
), candidates AS (
 SELECT g.tmdb_id, coalesce(d.title,i.title) AS title,
 CASE WHEN d.id IS NULL THEN i.year ELSE d.year END AS year,
 CASE WHEN d.id IS NULL THEN i.imdb_id ELSE d.imdb_id END AS imdb_id, g.lists, g.sources
 FROM grouped g
 JOIN import_list_items i ON i.list_id=substr(g.source,1,36) AND i.key=substr(g.source,37)
 LEFT JOIN movie_metadata d ON d.tmdb_id=g.tmdb_id
 WHERE NOT EXISTS (SELECT 1 FROM movies m WHERE m.metadata_id=d.id)
 AND NOT EXISTS (SELECT 1 FROM import_list_exclusions e WHERE e.media_type='movies' AND e.external_id=g.tmdb_id)
)";

async fn query(
    c: &Connection,
    q: DiscoveryQuery,
    ids: Option<&[i64]>,
    limit: u16,
) -> Result<ApiPage<DiscoveryMovie>> {
    if let Some(term) = q.q.as_deref() {
        title(Some(term))?;
    }
    let offset = q.offset.unwrap_or(0);
    let order = match q.sort.unwrap_or(DiscoverySort::Title) {
        DiscoverySort::Title => "lower(title),tmdb_id",
        DiscoverySort::Newest => "year DESC NULLS LAST,lower(title),tmdb_id",
        DiscoverySort::Lists => "sources DESC,lower(title),tmdb_id",
    };
    let selected = ids
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| bad("Invalid movie selection"))?;
    let sql=format!("{FEED}, filtered AS (SELECT * FROM candidates WHERE ?2 IS NULL OR instr(lower(title),lower(?2))>0),
 page AS (SELECT *,row_number() OVER (ORDER BY {order}) AS position FROM filtered ORDER BY {order} LIMIT ?3 OFFSET ?4)
 SELECT totals.n,p.tmdb_id,p.title,p.year,p.imdb_id,p.lists FROM (SELECT count(*) AS n FROM filtered) totals LEFT JOIN page p ON true ORDER BY p.position");
    let mut rows = c
        .query(
            &sql,
            params![selected, q.q, i64::from(limit), i64::from(offset)],
        )
        .await?;
    let mut items = Vec::new();
    let mut total = 0;
    while let Some(row) = rows.next().await? {
        total = row.get(0)?;
        let Some(tmdb_id) = row.get::<Option<i64>>(1)? else {
            continue;
        };
        let title = row.get::<String>(2)?;
        let year = row.get(3)?;
        let lists: Vec<_> = row
            .get::<String>(5)?
            .split(',')
            .map(str::to_owned)
            .collect();
        items.push(DiscoveryMovie {
            tmdb_id,
            folder: folder_name(&title, year),
            title,
            year,
            imdb_id: row.get(4)?,
            list_count: lists.len(),
            lists,
        });
    }
    let page = ApiPage {
        items,
        total,
        offset,
        limit,
    };
    budget(&page)?;
    Ok(page)
}
pub(super) async fn page(
    State(ctx): State<Context>,
    q: std::result::Result<Query<DiscoveryQuery>, QueryRejection>,
) -> Result<Json<ApiPage<DiscoveryMovie>>> {
    let Query(q) = q.map_err(|_| bad("Invalid discovery query"))?;
    let limit = q.limit.unwrap_or(25);
    if !(1..=100).contains(&limit) {
        return Err(bad("Limit must be 1 to 100"));
    }
    Ok(Json(query(&ctx.db.connect().await?, q, None, limit).await?))
}
pub(crate) async fn all(db: &Database) -> Result<Vec<DiscoveryMovie>> {
    let page = query(&db.connect().await?, DiscoveryQuery::default(), None, 1000).await?;
    if page.total > i64::from(page.limit) {
        return Err(Error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "discovery_page_required",
            "Use the paged discovery route",
        ));
    }
    Ok(page.items)
}
async fn candidates(c: &Connection, ids: &[i64]) -> Result<BTreeMap<i64, DiscoveryMovie>> {
    if ids.is_empty()
        || ids.len() > MAX_BATCH
        || ids.iter().any(|id| *id <= 0)
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
    {
        return Err(bad("Choose 1 to 25 distinct movies"));
    }
    let page = query(c, DiscoveryQuery::default(), Some(ids), MAX_BATCH as u16).await?;
    if page.items.len() != ids.len() {
        return Err(changed());
    }
    Ok(page.items.into_iter().map(|m| (m.tmdb_id, m)).collect())
}
fn changed() -> Error {
    Error(
        StatusCode::CONFLICT,
        "discovery_changed",
        "Movie selection changed. Refresh discovery and review your choices.",
    )
}
pub(crate) async fn add_wire(db: &Database, requests: Vec<Create>) -> Result<Vec<LibraryItem>> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let ids = requests
            .iter()
            .map(|r| r.tmdb_id.ok_or_else(changed))
            .collect::<Result<Vec<_>>>()?;
        let rows = candidates(&tx, &ids).await?;
        insert(&tx, &rows, requests, i64::from(i32::MAX)).await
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
async fn insert(
    c: &Connection,
    rows: &BTreeMap<i64, DiscoveryMovie>,
    requests: Vec<Create>,
    max_id: i64,
) -> Result<Vec<LibraryItem>> {
    let mut added = Vec::new();
    for mut request in requests {
        let movie = rows
            .get(&request.tmdb_id.ok_or_else(changed)?)
            .ok_or_else(changed)?;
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
        added.push(item);
    }
    Ok(added)
}
pub(super) async fn change(
    State(ctx): State<Context>,
    q: RawQuery,
    payload: std::result::Result<Json<DiscoveryBatch>, JsonRejection>,
) -> Result<Json<DiscoveryResult>> {
    no_query(q)?;
    let batch = body(payload)?;
    let c = ctx.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = apply(&tx, batch).await;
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
async fn apply(c: &Connection, batch: DiscoveryBatch) -> Result<DiscoveryResult> {
    let selected = match &batch {
        DiscoveryBatch::Add { movies, .. } | DiscoveryBatch::Exclude { movies } => movies,
    };
    let ids = selected.iter().map(|m| m.tmdb_id).collect::<Vec<_>>();
    let rows = candidates(c, &ids).await?;
    for item in selected {
        let row = rows.get(&item.tmdb_id).ok_or_else(changed)?;
        if row.title != item.title || row.year != item.year {
            return Err(changed());
        }
    }
    match batch {
        DiscoveryBatch::Exclude { movies } => {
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
            })
        }
        DiscoveryBatch::Add {
            movies,
            root_folder_id,
            quality_profile_id,
            minimum_availability,
            monitored,
        } => {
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
                .map(|m| {
                    let folder = folder_name(&m.title, m.year);
                    Create {
                        tmdb_id: Some(m.tmdb_id),
                        title: Some(m.title),
                        year: m.year,
                        imdb_id: None,
                        tvdb_id: None,
                        metadata_id: None,
                        path: format!("{}/{}", root.trim_end_matches('/'), folder),
                        settings: Patch {
                            monitored: Change::Value(monitored),
                            quality_profile_id: Change::Value(profile),
                            minimum_availability: Change::Value(minimum_availability.clone()),
                            ..Default::default()
                        },
                    }
                })
                .collect();
            let added = insert(c, &rows, requests, i64::MAX)
                .await?
                .into_iter()
                .map(|item| item.id)
                .collect();
            Ok(DiscoveryResult {
                added,
                excluded: vec![],
            })
        }
    }
}

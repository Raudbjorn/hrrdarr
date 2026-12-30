//! Typed import-list exclusions. A public ID always names a local exclusion,
//! never the external identity that is prevented from entering the library.
use super::*;
use crate::import_lists::{
    exclusions as native,
    model::{Exclusion, ExclusionInput},
};
use axum::{
    extract::{Path, RawQuery, State},
    routing::{MethodRouter, delete},
};

const TV: [&str; 4] = [
    "/api/v3/importlistexclusion",
    "/api/v3/importlistexclusion/{id}",
    "/api/v3/importlistexclusion/paged",
    "/api/v3/importlistexclusion/bulk",
];
const MOVIES: [&str; 4] = [
    "/api/v3/exclusions",
    "/api/v3/exclusions/{id}",
    "/api/v3/exclusions/paged",
    "/api/v3/exclusions/bulk",
];
fn paths(domain: MediaDomain) -> [&'static str; 4] {
    if domain == MediaDomain::Tv {
        TV
    } else {
        MOVIES
    }
}
pub(super) fn routes(domain: MediaDomain) -> Vec<(&'static str, MethodRouter<Application>)> {
    let [base, detail, page, bulk] = paths(domain);
    let mut batch = delete(remove_many);
    if domain == MediaDomain::Movies {
        batch = batch.post(add_many);
    }
    vec![
        (base, get(list).post(save)),
        (detail, get(one).put(save).delete(remove)),
        (page, get(paged)),
        (bulk, batch),
    ]
}
pub(super) fn write_only(path: &str) -> bool {
    path == TV[3] || path == MOVIES[3]
}
pub(super) fn writes(domain: MediaDomain) -> Vec<(&'static str, &'static str)> {
    let [base, detail, _, bulk] = paths(domain);
    let mut routes = vec![
        ("POST", base),
        ("PUT", detail),
        ("DELETE", detail),
        ("DELETE", bulk),
    ];
    if domain == MediaDomain::Movies {
        routes.push(("POST", bulk));
    }
    routes
}
fn bad() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
fn reject(raw: RawQuery) -> Result<()> {
    if raw.0.is_some_and(|v| !v.is_empty()) {
        Err(bad())
    } else {
        Ok(())
    }
}
fn positive(raw: &str) -> Result<i64> {
    let id = parse_id(raw)?;
    if id <= 0 {
        return Err(bad());
    }
    Ok(id.into())
}
fn resource(x: Exclusion) -> Result<Value> {
    let id = wire_id(x.id)?;
    let external = wire_id(x.external_id)?;
    Ok(if x.media_type == MediaDomain::Tv {
        json!({"id":id,"title":x.title,"tvdbId":external})
    } else {
        json!({"id":id,"movieTitle":x.title,"movieYear":x.year.unwrap_or(0),"tmdbId":external})
    })
}
async fn one(State(app): State<Application>, Path(id): Path<String>, raw: RawQuery) -> Result {
    reject(raw)?;
    let row = native::get(&app.db, positive(&id)?)
        .await
        .map_err(Failure::native)?;
    if row.media_type != app.domain {
        return Err(missing());
    }
    Ok(Json(resource(row)?))
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Page {
    page: Option<u32>,
    page_size: Option<u16>,
    sort_key: Option<String>,
    sort_direction: Option<String>,
}
async fn list(State(app): State<Application>, raw: RawQuery) -> Result {
    reject(raw)?;
    let c = app.db.connect().await?;
    let rows = c
        .query(
            "SELECT id,media_type,external_id,title,year,created_at FROM import_list_exclusions
             WHERE media_type=? ORDER BY lower(title),id",
            [app.media()],
        )
        .await?;
    Ok(Json(records(rows).await?))
}
async fn records(mut rows: libsql::Rows) -> Result<Value> {
    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        items.push(resource(native::from_row(&row).map_err(Failure::native)?)?);
    }
    Ok(Value::Array(items))
}
async fn paged(
    State(app): State<Application>,
    q: std::result::Result<axum::extract::Query<Page>, axum::extract::rejection::QueryRejection>,
) -> Result {
    let q = q.map_err(Failure::query)?.0;
    let page = q.page.unwrap_or(1);
    let limit = q.page_size.unwrap_or(10);
    if page == 0 || !(1..=native::MAX_PAGE).contains(&limit) {
        return Err(bad());
    }
    let key = q.sort_key.as_deref().unwrap_or("id");
    let column = match (app.is_tv(), key) {
        (_, "id") => "id",
        (true, "title") | (false, "movieTitle") => "lower(title)",
        (true, "tvdbId") | (false, "tmdbId") => "external_id",
        (false, "movieYear") => "year",
        _ => return Err(bad()),
    };
    let direction = q.sort_direction.as_deref().unwrap_or("descending");
    let order = match direction {
        "ascending" => "ASC",
        "descending" => "DESC",
        _ => return Err(bad()),
    };
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let total: i64 = tx
        .query(
            "SELECT count(*) FROM import_list_exclusions WHERE media_type=?",
            [app.media()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get(0)?;
    let rows = tx
        .query(
            &format!(
                "SELECT id,media_type,external_id,title,year,created_at FROM import_list_exclusions
                 WHERE media_type=? ORDER BY {column} {order},id LIMIT ? OFFSET ?"
            ),
            libsql::params![
                app.media(),
                i64::from(limit),
                i64::from(page - 1) * i64::from(limit)
            ],
        )
        .await?;
    let items = records(rows).await?;
    tx.commit().await?;
    Ok(Json(json!({
        "page":page,"pageSize":limit,"sortKey":key,"sortDirection":direction,
        "totalRecords":total,"records":items
    })))
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    id: Option<i32>,
    tvdb_id: Option<i32>,
    tmdb_id: Option<i32>,
    title: Option<String>,
    movie_title: Option<String>,
    movie_year: Option<i32>,
}
impl Input {
    fn native(self, app: &Application, id: Option<i64>) -> Result<ExclusionInput> {
        if self.id.is_some_and(|v| i64::from(v) != id.unwrap_or(0)) {
            return Err(bad());
        }
        let (external, title, year) = match (
            app.is_tv(),
            self.tvdb_id,
            self.tmdb_id,
            self.title,
            self.movie_title,
            self.movie_year,
        ) {
            (true, Some(id), None, Some(t), None, None) => (id, t, None),
            (false, None, Some(id), None, Some(t), year) => {
                (id, t, year.filter(|v| *v != 0).map(i64::from))
            }
            _ => return Err(bad()),
        };
        Ok(ExclusionInput {
            media_type: app.domain,
            external_id: external.into(),
            title,
            year,
        })
    }
}
type Body<T> = std::result::Result<Json<T>, axum::extract::rejection::JsonRejection>;
fn body<T>(input: Body<T>) -> Result<T> {
    input.map(|v| v.0).map_err(Failure::json)
}
async fn save(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
    input: Body<Input>,
) -> Result<(StatusCode, Json<Value>)> {
    reject(raw)?;
    let id = path.map(|Path(s)| positive(&s)).transpose()?;
    let input = body(input)?.native(&app, id)?;
    let row = native::save_scoped(&app.db, app.domain, id, vec![input], i32::MAX.into())
        .await
        .map_err(Failure::native)?
        .pop()
        .ok_or_else(missing)?;
    let status = if id.is_some() {
        StatusCode::ACCEPTED
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(resource(row)?)))
}
async fn add_many(
    State(app): State<Application>,
    raw: RawQuery,
    input: Body<Vec<Input>>,
) -> Result {
    reject(raw)?;
    let inputs = body(input)?
        .into_iter()
        .map(|v| v.native(&app, None))
        .collect::<Result<Vec<_>>>()?;
    let saved = native::save_scoped(&app.db, app.domain, None, inputs, i32::MAX.into())
        .await
        .map_err(Failure::native)?;
    Ok(Json(Value::Array(
        saved.into_iter().map(resource).collect::<Result<_>>()?,
    )))
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    ids: Vec<i32>,
}
async fn remove_many(
    State(app): State<Application>,
    raw: RawQuery,
    input: Body<Batch>,
) -> Result<StatusCode> {
    reject(raw)?;
    let ids = body(input)?
        .ids
        .into_iter()
        .map(i64::from)
        .collect::<Vec<_>>();
    delete_ids(&app, &ids).await
}
async fn remove(
    State(app): State<Application>,
    Path(raw): Path<String>,
    q: RawQuery,
) -> Result<StatusCode> {
    reject(q)?;
    delete_ids(&app, &[positive(&raw)?]).await
}
async fn delete_ids(app: &Application, ids: &[i64]) -> Result<StatusCode> {
    native::delete_scoped(&app.db, ids, Some(app.domain))
        .await
        .map_err(Failure::native)?;
    Ok(StatusCode::OK)
}

//! HTTP surface: `/api/v1/importlist` (Sonarr "Import Lists" / Radarr "Lists", domain-qualified),
//! `/exclusions`, `/schema`, `/test`, `/sync` and per-list `/{id}/sync`, `/runs`, `/items`,
//! `/{id}/runs/{run_id}/resume` for a run that stopped after repeated interruptions, and
//! `/authorization` (account grant status, start, poll, cancel and disconnect) and
//! `/authorization/complete` (the MyAnimeList redirect's `state` and `code`, relayed by the UI).
use super::{
    catalog,
    error::{ApiError, Result},
    exclusions,
    model::*,
    sync::{self, Engine},
};
use crate::api::MediaDomain;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{delete, get, post, put},
};
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_RUNS: i64 = 32;
const MAX_PAGE: u16 = 500;

pub(super) fn body<T>(v: std::result::Result<Json<T>, JsonRejection>) -> Result<T> {
    v.map(|j| j.0)
        .map_err(|_| ApiError::invalid("Expected a valid import list JSON object"))
}

pub fn router(engine: Arc<Engine>) -> Router {
    Router::new()
        .route(
            "/api/v1/{media}/import-lists/{id}/cleanup",
            get(super::cleanup::status).put(super::cleanup::set),
        )
        .route(
            "/api/v1/{media}/import-lists/{id}/cleanup/preview",
            post(super::cleanup::preview),
        )
        .route("/api/v1/importlist", get(list).post(create))
        .route("/api/v1/importlist/tmdb/request", post(tmdb_request))
        .route("/api/v1/importlist/tmdb/lists", post(tmdb_lists))
        .route("/api/v1/importlist/tmdb/complete", post(tmdb_complete))
        .route(
            "/api/v1/importlist/authorization/complete",
            post(authorization_complete),
        )
        .route("/api/v1/importlist/schema", get(schema))
        .route("/api/v1/importlist/test", post(test_draft))
        .route("/api/v1/importlist/peer-choices", post(peer_choices))
        .route("/api/v1/importlist/sync", post(sync_all))
        .route(
            "/api/v1/importlist/bulk",
            put(bulk_edit).delete(bulk_delete),
        )
        .route(
            "/api/v1/importlist/exclusions",
            get(list_exclusions).post(add_exclusion),
        )
        .route(
            "/api/v1/importlist/exclusions/bulk",
            delete(delete_exclusions),
        )
        .route(
            "/api/v1/importlist/exclusions/{id}",
            get(get_exclusion).delete(delete_exclusion),
        )
        .route(
            "/api/v1/importlist/{id}",
            get(detail).put(update).delete(remove),
        )
        .route("/api/v1/importlist/{id}/test", post(test_saved))
        .route("/api/v1/importlist/{id}/sync", post(sync_one))
        .route("/api/v1/importlist/{id}/runs", get(runs))
        .route(
            "/api/v1/importlist/{id}/runs/{run_id}/resume",
            post(resume_run),
        )
        .route("/api/v1/importlist/{id}/items", get(items))
        .route(
            "/api/v1/importlist/{id}/authorization",
            get(authorization_status)
                .post(authorization_start)
                .delete(authorization_disconnect),
        )
        .route(
            "/api/v1/importlist/{id}/authorization/poll",
            post(authorization_poll),
        )
        .route(
            "/api/v1/importlist/{id}/authorization/session",
            delete(authorization_cancel),
        )
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(engine)
}

type S = State<Arc<Engine>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TmdbRequest {
    #[serde(default)]
    app_token: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TmdbComplete {
    #[serde(default)]
    app_token: Option<String>,
    request_token: String,
    draft: ImportListInput,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TmdbLists {
    account_id: String,
    access_token: String,
}

async fn peer_choices(
    State(e): S,
    input: std::result::Result<Json<TestInput>, JsonRejection>,
) -> Result<impl axum::response::IntoResponse> {
    use super::providers::{
        FetchError,
        arr::{PeerField, choices},
    };
    let input = body(input)?;
    if !matches!(input.draft.implementation.as_str(), "sonarr" | "radarr") {
        return Err(ApiError::invalid("Expected a Sonarr or Radarr list"));
    }
    let list = e
        .store
        .draft_runtime(&input.draft, input.existing_id)
        .await?;
    let (profiles, tags, roots) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::try_join!(
            choices(&e.transport, &list, PeerField::Profiles),
            choices(&e.transport, &list, PeerField::Tags),
            choices(&e.transport, &list, PeerField::Roots),
        )
    })
    .await
    .unwrap_or(Err(FetchError::Timeout))
    .map_err(|err| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "peer_choices_failed",
            format!(
                "Could not load peer filters ({}). Check the URL and API key.",
                err.code()
            ),
        )
    })?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "quality_profile_ids": profiles,
            "tag_ids": tags,
            "root_folder_filter": roots,
        })),
    ))
}

async fn tmdb_lists(
    State(e): S,
    input: std::result::Result<Json<TmdbLists>, JsonRejection>,
) -> Result<impl axum::response::IntoResponse> {
    use super::providers::{FetchError, tmdb_scoped::account_lists};
    let input = body(input)?;
    let lists = tokio::time::timeout(
        catalog::FETCH_DEADLINE,
        account_lists(&e.transport, &input.account_id, &input.access_token),
    )
    .await
    .unwrap_or(Err(FetchError::Timeout))
    .map_err(|err| match err {
        FetchError::InvalidSettings => ApiError::invalid("Use a TMDb account ID and user token"),
        _ => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "tmdb_lists_failed",
            format!("Could not load TMDb lists ({})", err.code()),
        ),
    })?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(lists),
    ))
}

fn tmdb_error(err: super::providers::FetchError) -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "tmdb_authorization_failed",
        format!(
            "TMDb authorization failed ({}). Check approval or request a new grant.",
            err.code()
        ),
    )
}
async fn tmdb_request(
    State(e): S,
    input: std::result::Result<Json<TmdbRequest>, JsonRejection>,
) -> Result<impl axum::response::IntoResponse> {
    if e.store.key.is_none() {
        return Err(ApiError::key_unavailable());
    }
    let app_token = body(input)?
        .app_token
        .filter(|s| !s.trim().is_empty())
        .or_else(super::oauth_defaults::tmdb_access_token)
        .ok_or_else(|| {
            ApiError::invalid("Provide app_token or configure HRRDARR_TMDB_ACCESS_TOKEN")
        })?;
    let token = super::providers::tmdb_scoped::request_token(&e.transport, &app_token)
        .await
        .map_err(tmdb_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(token),
    ))
}
async fn tmdb_complete(
    State(e): S,
    input: std::result::Result<Json<TmdbComplete>, JsonRejection>,
) -> Result<(StatusCode, Json<ImportList>)> {
    use super::providers::tmdb_scoped::{MOVIE_USER, TV_ACCOUNT, grant};
    if e.store.key.is_none() {
        return Err(ApiError::key_unavailable());
    }
    let TmdbComplete {
        app_token,
        request_token,
        mut draft,
    } = body(input)?;
    let app_token = app_token
        .filter(|s| !s.trim().is_empty())
        .or_else(super::oauth_defaults::tmdb_access_token)
        .ok_or_else(|| {
            ApiError::invalid("Provide app_token or configure HRRDARR_TMDB_ACCESS_TOKEN")
        })?;
    if !matches!(draft.implementation.as_str(), TV_ACCOUNT | MOVIE_USER)
        || draft.settings.contains_key("account_id")
        || !draft.secrets.is_empty()
    {
        return Err(ApiError::invalid(
            "Use a new TMDb account list without existing credentials",
        ));
    }
    // Reject malformed drafts before consuming the single-use approval.
    draft
        .settings
        .insert("account_id".into(), SettingValue::Text("pending".into()));
    super::store::validate(&draft, &["access_token".to_owned()].into())?;
    let (account, access) = grant(&e.transport, &app_token, &request_token)
        .await
        .map_err(tmdb_error)?;
    draft
        .settings
        .insert("account_id".into(), SettingValue::Text(account));
    draft.secrets.insert("access_token".into(), Some(access));
    Ok((StatusCode::CREATED, Json(e.store.create(&draft).await?)))
}

async fn list(State(e): S) -> Result<Json<ImportListCollection>> {
    Ok(Json(ImportListCollection {
        items: e.store.list().await?,
    }))
}
async fn schema() -> Json<ImplementationList> {
    Json(ImplementationList {
        items: catalog::schemas(),
    })
}
async fn detail(State(e): S, Path(id): Path<String>) -> Result<Json<ImportList>> {
    Ok(Json(e.store.get(&id).await?))
}
async fn create(
    State(e): S,
    input: std::result::Result<Json<ImportListInput>, JsonRejection>,
) -> Result<(StatusCode, Json<ImportList>)> {
    Ok((
        StatusCode::CREATED,
        Json(e.store.create(&body(input)?).await?),
    ))
}
async fn update(
    State(e): S,
    Path(id): Path<String>,
    input: std::result::Result<Json<ImportListInput>, JsonRejection>,
) -> Result<Json<ImportList>> {
    Ok(Json(e.store.update(&id, &body(input)?).await?))
}
async fn bulk_edit(
    State(e): S,
    input: std::result::Result<Json<super::bulk::BulkEdit>, JsonRejection>,
) -> Result<Json<ImportListCollection>> {
    Ok(Json(ImportListCollection {
        items: super::bulk::edit(&e.store, &body(input)?).await?,
    }))
}
async fn bulk_delete(
    State(e): S,
    input: std::result::Result<Json<super::bulk::BulkDelete>, JsonRejection>,
) -> Result<StatusCode> {
    super::bulk::delete(&e.store, &body(input)?).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn remove(State(e): S, Path(id): Path<String>) -> Result<StatusCode> {
    e.store.delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Fetches exactly as a sync does but never writes list state: the result is a count or a stable
/// error class. A connected list's token is refreshed when due, as a sync would.
async fn run_test(e: &Engine, runtime: &super::providers::ListRuntime) -> Result<TestResult> {
    Ok(
        match super::authorization::fetch(&e.store, &e.transport, runtime).await? {
            Ok(items) => TestResult {
                ok: true,
                item_count: i64::try_from(items.len()).ok(),
                error: None,
            },
            Err(error) => TestResult {
                ok: false,
                item_count: None,
                error: Some(error.code().to_owned()),
            },
        },
    )
}
async fn test_saved(State(e): S, Path(id): Path<String>) -> Result<Json<TestResult>> {
    let id =
        Uuid::parse_str(&id).map_err(|_| ApiError::invalid("Import list ID must be a UUID"))?;
    let c = e.store.db.connect().await?;
    let (_, runtime) = e
        .store
        .runtime(&c, &id.to_string())
        .await?
        .ok_or_else(ApiError::not_found)?;
    Ok(Json(run_test(&e, &runtime).await?))
}
async fn test_draft(
    State(e): S,
    input: std::result::Result<Json<TestInput>, JsonRejection>,
) -> Result<Json<TestResult>> {
    let input = body(input)?;
    let runtime = e
        .store
        .draft_runtime(&input.draft, input.existing_id)
        .await?;
    Ok(Json(run_test(&e, &runtime).await?))
}

/// The redirect's answer, relayed by the settings UI: MyAnimeList sends the browser back without
/// this server's session cookie (it is `SameSite=Strict`), so the page the user returns to posts the
/// `state` and `code` here from the authenticated UI. The state alone selects the list.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorizationAnswer {
    state: String,
    code: String,
}
async fn authorization_complete(
    State(e): S,
    input: std::result::Result<Json<AuthorizationAnswer>, JsonRejection>,
) -> Result<impl axum::response::IntoResponse> {
    let answer = body(input)?;
    let status =
        super::authorization::complete(&e.store, &e.transport, &answer.state, &answer.code).await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(status),
    ))
}
async fn authorization_status(State(e): S, Path(id): Path<String>) -> Result<Json<Authorization>> {
    Ok(Json(super::authorization::status(&e.store, &id).await?))
}
/// Starts a device authorization (one request to the service); `201` with the code to show.
async fn authorization_start(
    State(e): S,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Authorization>)> {
    Ok((
        StatusCode::CREATED,
        Json(super::authorization::start(&e.store, &e.transport, &id).await?),
    ))
}
/// Polls at most once per interval the service asked for; earlier calls only report.
async fn authorization_poll(State(e): S, Path(id): Path<String>) -> Result<Json<Authorization>> {
    Ok(Json(
        super::authorization::poll(&e.store, &e.transport, &id).await?,
    ))
}
async fn authorization_cancel(State(e): S, Path(id): Path<String>) -> Result<Json<Authorization>> {
    Ok(Json(super::authorization::cancel(&e.store, &id).await?))
}
async fn authorization_disconnect(
    State(e): S,
    Path(id): Path<String>,
) -> Result<Json<Authorization>> {
    Ok(Json(super::authorization::disconnect(&e.store, &id).await?))
}

async fn sync_one(State(e): S, Path(id): Path<String>) -> Result<(StatusCode, Json<Run>)> {
    let (run, _) = e.enqueue(&id, "manual").await?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}
/// Re-queues an `interrupted` run from its retained snapshot; see `Engine::resume`.
async fn resume_run(
    State(e): S,
    Path((id, run_id)): Path<(String, String)>,
) -> Result<(StatusCode, Json<Run>)> {
    Ok((StatusCode::ACCEPTED, Json(e.resume(&id, &run_id).await?)))
}
async fn sync_all(State(e): S) -> Result<(StatusCode, Json<SyncAll>)> {
    Ok((StatusCode::ACCEPTED, Json(e.enqueue_all("manual").await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunQuery {
    limit: Option<i64>,
}
async fn runs(
    State(e): S,
    Path(id): Path<String>,
    Query(q): Query<RunQuery>,
) -> Result<Json<RunCollection>> {
    let id =
        Uuid::parse_str(&id).map_err(|_| ApiError::invalid("Import list ID must be a UUID"))?;
    let limit = q.limit.unwrap_or(10);
    if !(1..=MAX_RUNS).contains(&limit) {
        return Err(ApiError::invalid("limit must be between 1 and 32"));
    }
    let c = e.store.db.connect().await?;
    if super::store::read(&c, &id.to_string()).await?.is_none() {
        return Err(ApiError::not_found());
    }
    Ok(Json(RunCollection {
        items: sync::list_runs(&c, &id.to_string(), limit).await?,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemQuery {
    state: Option<String>,
    limit: Option<u16>,
    offset: Option<u32>,
}
async fn items(
    State(e): S,
    Path(id): Path<String>,
    Query(q): Query<ItemQuery>,
) -> Result<Json<ItemPage>> {
    let id =
        Uuid::parse_str(&id).map_err(|_| ApiError::invalid("Import list ID must be a UUID"))?;
    let (limit, offset) = (q.limit.unwrap_or(100), q.offset.unwrap_or(0));
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(ApiError::invalid("limit must be between 1 and 500"));
    }
    if let Some(state) = &q.state {
        if ![
            "pending",
            "added",
            "existing",
            "excluded",
            "unresolved",
            "failed",
        ]
        .contains(&state.as_str())
        {
            return Err(ApiError::invalid("Unknown item state"));
        }
    }
    let c = e.store.db.connect().await?;
    let id = id.to_string();
    if super::store::read(&c, &id).await?.is_none() {
        return Err(ApiError::not_found());
    }
    let total = super::store::scalar(
        &c,
        "SELECT count(*) FROM import_list_items WHERE list_id=?1 AND (?2 IS NULL OR state=?2)",
        libsql::params![id.clone(), q.state.clone()],
    )
    .await?;
    let mut rows = c
        .query(
            "SELECT i.key,i.title,i.year,i.tvdb_id,i.tmdb_id,i.imdb_id,i.state,i.error_code,i.library_id,r.status,r.error_code,r.targets_total,r.targets_admitted,r.commands_admitted FROM import_list_items i JOIN import_lists l ON l.id=i.list_id LEFT JOIN import_list_additions a ON a.list_id=i.list_id AND a.media_type=l.media_type AND ((a.media_type='tv' AND a.series_id=i.library_id) OR (a.media_type='movies' AND a.movie_id=i.library_id)) LEFT JOIN import_list_search_requests r ON r.addition_id=a.id WHERE i.list_id=?1 AND (?2 IS NULL OR i.state=?2) ORDER BY i.seq LIMIT ?3 OFFSET ?4",
            libsql::params![id, q.state.clone(), i64::from(limit), i64::from(offset)],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        let status: Option<String> = r.get(9)?;
        let error: Option<String> = r.get(10)?;
        let total: Option<i64> = r.get(11)?;
        let (targets, commands): (Option<i64>, Option<i64>) = (r.get(12)?, r.get(13)?);
        let progress = status
            .as_deref()
            .map(|s| search_progress(s, error.as_deref(), targets.unwrap_or(0)).to_owned());
        let known = total.is_some();
        out.push(Item {
            key: r.get(0)?,
            title: r.get(1)?,
            year: r.get(2)?,
            tvdb_id: r.get(3)?,
            tmdb_id: r.get(4)?,
            imdb_id: r.get(5)?,
            state: r.get(6)?,
            error_code: r.get(7)?,
            library_id: r.get(8)?,
            search_status: status,
            search_error_code: error,
            search_progress: progress,
            search_targets_total: total,
            search_targets_admitted: targets.filter(|_| known),
            search_commands_admitted: commands.filter(|_| known),
        });
    }
    Ok(Json(ItemPage {
        items: out,
        total,
        limit,
        offset,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExclusionQuery {
    media_type: Option<MediaDomain>,
    limit: Option<u16>,
    offset: Option<u32>,
}
async fn list_exclusions(
    State(e): S,
    Query(q): Query<ExclusionQuery>,
) -> Result<Json<ExclusionPage>> {
    Ok(Json(
        exclusions::list(
            &e.store.db,
            q.media_type,
            q.limit.unwrap_or(100),
            q.offset.unwrap_or(0),
        )
        .await?,
    ))
}
async fn add_exclusion(
    State(e): S,
    input: std::result::Result<Json<ExclusionInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Exclusion>)> {
    let (row, created) = exclusions::add(&e.store.db, &body(input)?).await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(row),
    ))
}
async fn get_exclusion(State(e): S, Path(id): Path<i64>) -> Result<Json<Exclusion>> {
    Ok(Json(exclusions::get(&e.store.db, id).await?))
}
async fn delete_exclusion(State(e): S, Path(id): Path<i64>) -> Result<StatusCode> {
    exclusions::delete(&e.store.db, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn delete_exclusions(
    State(e): S,
    input: std::result::Result<Json<ExclusionBulkDelete>, JsonRejection>,
) -> Result<StatusCode> {
    exclusions::delete_many(&e.store.db, &body(input)?.ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

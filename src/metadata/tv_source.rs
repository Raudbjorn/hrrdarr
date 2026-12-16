//! Fixed SkyHook origin. Only server-selected language codes can be interpolated
//! into provider paths. A title's original language remains an independent fact.
use super::MetadataError;
use crate::{
    api::{ApiErrorEnvelope, MediaDomain},
    db::Database,
    languages::{iso_language_id, language_choices},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, RawQuery, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use libsql::{Connection, params};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const CODES: &[&str] = &[
    "en", "fr", "es", "de", "it", "da", "nl", "ja", "is", "zh", "ru", "pl", "vi", "sv", "no", "fi",
    "tr", "pt", "el", "ko", "hu", "he", "lt", "cs", "ar", "hi", "bg", "ml", "uk", "sk", "th", "ro",
    "lv", "fa", "ca", "hr", "sr", "bs", "et", "ta", "id", "mk", "sl", "az", "uz", "ms", "ur", "rm",
    "ka", "ga",
];
#[derive(Serialize, ts_rs::TS)]
pub struct TvMetadataLanguage {
    code: String,
    name: String,
}
#[derive(Serialize, ts_rs::TS)]
pub struct TvMetadataSource {
    source: String,
    series_id: Option<i64>,
    revision: i64,
    default_language: String,
    override_language: Option<String>,
    effective_language: String,
    languages: Vec<TvMetadataLanguage>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct TvMetadataUpdate {
    revision: i64,
    language: String,
}
fn choices() -> Vec<TvMetadataLanguage> {
    let catalog = language_choices(MediaDomain::Tv);
    let mut languages = CODES
        .iter()
        .filter_map(|&code| {
            let id = iso_language_id(MediaDomain::Tv, code)?;
            let name = catalog.iter().find(|(n, _)| *n == id)?.1;
            Some(TvMetadataLanguage {
                code: code.into(),
                name: name.into(),
            })
        })
        .collect::<Vec<_>>();
    languages.sort_by(|a, b| a.name.cmp(&b.name));
    languages
}
pub(super) fn allowed(code: &str) -> bool {
    CODES.contains(&code) && iso_language_id(MediaDomain::Tv, code).is_some()
}
#[derive(Debug)]
struct Error(StatusCode);
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        Self(StatusCode::SERVICE_UNAVAILABLE)
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (code, message) = match self.0 {
            StatusCode::BAD_REQUEST => (
                "invalid_tv_language",
                "Choose a supported TV metadata language.",
            ),
            StatusCode::NOT_FOUND => ("series_missing", "Series not found."),
            StatusCode::CONFLICT => (
                "tv_language_changed",
                "The TV metadata settings changed. Reload before saving again.",
            ),
            _ => (
                "tv_source_unavailable",
                "The TV metadata settings are unavailable.",
            ),
        };
        (self.0, Json(ApiErrorEnvelope::new(code, message))).into_response()
    }
}
fn invalid() -> Error {
    Error(StatusCode::BAD_REQUEST)
}
fn missing() -> Error {
    Error(StatusCode::NOT_FOUND)
}
fn selector(path: Option<Path<i64>>, raw: RawQuery) -> Result<Option<i64>, Error> {
    let id = path.map(|Path(id)| id);
    if raw.0.is_some_and(|q| !q.is_empty())
        || id.is_some_and(|id| !(1..=9_007_199_254_740_991).contains(&id))
    {
        return Err(invalid());
    }
    Ok(id)
}
async fn read(c: &Connection, id: Option<i64>) -> Result<TvMetadataSource, Error> {
    let row = c
        .query(
            "SELECT s.revision,s.language,l.language FROM tv_metadata_source s
 LEFT JOIN series r ON r.id=?1 LEFT JOIN tv_series_languages l ON l.series_id=r.id
 WHERE s.id=1 AND (?1 IS NULL OR r.id IS NOT NULL)",
            params![id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    let default_language = row.get::<String>(1)?;
    let override_language = row.get::<Option<String>>(2)?;
    let effective_language = override_language
        .as_ref()
        .unwrap_or(&default_language)
        .clone();
    if !allowed(&default_language) || !allowed(&effective_language) {
        return Err(Error(StatusCode::SERVICE_UNAVAILABLE));
    }
    Ok(TvMetadataSource {
        source: "SkyHook (TVDB)".into(),
        series_id: id,
        revision: row.get(0)?,
        default_language,
        override_language,
        effective_language,
        languages: choices(),
    })
}
// The freshness check also runs on the refresh writer's open transaction.
pub(crate) async fn language(
    c: &Connection,
    tvdb_id: Option<i64>,
) -> Result<String, MetadataError> {
    let row = c
        .query(
            "SELECT coalesce(l.language,s.language) FROM tv_metadata_source s
 LEFT JOIN series r ON r.tvdb_id=?1 LEFT JOIN tv_series_languages l ON l.series_id=r.id
 WHERE s.id=1",
            params![tvdb_id],
        )
        .await
        .map_err(|_| MetadataError::Unavailable)?
        .next()
        .await
        .map_err(|_| MetadataError::Unavailable)?
        .ok_or(MetadataError::Unavailable)?;
    let code = row
        .get::<String>(0)
        .map_err(|_| MetadataError::Unavailable)?;
    if !allowed(&code) {
        return Err(MetadataError::Unavailable);
    }
    Ok(code)
}
pub(crate) async fn configured(db: &Database, id: Option<i64>) -> Result<String, MetadataError> {
    let c = db.connect().await.map_err(|_| MetadataError::Unavailable)?;
    language(&c, id).await
}
pub fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/tv/metadata-source", get(show).put(save))
        .route(
            "/api/v1/tv/metadata-source/{series_id}",
            get(show).put(save),
        )
        .layer(DefaultBodyLimit::max(1024))
        .with_state(db)
}
async fn show(
    State(db): State<Arc<Database>>,
    path: Option<Path<i64>>,
    q: RawQuery,
) -> Result<Json<TvMetadataSource>, Error> {
    let id = selector(path, q)?;
    Ok(Json(read(&db.connect().await?, id).await?))
}
async fn save(
    State(db): State<Arc<Database>>,
    path: Option<Path<i64>>,
    q: RawQuery,
    body: Result<Json<TvMetadataUpdate>, JsonRejection>,
) -> Result<Json<TvMetadataSource>, Error> {
    let id = selector(path, q)?;
    let Json(input) = body.map_err(|_| invalid())?;
    let inherit = id.is_some() && input.language == "inherit";
    if input.revision <= 0 || (!inherit && !allowed(&input.language)) {
        return Err(invalid());
    }
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let previous = read(&tx, id).await?;
        if previous.revision != input.revision {
            return Err(Error(StatusCode::CONFLICT));
        }
        if let Some(id) = id {
            if inherit {
                tx.execute("DELETE FROM tv_series_languages WHERE series_id=?", [id])
                    .await?;
            } else {
                tx.execute(
                    "INSERT INTO tv_series_languages(series_id,language) VALUES(?,?)
                     ON CONFLICT(series_id) DO UPDATE SET language=excluded.language",
                    params![id, input.language],
                )
                .await?;
            }
            tx.execute(
                "UPDATE tv_metadata_source SET revision=revision+1 WHERE id=1",
                (),
            )
            .await?;
        } else {
            tx.execute(
                "UPDATE tv_metadata_source SET language=?,revision=revision+1 WHERE id=1",
                [input.language],
            )
            .await?;
        }
        read(&tx, id).await
    }
    .await;
    match outcome {
        Ok(value) => {
            tx.commit().await?;
            Ok(Json(value))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

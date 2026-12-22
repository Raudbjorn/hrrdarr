//! Local metadata sidecars: explicit export, and automatic writes after an import or a metadata
//! refresh for enabled consumers (`sidecars`). Enabling a consumer writes nothing by itself.
mod formats;
mod render;
pub mod sidecars;
mod writer;
use crate::{api::ApiErrorEnvelope, db::Database, import};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use libsql::{Connection, params};
use serde::{Deserialize, Serialize};
pub use sidecars::{ConsumerJobFailure, ConsumerJobs, ConsumerRetried, ConsumerRetry};
use std::sync::Arc;
use ts_rs::TS;

#[derive(Debug, Serialize, TS)]
pub struct ConsumerCatalog {
    pub consumers: Vec<ConsumerSetting>,
    /// Automatic write jobs in this domain: how many are queued, and the ones that failed.
    pub jobs: ConsumerJobs,
}
#[derive(Debug, Serialize, TS)]
pub struct ConsumerSetting {
    pub implementation: String,
    pub enabled: bool,
    pub episode_mappings: bool,
    pub revision: i64,
}
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConsumerUpdate {
    pub enabled: bool,
    pub episode_mappings: bool,
    pub revision: i64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, TS)]
#[serde(deny_unknown_fields)]
pub struct ConsumerTarget {
    #[ts(optional)]
    pub episode_id: Option<i64>,
    #[ts(optional)]
    pub use_movie_filename: Option<bool>,
    pub library_id: i64,
    pub root_folder_id: i64,
    pub revision: i64,
}
#[derive(Debug, Serialize, TS)]
pub struct ConsumerPreview {
    pub file_name: String,
    pub content: String,
    pub proof: String,
    pub unchanged: bool,
}
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConsumerWrite {
    pub target: ConsumerTarget,
    pub proof: String,
}
#[derive(Debug, Serialize, TS)]
pub struct ConsumerOutcome {
    pub file_name: String,
    pub created: bool,
}

#[derive(Debug)]
pub(crate) struct Error(pub(crate) StatusCode, &'static str);
type Result<T> = std::result::Result<T, Error>;
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(ApiErrorEnvelope::new(self.1, self.1))).into_response()
    }
}
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "metadata_consumer_storage_error",
        )
    }
}
fn invalid() -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_metadata_consumer_request")
}
fn missing() -> Error {
    Error(StatusCode::NOT_FOUND, "metadata_consumer_not_found")
}
fn conflict() -> Error {
    Error(StatusCode::CONFLICT, "metadata_consumer_changed")
}
fn busy() -> Error {
    Error(StatusCode::CONFLICT, "library_busy")
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Consumer {
    Plex,
    MediaBrowser,
    KodiTv,
    KodiMovie,
    WdtvTv,
    WdtvMovie,
    RoksboxTv,
    RoksboxMovie,
}
impl Consumer {
    fn media(self) -> &'static str {
        match self {
            Self::Plex | Self::KodiTv | Self::WdtvTv | Self::RoksboxTv => "tv",
            _ => "movies",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Plex => "plex",
            Self::MediaBrowser => "mediabrowser",
            Self::KodiTv | Self::KodiMovie => "kodi",
            Self::WdtvTv | Self::WdtvMovie => "wdtv",
            Self::RoksboxTv | Self::RoksboxMovie => "roksbox",
        }
    }
    fn catalog(self) -> [Self; 4] {
        if self.media() == "tv" {
            [Self::Plex, Self::KodiTv, Self::WdtvTv, Self::RoksboxTv]
        } else {
            [
                Self::MediaBrowser,
                Self::KodiMovie,
                Self::WdtvMovie,
                Self::RoksboxMovie,
            ]
        }
    }
    fn select(self, key: &str) -> Result<Self> {
        self.catalog()
            .into_iter()
            .find(|c| c.name() == key)
            .ok_or_else(missing)
    }
    async fn setting(self, c: &Connection) -> Result<ConsumerSetting> {
        let row=c.query("SELECT enabled,episode_mappings,revision FROM metadata_consumers WHERE media_type=? AND implementation=?",params![self.media(),self.name()]).await?.next().await?.ok_or_else(missing)?;
        Ok(ConsumerSetting {
            implementation: self.name().into(),
            enabled: row.get::<i64>(0)? == 1,
            episode_mappings: row.get::<i64>(1)? == 1,
            revision: row.get(2)?,
        })
    }
}

pub fn router(db: Arc<Database>) -> Router {
    let mut router = Router::new();
    for consumer in [Consumer::Plex, Consumer::MediaBrowser] {
        let prefix = format!("/api/v1/{}/metadata-consumers", consumer.media());
        let item = format!("{prefix}/{{implementation}}");
        router = router.merge(
            Router::new()
                .route(&prefix, get(catalog))
                .route(&item, put(update))
                .route(&format!("{item}/preview"), post(writer::preview))
                .route(&format!("{item}/write"), post(writer::write))
                .route(&format!("{prefix}/retry"), post(sidecars::retry))
                .layer(Extension(consumer))
                .layer(DefaultBodyLimit::max(4096))
                .with_state(db.clone()),
        );
    }
    router
}
async fn catalog(
    State(db): State<Arc<Database>>,
    Extension(consumer): Extension<Consumer>,
) -> Result<Json<ConsumerCatalog>> {
    let c = db.connect().await?;
    let tx = c.transaction().await?;
    let mut consumers = Vec::new();
    for item in consumer.catalog() {
        consumers.push(item.setting(&tx).await?);
    }
    let jobs = sidecars::jobs(&tx, consumer.media()).await?;
    tx.commit().await?;
    Ok(Json(ConsumerCatalog { consumers, jobs }))
}
pub(crate) async fn update(
    State(db): State<Arc<Database>>,
    Extension(consumer): Extension<Consumer>,
    Path(key): Path<String>,
    body: std::result::Result<Json<ConsumerUpdate>, JsonRejection>,
) -> Result<Json<ConsumerSetting>> {
    let consumer = consumer.select(&key)?;
    let Json(input) = body.map_err(|_| invalid())?;
    if input.revision <= 0 || (input.episode_mappings && !matches!(consumer, Consumer::Plex)) {
        return Err(invalid());
    }
    // Serialize settings changes with explicit writes and existing library jobs.
    let _guard = import::acquire_resume_guard(&db).map_err(|_| busy())?;
    let c = db.connect().await?;
    if c.execute("UPDATE metadata_consumers SET enabled=?,episode_mappings=?,revision=revision+1 WHERE media_type=? AND implementation=? AND revision=? AND revision<9007199254740991",
        params![i64::from(input.enabled),i64::from(input.episode_mappings),consumer.media(),consumer.name(),input.revision]).await?!=1 {return Err(conflict());}
    Ok(Json(ConsumerSetting {
        implementation: key,
        enabled: input.enabled,
        episode_mappings: input.episode_mappings,
        revision: input.revision + 1,
    }))
}

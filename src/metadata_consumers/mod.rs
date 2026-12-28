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
    /// Every option this writer offers, resolved (stored value or the upstream default).
    pub options: ConsumerOptions,
    pub revision: i64,
}
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConsumerUpdate {
    pub enabled: bool,
    pub episode_mappings: bool,
    /// Options to change; absent keys keep their value. A key the writer does not offer is refused.
    #[serde(default)]
    #[ts(optional)]
    pub options: Option<ConsumerOptions>,
    pub revision: i64,
}
// The deserializer returns an interned choice independent of the input buffer.
type WriterCountry = &'static str;
/// A writer's options, after Sonarr's and Radarr's metadata settings. A writer offers only the keys
/// that apply to it (`Consumer::offered`); the others stay absent.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, TS)]
#[serde(deny_unknown_fields)]
pub struct ConsumerOptions {
    /// Plex: write `.plexmatch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plex_match_file: Option<bool>,
    /// Kodi TV: write `tvshow.nfo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub series_metadata: Option<bool>,
    /// Kodi TV: add the `<episodeguide>` element to `tvshow.nfo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub series_episode_guide: Option<bool>,
    /// Kodi TV: add the TheTVDB URL line to `tvshow.nfo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub series_url: Option<bool>,
    /// Kodi, WDTV, Roksbox TV: write an episode document per episode file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub episode_metadata: Option<bool>,
    /// Kodi, WDTV, Roksbox TV: copy the series artwork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub series_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub season_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub episode_images: Option<bool>,
    /// Kodi: include the remote still URL in the NFO independently of local image copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub episode_image_thumb: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub movie_metadata_language: Option<i32>,
    #[serde(
        default,
        deserialize_with = "writer_country",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional)]
    pub certification_country: Option<WriterCountry>,
    /// Movie writers: write the movie document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub movie_metadata: Option<bool>,
    /// Kodi movies: name the document `movie.nfo` instead of after the media file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub movie_nfo: Option<bool>,
    /// Kodi movies: add the TMDb and IMDb URL lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub movie_url: Option<bool>,
    /// Kodi movies: add the collection (`<set>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub collection_name: Option<bool>,
    /// Kodi, WDTV, Roksbox movies: copy the movie artwork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub movie_images: Option<bool>,
}
// Keep the same country choices as movie certification settings, plus the inherited value.
fn writer_country<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<&'static str>, D::Error> {
    let code = String::deserialize(d)?;
    [
        "global", "au", "br", "ca", "fr", "de", "gb", "in", "ie", "it", "nz", "ro", "es", "us",
    ]
    .into_iter()
    .find(|country| *country == code)
    .map(Some)
    .ok_or_else(|| serde::de::Error::custom("Unknown certification country"))
}
/// One checkbox option, by key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opt {
    PlexMatchFile,
    SeriesMetadata,
    SeriesEpisodeGuide,
    SeriesUrl,
    EpisodeMetadata,
    SeriesImages,
    SeasonImages,
    EpisodeImages,
    EpisodeImageThumb,
    MovieMetadata,
    MovieNfo,
    MovieUrl,
    CollectionName,
    MovieImages,
}
const ALL_OPTIONS: [Opt; 14] = [
    Opt::PlexMatchFile,
    Opt::SeriesMetadata,
    Opt::SeriesEpisodeGuide,
    Opt::SeriesUrl,
    Opt::EpisodeMetadata,
    Opt::SeriesImages,
    Opt::SeasonImages,
    Opt::EpisodeImages,
    Opt::EpisodeImageThumb,
    Opt::MovieMetadata,
    Opt::MovieNfo,
    Opt::MovieUrl,
    Opt::CollectionName,
    Opt::MovieImages,
];
impl ConsumerOptions {
    pub(super) fn certification_country(self) -> Option<&'static str> {
        self.certification_country.filter(|code| *code != "global")
    }
    pub(crate) fn valid_language(id: i32) -> bool {
        id == -2 || (1..=crate::languages::MAX_MOVIE_LANGUAGE).contains(&i64::from(id))
    }
    pub(crate) fn slot(&mut self, option: Opt) -> &mut Option<bool> {
        match option {
            Opt::PlexMatchFile => &mut self.plex_match_file,
            Opt::SeriesMetadata => &mut self.series_metadata,
            Opt::SeriesEpisodeGuide => &mut self.series_episode_guide,
            Opt::SeriesUrl => &mut self.series_url,
            Opt::EpisodeMetadata => &mut self.episode_metadata,
            Opt::SeriesImages => &mut self.series_images,
            Opt::SeasonImages => &mut self.season_images,
            Opt::EpisodeImages => &mut self.episode_images,
            Opt::EpisodeImageThumb => &mut self.episode_image_thumb,
            Opt::MovieMetadata => &mut self.movie_metadata,
            Opt::MovieNfo => &mut self.movie_nfo,
            Opt::MovieUrl => &mut self.movie_url,
            Opt::CollectionName => &mut self.collection_name,
            Opt::MovieImages => &mut self.movie_images,
        }
    }
    pub(crate) fn get(mut self, option: Opt) -> Option<bool> {
        *self.slot(option)
    }
    /// Whether `option` is on; options are resolved, so an absent key is one the writer lacks.
    pub(crate) fn on(self, option: Opt) -> bool {
        self.get(option).unwrap_or(false)
    }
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
    /// The writer `key` names in a domain.
    pub(crate) fn for_key(tv: bool, key: &str) -> Option<Self> {
        let domain = if tv { Self::Plex } else { Self::MediaBrowser };
        domain.select(key).ok()
    }
    fn select(self, key: &str) -> Result<Self> {
        self.catalog()
            .into_iter()
            .find(|c| c.name() == key)
            .ok_or_else(missing)
    }
    /// The checkboxes this writer offers, with Sonarr's or Radarr's default for each.
    pub(crate) fn offered(self) -> &'static [(Opt, bool)] {
        use Opt::*;
        match self {
            Self::Plex => &[(PlexMatchFile, true)],
            Self::KodiTv => &[
                (SeriesMetadata, true),
                (SeriesEpisodeGuide, false),
                (SeriesUrl, false),
                (EpisodeMetadata, true),
                (EpisodeImageThumb, false),
                (SeriesImages, true),
                (SeasonImages, true),
                (EpisodeImages, true),
            ],
            Self::WdtvTv | Self::RoksboxTv => &[
                (EpisodeMetadata, true),
                (SeriesImages, true),
                (SeasonImages, true),
                (EpisodeImages, true),
            ],
            Self::MediaBrowser => &[(MovieMetadata, true)],
            Self::KodiMovie => &[
                (MovieMetadata, true),
                (MovieNfo, false),
                (MovieUrl, false),
                (CollectionName, true),
                (MovieImages, true),
            ],
            Self::WdtvMovie | Self::RoksboxMovie => &[(MovieMetadata, true), (MovieImages, true)],
        }
    }
    /// `stored` with every offered option filled (its default when absent) and nothing else.
    pub(crate) fn resolve(self, stored: ConsumerOptions) -> ConsumerOptions {
        let mut out = ConsumerOptions::default();
        if matches!(self, Self::KodiMovie) {
            out.movie_metadata_language = Some(stored.movie_metadata_language.unwrap_or(1));
        }
        if matches!(self, Self::KodiMovie | Self::WdtvMovie | Self::RoksboxMovie) {
            out.certification_country = Some(stored.certification_country.unwrap_or("global"));
        }
        for (option, default) in self.offered() {
            *out.slot(*option) = Some(stored.get(*option).unwrap_or(*default));
        }
        out
    }
    /// Whether every key in `input` is one this writer offers.
    fn accepts(self, input: ConsumerOptions) -> bool {
        input
            .movie_metadata_language
            .is_none_or(|id| matches!(self, Self::KodiMovie) && ConsumerOptions::valid_language(id))
            && (input.certification_country.is_none()
                || matches!(self, Self::KodiMovie | Self::WdtvMovie | Self::RoksboxMovie))
            && ALL_OPTIONS.iter().all(|option| {
                input.get(*option).is_none() || self.offered().iter().any(|(o, _)| o == option)
            })
    }
    async fn setting(self, c: &Connection) -> Result<ConsumerSetting> {
        let row=c.query("SELECT enabled,episode_mappings,revision,options_json FROM metadata_consumers WHERE media_type=? AND implementation=?",params![self.media(),self.name()]).await?.next().await?.ok_or_else(missing)?;
        let stored: ConsumerOptions =
            serde_json::from_str(&row.get::<String>(3)?).map_err(|_| {
                Error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "metadata_consumer_storage_error",
                )
            })?;
        Ok(ConsumerSetting {
            implementation: self.name().into(),
            enabled: row.get::<i64>(0)? == 1,
            episode_mappings: row.get::<i64>(1)? == 1,
            options: self.resolve(stored),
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
    body: std::result::Result<Json<serde_json::Value>, JsonRejection>,
) -> Result<Json<ConsumerSetting>> {
    let selected = consumer.select(&key)?;
    let Json(raw) = body.map_err(|_| invalid())?;
    // A key is refused when present at all, even as null (which would deserialize as absent).
    if let Some(options) = raw.get("options").and_then(serde_json::Value::as_object) {
        let offered = serde_json::to_value(selected.resolve(ConsumerOptions::default()))
            .map_err(|_| invalid())?;
        if options.keys().any(|k| offered.get(k).is_none()) {
            return Err(invalid());
        }
    }
    let input: ConsumerUpdate = serde_json::from_value(raw).map_err(|_| invalid())?;
    save(&db, consumer, key, input).await
}
/// Saves one writer's settings (the native handler and the v3 resources).
pub(crate) async fn save(
    db: &Arc<Database>,
    consumer: Consumer,
    key: String,
    input: ConsumerUpdate,
) -> Result<Json<ConsumerSetting>> {
    let consumer = consumer.select(&key)?;
    if input.revision <= 0
        || (input.episode_mappings && !matches!(consumer, Consumer::Plex))
        || input
            .options
            .is_some_and(|options| !consumer.accepts(options))
    {
        return Err(invalid());
    }
    // Serialize settings changes with explicit writes and existing library jobs.
    let _guard = import::acquire_resume_guard(db).map_err(|_| busy())?;
    let c = db.connect().await?;
    let tx = c.transaction().await?;
    // Changed keys over the current values; the revision fence below rejects a concurrent change.
    let previous = consumer.setting(&tx).await?.options;
    let mut options = previous;
    if let Some(changes) = input.options {
        options.certification_country = changes
            .certification_country
            .or(previous.certification_country);
        options.movie_metadata_language = changes
            .movie_metadata_language
            .or(previous.movie_metadata_language);
        for option in ALL_OPTIONS {
            if let Some(value) = changes.get(option) {
                *options.slot(option) = Some(value);
            }
        }
    }
    let stored = serde_json::to_string(&options).map_err(|_| invalid())?;
    if tx.execute("UPDATE metadata_consumers SET enabled=?,episode_mappings=?,options_json=?,revision=revision+1 WHERE media_type=? AND implementation=? AND revision=? AND revision<9007199254740991",
        params![i64::from(input.enabled),i64::from(input.episode_mappings),stored,consumer.media(),consumer.name(),input.revision]).await?!=1 {return Err(conflict());}
    // Options choose a writer's targets, so a job paused part-way holds a cursor into the old list.
    // It starts again from the first target, its carried result dropped; the new generation keeps a
    // pass that read the old cursor from settling it.
    if consumer.resolve(options) != consumer.resolve(previous) {
        tx.execute(
            "UPDATE metadata_write_jobs SET resume_consumer=0,resume_target=0,resume_episode=NULL,last_error=NULL,last_path=NULL,
              generation=min(generation+1,9007199254740991)
             WHERE media_type=? AND state='pending' AND (resume_consumer!=0 OR resume_target!=0 OR resume_episode IS NOT NULL)",
            [consumer.media()],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(ConsumerSetting {
        implementation: key,
        enabled: input.enabled,
        episode_mappings: input.episode_mappings,
        options,
        revision: input.revision + 1,
    }))
}

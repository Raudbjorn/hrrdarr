//! Read-only, bounded catalog lookup. Selected adds fetch details again before opening a DB transaction.
use crate::providers::http::{HttpClient, HttpError, HttpRequestBody, MAX_BODY_BYTES};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use config::{MOVIE_ORIGIN, TV_ORIGIN};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
const MAX_RESULTS: usize = 100;
const MAX_EPISODES: usize = 10000;
const MAX_CHANGED_MOVIES: usize = 100_000;
const MAX_CHANGED_BYTES: usize = 4 * 1024 * 1024;
// A series document includes every episode and its overview in one response.
const MAX_SERIES_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_SERIES_RUNTIME_MINUTES: i64 = i32::MAX as i64;
#[derive(Debug)]
pub enum MetadataError {
    InvalidInput,
    NotFound,
    Unavailable,
    Busy,
    RateLimited(Option<u32>),
    ResponseTooLarge,
    InvalidResponse,
}
impl std::fmt::Display for MetadataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Metadata operation failed")
    }
}
impl std::error::Error for MetadataError {}
impl IntoResponse for MetadataError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::InvalidInput => (
                StatusCode::BAD_REQUEST,
                "invalid_metadata_query",
                "Use a title or a valid scoped catalog identifier",
            ),
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                "metadata_not_found",
                "Catalog record was not found",
            ),
            Self::Busy => (
                StatusCode::SERVICE_UNAVAILABLE,
                "metadata_busy",
                "Metadata service is busy; retry later",
            ),
            Self::RateLimited(_) => (
                StatusCode::TOO_MANY_REQUESTS,
                "metadata_rate_limited",
                "Metadata service rate limit reached",
            ),
            Self::ResponseTooLarge => (
                StatusCode::BAD_GATEWAY,
                "metadata_response_too_large",
                "This series catalog exceeds the supported size of 16 MiB",
            ),
            Self::InvalidResponse => (
                StatusCode::BAD_GATEWAY,
                "invalid_metadata_response",
                "Metadata response is invalid or exceeds supported bounds",
            ),
            Self::Unavailable => (
                StatusCode::BAD_GATEWAY,
                "metadata_unavailable",
                "Metadata service request failed",
            ),
        };
        let mut response = (
            status,
            Json(crate::api::ApiErrorEnvelope::new(code, message)),
        )
            .into_response();
        if let Self::RateLimited(Some(seconds)) = self
            && let Ok(value) = seconds.to_string().parse()
        {
            response.headers_mut().insert("retry-after", value);
        }
        response
    }
}
impl From<HttpError> for MetadataError {
    fn from(error: HttpError) -> Self {
        match error {
            HttpError::Busy => Self::Busy,
            HttpError::RateLimited {
                retry_after_seconds,
            } => Self::RateLimited(retry_after_seconds),
            HttpError::ResponseTooLarge | HttpError::InvalidResponse => Self::InvalidResponse,
            _ => Self::Unavailable,
        }
    }
}
pub mod collections;
pub mod config;
pub mod description;
mod direct;
pub mod discovery;
mod lookup_query;
pub(crate) mod scene;
pub(crate) mod scene_cloud;
pub mod tv_source;
pub use collections::{
    CollectionAssociation, CollectionDetails, CollectionMember, CollectionSummary,
    MovieWithCollection,
};
pub use config::{MetadataFallbackMode, MetadataOriginConfig, MetadataOriginStatus};
pub use description::{MovieDescription, MovieRating, TitleTranslation};
pub use discovery::DiscoveryCandidate;

type Result<T> = std::result::Result<T, MetadataError>;
/// An identity of another catalog that the TV catalog can map to a TVDB series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TvExternalId<'a> {
    Tmdb(i64),
    Imdb(&'a str),
}
#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
pub struct LookupResult {
    pub media_type: crate::api::MediaDomain,
    pub external_id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub imdb_id: Option<String>,
    /// The start of the provider's overview, when the search document carries one.
    pub overview: Option<String>,
    /// Network for a series, studio for a movie.
    pub studio: Option<String>,
    pub status: Option<String>,
    /// Artwork route for the poster when the provider listed one; it may answer 404.
    pub poster: Option<String>,
    /// The library title that already has this identity.
    pub library_id: Option<i64>,
    /// Provider artwork for the artwork registry; never part of an API document.
    #[serde(skip)]
    #[ts(skip)]
    pub images: Option<Vec<(crate::artwork::CoverType, String)>>,
    /// Descriptive facts for the compatibility lookups; never part of the native document.
    #[serde(skip)]
    #[ts(skip)]
    pub facts: Box<LookupFacts>,
}
impl LookupResult {
    fn new(
        media_type: crate::api::MediaDomain,
        external_id: i64,
        title: String,
        year: Option<i64>,
        imdb_id: Option<String>,
    ) -> Self {
        Self {
            media_type,
            external_id,
            title,
            year,
            imdb_id,
            overview: None,
            studio: None,
            status: None,
            poster: None,
            library_id: None,
            images: None,
            facts: Box::default(),
        }
    }
}
/// Enough of an overview to tell titles apart, cut at a character boundary.
fn excerpt(overview: Option<String>) -> Option<String> {
    const MAX_CHARS: usize = 400;
    let text = overview?;
    let text = text.trim();
    let mut short: String = text.chars().take(MAX_CHARS).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    (!short.is_empty()).then_some(short)
}
/// What the catalog says about a title that may not be in the library. Never stored from here.
#[derive(Clone, Debug, Default)]
pub struct LookupFacts {
    pub runtime: Option<i64>,
    pub overview: Option<String>,
    pub status: Option<String>,
    pub genres: Vec<String>,
    pub original_language: Option<i64>,
    pub imdb_id: Option<String>,
    pub network: Option<String>,
    pub first_aired: Option<String>,
    pub seasons: Vec<i64>,
    pub season_types: Vec<SeasonType>,
    pub studio: Option<String>,
    pub original_title: Option<String>,
    pub certification: Option<String>,
    pub in_cinemas: Option<String>,
    pub digital_release: Option<String>,
    pub physical_release: Option<String>,
    pub ratings: Vec<MovieRating>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct SeriesTranslation {
    pub language: String,
    pub title: String,
    pub overview: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct MovieAlternativeTitle {
    pub title: String,
    pub source_type: String,
    pub source_id: i64,
    pub year: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
pub struct SeriesDetails {
    #[serde(skip)]
    #[ts(skip)]
    pub actors: Option<Vec<(String, String)>>,
    pub overview: Option<String>,
    pub first_aired: Option<String>,
    #[serde(default)]
    pub last_aired: Option<String>,
    #[serde(default)]
    pub air_time: Option<String>,
    #[serde(default)]
    pub original_title: Option<String>,
    pub certification: Option<String>,
    pub rating: Option<f64>,
    #[serde(default)]
    pub ratings_votes: Option<i64>,
    pub tmdb_id: Option<i64>,
    #[serde(default)]
    pub tv_rage_id: Option<i64>,
    #[serde(default)]
    pub tvmaze_id: Option<i64>,
    #[serde(default)]
    pub mal_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub anilist_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub season_type: Option<String>,
    #[serde(default)]
    pub season_types: Option<Vec<SeasonType>>,
    #[serde(default)]
    pub translations: Option<Vec<SeriesTranslation>>,
    pub runtime: Option<i64>,
    pub network: Option<String>,
    pub original_country: Option<String>,
    pub status: Option<String>,
    pub genres: Option<Vec<String>>,
    pub original_language: Option<i64>,
    pub tvdb_id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub imdb_id: Option<String>,
    pub seasons: Vec<i64>,
    #[serde(skip)]
    #[ts(skip)]
    pub season_titles: BTreeMap<i64, Option<String>>,
    pub episodes: Vec<EpisodeDetails>,
    #[serde(skip)]
    #[ts(skip)]
    pub dvd_mapping: Option<DvdMapping>,
    /// True when the metadata provider already returned episodes in the requested `season_type`
    /// (SkyHook v2 / direct TVDB v4) and legacy `dvdSeason`/`dvdEpisodeNumber` remapping must not run.
    #[serde(skip)]
    #[ts(skip)]
    pub order_from_provider: bool,
    /// Keyed by season number and provider episode ID. Missing keys preserve sparse facts.
    #[serde(skip)]
    #[ts(skip)]
    pub season_posters: BTreeMap<i64, Option<String>>,
    #[serde(skip)]
    #[ts(skip)]
    pub season_banners: BTreeMap<i64, Option<String>>,
    #[serde(skip)]
    #[ts(skip)]
    pub episode_credits: BTreeMap<i64, String>,
    #[serde(skip)]
    #[ts(skip)]
    pub episode_stills: BTreeMap<i64, Option<String>>,
    /// Provider artwork for the artwork registry; never part of an API document. `None` is
    /// absent from the source document and preserves recorded sources.
    #[serde(skip)]
    #[ts(skip)]
    pub images: Option<Vec<(crate::artwork::CoverType, String)>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DvdMapping {
    /// TVDB episode ID -> [aired season, aired number, DVD season, DVD number].
    pub(crate) coordinates: BTreeMap<i64, [i64; 4]>,
    pub(crate) extra_seasons: BTreeSet<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
pub struct EpisodeDetails {
    pub tvdb_id: i64,
    pub season: i64,
    pub number: i64,
    pub title: String,
    pub air_date: Option<String>,
    pub air_date_utc: Option<String>,
    pub absolute_episode_number: Option<i64>,
    pub runtime: Option<i64>,
    pub overview: Option<String>,
    pub finale_type: Option<String>,
    #[serde(default)]
    pub aired_after_season_number: Option<i64>,
    #[serde(default)]
    pub aired_before_season_number: Option<i64>,
    #[serde(default)]
    pub aired_before_episode_number: Option<i64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
pub struct MovieDetails {
    pub certification: Option<String>,
    pub studio: Option<String>,
    pub genres: Option<Vec<String>>,
    pub keywords: Option<Vec<String>>,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub imdb_id: Option<String>,
    pub runtime: Option<i64>,
    pub status: Option<String>,
    pub in_cinemas: Option<String>,
    pub digital_release: Option<String>,
    pub physical_release: Option<String>,
    pub secondary_year: Option<i64>,
    pub original_language: Option<i64>,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default)]
    pub youtube_trailer_id: Option<String>,
    #[serde(default)]
    pub popularity: Option<f64>,
    // None is absent metadata; Some([]) is an explicitly empty title set.
    pub alternative_titles: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub alternative_title_records: Option<Vec<MovieAlternativeTitle>>,
    // None is absent metadata (existing credits are preserved); Some([]) explicitly clears them.
    #[serde(default)]
    pub credits: Option<Vec<CreditDetails>>,
    // Absent preserves stored membership; Clear (wire null) removes it; Present sets it.
    #[serde(default)]
    pub collection: CollectionAssociation,
    /// Provider artwork for the artwork registry; never part of an API document. `None` is
    /// absent from the source document and preserves recorded sources.
    #[serde(skip)]
    #[ts(skip)]
    pub images: Option<Vec<(crate::artwork::CoverType, String)>>,
    /// Original title, overview, ratings and title translations; each group is sparse.
    #[serde(default)]
    pub description: MovieDescription,
    // None is absent metadata (stored recommendations are preserved); Some([]) clears them.
    #[serde(default)]
    pub recommendations: Option<Vec<i64>>,
}
pub use collections::CollectionSummary as CollectionRef;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
pub enum CreditKind {
    Cast,
    Crew,
}
impl CreditKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cast => "cast",
            Self::Crew => "crew",
        }
    }
}
/// Remote provider image reference; never a local media-cover path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct CreditImage {
    pub cover_type: String,
    pub url: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct CreditDetails {
    pub credit_tmdb_id: String,
    pub person_tmdb_id: i64,
    pub person_name: String,
    pub department: Option<String>,
    pub job: Option<String>,
    pub character: Option<String>,
    pub order: i64,
    pub kind: CreditKind,
    pub images: Vec<CreditImage>,
}
pub const MAX_CREDITS: usize = 500;
const MAX_CREDIT_IMAGES: usize = 8;
const MAX_IMAGE_URL: usize = 2048;
const MAX_CREDIT_ORDER: i64 = 100_000;
const CREDIT_COVER_TYPES: [&str; 6] = [
    "poster",
    "banner",
    "fanart",
    "screenshot",
    "headshot",
    "clearlogo",
];
pub struct MetadataClient {
    http: HttpClient,
    config: MetadataOriginConfig,
    direct: direct::DirectState,
}
/// The movie service serves PascalCase keys (`TmdbId`, `Images[].CoverType`) while the
/// wire structs are camelCase. Lower the first character of an object key; camelCase keys pass
/// through unchanged.
fn camel_key(key: String) -> String {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_uppercase() => {
            let mut lowered = String::with_capacity(key.len());
            lowered.push(first.to_ascii_lowercase());
            lowered.push_str(chars.as_str());
            lowered
        }
        _ => key,
    }
}
/// `camel_key` applied to every object key of an already decoded document, for tests that build
/// documents from fixtures. Responses go through [`CamelDocument`] instead.
#[cfg(test)]
fn camel_keys(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => map
            .into_iter()
            .map(|(key, value)| (camel_key(key), camel_keys(value)))
            .collect(),
        serde_json::Value::Array(items) => items.into_iter().map(camel_keys).collect(),
        other => other,
    }
}
/// A movie-service document decoded straight from the response with `camel_key` applied while
/// reading. Decoding through `serde_json::Value` first would let the last of two repeated keys
/// win, and lowering would merge `TmdbId` with `tmdbId`; both are rejected here instead, so the
/// typed decode sees exactly one value per field. serde_json still bounds the nesting depth.
pub(super) struct CamelDocument(pub(super) serde_json::Value);
impl<'de> Deserialize<'de> for CamelDocument {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = CamelDocument;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON document without repeated keys")
            }
            fn visit_bool<E>(self, v: bool) -> std::result::Result<CamelDocument, E> {
                Ok(CamelDocument(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> std::result::Result<CamelDocument, E> {
                Ok(CamelDocument(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> std::result::Result<CamelDocument, E> {
                Ok(CamelDocument(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> std::result::Result<CamelDocument, E> {
                Ok(CamelDocument(v.into()))
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<CamelDocument, E> {
                Ok(CamelDocument(v.into()))
            }
            fn visit_string<E>(self, v: String) -> std::result::Result<CamelDocument, E> {
                Ok(CamelDocument(v.into()))
            }
            fn visit_unit<E>(self) -> std::result::Result<CamelDocument, E> {
                Ok(CamelDocument(serde_json::Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<CamelDocument, A::Error> {
                let mut items = Vec::new();
                while let Some(CamelDocument(item)) = seq.next_element()? {
                    items.push(item);
                }
                Ok(CamelDocument(items.into()))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<CamelDocument, A::Error> {
                let mut object = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    let key = camel_key(key);
                    if object.contains_key(&key) {
                        return Err(serde::de::Error::custom("repeated key"));
                    }
                    let CamelDocument(value) = map.next_value()?;
                    object.insert(key, value);
                }
                Ok(CamelDocument(object.into()))
            }
        }
        d.deserialize_any(Visitor)
    }
}

impl MetadataClient {
    pub fn new() -> Result<Self> {
        Self::with_config(MetadataOriginConfig::default())
    }
    pub fn from_env() -> Result<Self> {
        Self::with_config(MetadataOriginConfig::from_env()?)
    }
    pub fn with_config(config: MetadataOriginConfig) -> Result<Self> {
        let config = config.validated()?;
        Ok(Self {
            http: HttpClient::new()?,
            config,
            direct: direct::DirectState::default(),
        })
    }
    pub fn config_status(&self) -> MetadataOriginStatus {
        self.config.status()
    }
    /// Injection is limited to the fixed service origins or a local fixture server.
    pub fn with_origins(tv: &str, movies: &str) -> Result<Self> {
        fn origin(value: &str, production: &str) -> Result<String> {
            if value == production {
                return Ok(value.into());
            }
            let url = url::Url::parse(value).map_err(|_| MetadataError::InvalidInput)?;
            if url.scheme() != "http"
                || url.host_str() != Some("127.0.0.1")
                || url.port().is_none_or(|port| port == 0)
                || !(url.path() == "/" || (production == TV_ORIGIN && url.path() == "/v2/tvdb/"))
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
                || value != url.as_str()
            {
                return Err(MetadataError::InvalidInput);
            }
            Ok(value.into())
        }
        let tv_origin = origin(tv, TV_ORIGIN)?;
        let movie_origin = origin(movies, MOVIE_ORIGIN)?;
        let (xem_origin, sonarr_services_origin) = if tv_origin == TV_ORIGIN {
            (
                config::THEXEM_ORIGIN.to_owned(),
                config::SONARR_SERVICES_ORIGIN.to_owned(),
            )
        } else {
            let root = config::loopback_root(&tv_origin);
            (root.clone(), format!("{root}v1/"))
        };
        Ok(Self {
            http: HttpClient::new()?,
            config: MetadataOriginConfig {
                tv_origin,
                movie_origin,
                xem_origin,
                sonarr_services_origin,
                ..Default::default()
            },
            direct: direct::DirectState::default(),
        })
    }
    fn fallback_worthy(error: &MetadataError) -> bool {
        matches!(
            error,
            MetadataError::Unavailable | MetadataError::Busy | MetadataError::RateLimited(_)
        )
    }
    async fn fetch_movie<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
        query: &[(String, String)],
    ) -> Result<T> {
        self.fetch_movie_bounded(path, query, MAX_BODY_BYTES).await
    }
    async fn fetch_movie_bounded<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
        query: &[(String, String)],
        limit: usize,
    ) -> Result<T> {
        let CamelDocument(document) = self
            .fetch_service(
                2,
                &format!("{}{path}", self.config.movie_origin),
                query,
                limit,
                None,
            )
            .await?;
        serde_json::from_value(document).map_err(|_| MetadataError::InvalidResponse)
    }
    async fn fetch_service<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        lane: u128,
        url: &str,
        query: &[(String, String)],
        response_limit: usize,
        english_fallback: Option<String>,
    ) -> Result<T> {
        // One stable lane per service preserves cooldowns across requests without unbounded identities.
        let operation = self
            .http
            .operation(Uuid::from_u128(lane))?
            .with_response_limit(response_limit);
        let mut response = operation
            .request(url, query, &[], HttpRequestBody::Empty)
            .await;
        // Reuse the same pacing permit and deadline. Never retry a 400 from English.
        if matches!(&response, Ok(reply) if reply.status == 400)
            && let Some(english) = english_fallback
        {
            let mut fallback = query.to_vec();
            if let Some((_, language)) = fallback.iter_mut().find(|(key, _)| key == "language") {
                *language = "eng".into();
            }
            response = operation
                .request(&english, &fallback, &[], HttpRequestBody::Empty)
                .await;
        }
        let response = response.map_err(|error| match error {
            HttpError::ResponseTooLarge if response_limit == MAX_SERIES_BYTES => {
                MetadataError::ResponseTooLarge
            }
            other => other.into(),
        })?;
        match response.status {
            404 => return Err(MetadataError::NotFound),
            200 => (),
            _ => return Err(MetadataError::Unavailable),
        }
        if response.body.len() > MAX_BODY_BYTES {
            return tokio::task::spawn_blocking(move || serde_json::from_slice(&response.body))
                .await
                .map_err(|_| MetadataError::Unavailable)?
                .map_err(|_| MetadataError::InvalidResponse);
        }
        serde_json::from_slice(&response.body).map_err(|_| MetadataError::InvalidResponse)
    }
    pub async fn series(&self, id: i64) -> Result<SeriesDetails> {
        self.series_in_order(id, "en", "official").await
    }
    pub(crate) async fn series_configured_order(
        &self,
        db: &crate::db::Database,
        id: i64,
        order: &str,
    ) -> Result<SeriesDetails> {
        let language = tv_source::configured(db, Some(id)).await?;
        self.series_in_order(id, &language, order).await
    }
    pub(crate) async fn series_in(&self, id: i64, language: &str) -> Result<SeriesDetails> {
        self.series_in_order(id, language, "official").await
    }
    pub async fn series_in_order(
        &self,
        id: i64,
        language: &str,
        order: &str,
    ) -> Result<SeriesDetails> {
        input_id(id)?;
        if !tv_source::allowed(language) || !valid_order(order) {
            return Err(MetadataError::InvalidInput);
        }
        if self.config.uses_tv_proxy() {
            match self.show_in(id, language, order).await {
                Ok((show, from_v2)) => return show.details_for_order(order, from_v2),
                Err(error) if Self::fallback_worthy(&error) && self.config.allows_tv_direct() => {}
                Err(error) => return Err(error),
            }
        }
        if self.config.allows_tv_direct() {
            return direct::tvdb_series(
                &self.http,
                &self.config,
                &self.direct,
                id,
                language,
                order,
            )
            .await;
        }
        Err(MetadataError::Unavailable)
    }
    async fn show_in(&self, id: i64, language: &str, order: &str) -> Result<(Show, bool)> {
        input_id(id)?;
        if !tv_source::allowed(language) || !valid_order(order) {
            return Err(MetadataError::InvalidInput);
        }
        let is_v2 = self.config.tv_origin.ends_with("/v2/tvdb/");
        let path = |lang: &str| -> Result<String> {
            if is_v2 {
                Ok(format!(
                    "{}shows/{}/{id}/{order}",
                    self.config.tv_origin,
                    tv_source::provider_language(lang)?
                ))
            } else if order == "official" || order == "dvd" {
                // Legacy root-only loopback fixtures model `/shows/{lang}/{id}`.
                Ok(format!("{}shows/{lang}/{id}", self.config.tv_origin))
            } else {
                Err(MetadataError::InvalidInput)
            }
        };
        let wire: Show = match self
            .fetch_service(
                1,
                &path(language)?,
                &[],
                MAX_SERIES_BYTES,
                (language != "en").then(|| path("en")).transpose()?,
            )
            .await
        {
            // Missing translations are not proof that the TVDB series was removed.
            Err(MetadataError::NotFound) if language != "en" => {
                return Err(MetadataError::Unavailable);
            }
            result => result?,
        };
        if wire.tvdb_id != id {
            return Err(MetadataError::InvalidResponse);
        }
        Ok((wire, is_v2))
    }
    pub async fn movie(&self, id: i64) -> Result<MovieDetails> {
        self.movie_for_country(id, "us").await
    }
    pub(crate) async fn configured_movie(
        &self,
        db: &crate::db::Database,
        id: i64,
    ) -> Result<MovieDetails> {
        let country = {
            let c = db.connect().await.map_err(|_| MetadataError::Unavailable)?;
            c.query(
                "SELECT country FROM movie_certification_settings WHERE id=1",
                (),
            )
            .await
            .map_err(|_| MetadataError::Unavailable)?
            .next()
            .await
            .map_err(|_| MetadataError::Unavailable)?
            .ok_or(MetadataError::Unavailable)?
            .get::<String>(0)
            .map_err(|_| MetadataError::Unavailable)?
        };
        self.movie_for_country(id, &country).await
    }
    async fn movie_for_country(&self, id: i64, country: &str) -> Result<MovieDetails> {
        input_id(id)?;
        if self.config.uses_movie_proxy() {
            match self.fetch_movie::<Movie>(&format!("movie/{id}"), &[]).await {
                Ok(wire) => {
                    if wire.tmdb_id != id {
                        return Err(MetadataError::InvalidResponse);
                    }
                    return wire.details_for(country);
                }
                Err(error)
                    if Self::fallback_worthy(&error) && self.config.allows_movie_direct() => {}
                Err(error) => return Err(error),
            }
        }
        if self.config.allows_movie_direct() {
            return direct::tmdb_movie(&self.http, &self.config, id, country).await;
        }
        Err(MetadataError::Unavailable)
    }
    /// Incremental changed movie IDs since `since` (`movie/changed?since=YYYY-MM-DDTHH:MM:SSZ`),
    /// with direct TMDB `movie/changes` fallback when configured.
    pub async fn changed_movies(&self, since: chrono::DateTime<chrono::Utc>) -> Result<Vec<i64>> {
        if self.config.uses_movie_proxy() {
            let since_param = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
            match self
                .fetch_movie_bounded::<Vec<i64>>(
                    "movie/changed",
                    &[("since".into(), since_param)],
                    MAX_CHANGED_BYTES,
                )
                .await
            {
                Ok(ids) => {
                    if ids.len() > MAX_CHANGED_MOVIES {
                        return Err(MetadataError::InvalidResponse);
                    }
                    let mut out = BTreeSet::new();
                    for id in ids {
                        identity(id)?;
                        out.insert(id);
                    }
                    return Ok(out.into_iter().collect());
                }
                Err(error)
                    if Self::fallback_worthy(&error) && self.config.allows_movie_direct() => {}
                Err(error) => return Err(error),
            }
        }
        if self.config.allows_movie_direct() {
            return direct::tmdb_changed_movies(&self.http, &self.config, since).await;
        }
        Err(MetadataError::Unavailable)
    }
    pub async fn lookup_tv(&self, term: &str) -> Result<Vec<LookupResult>> {
        self.lookup_tv_in(term, "en", "official").await
    }
    pub(crate) async fn lookup_tv_configured(
        &self,
        db: &crate::db::Database,
        term: &str,
    ) -> Result<Vec<LookupResult>> {
        self.lookup_tv_order(db, term, "official").await
    }
    pub(crate) async fn lookup_tv_order(
        &self,
        db: &crate::db::Database,
        term: &str,
        order: &str,
    ) -> Result<Vec<LookupResult>> {
        let tvdb = match lookup_query::parse_tv_query(term)? {
            lookup_query::TvLookupQuery::Tvdb(id) => Some(id),
            _ => None,
        };
        let language = tv_source::configured(db, tvdb).await?;
        self.lookup_tv_in(term, &language, order).await
    }
    /// Series the TV catalog maps to a TMDb or IMDb id (the catalog's `tmdb:N` / `imdb:ttN` search
    /// terms). A result that names a different IMDb id than the one requested is dropped.
    pub(crate) async fn lookup_tv_external_configured(
        &self,
        db: &crate::db::Database,
        external: TvExternalId<'_>,
    ) -> Result<Vec<LookupResult>> {
        let term = match external {
            TvExternalId::Tmdb(id) => {
                input_id(id)?;
                format!("tmdb:{id}")
            }
            TvExternalId::Imdb(id) if valid_imdb(id) => format!("imdb:{id}"),
            TvExternalId::Imdb(_) => return Err(MetadataError::InvalidInput),
        };
        let language = tv_source::configured(db, None).await?;
        let results = self.search_tv(term, &language).await?;
        Ok(match external {
            TvExternalId::Imdb(id) => results
                .into_iter()
                .filter(|r| r.imdb_id.as_deref().is_none_or(|known| known == id))
                .collect(),
            TvExternalId::Tmdb(_) => results,
        })
    }
    async fn lookup_tv_show_entry(
        &self,
        id: i64,
        language: &str,
        order: &str,
    ) -> Result<Option<LookupResult>> {
        if self.config.uses_tv_proxy() {
            match self.show_in(id, language, order).await {
                Ok((show, from_v2)) => {
                    let facts = Box::new(show.facts()?);
                    let show = show.details_for_order(order, from_v2)?;
                    return Ok(Some(LookupResult {
                        overview: excerpt(show.overview),
                        studio: show.network,
                        status: show.status,
                        images: show.images,
                        facts,
                        ..LookupResult::new(
                            crate::api::MediaDomain::Tv,
                            show.tvdb_id,
                            show.title,
                            show.year,
                            show.imdb_id,
                        )
                    }));
                }
                Err(MetadataError::NotFound) => return Ok(None),
                Err(error) if Self::fallback_worthy(&error) && self.config.allows_tv_direct() => {}
                Err(error) => return Err(error),
            }
        }
        if self.config.allows_tv_direct() {
            return match direct::tvdb_series(
                &self.http,
                &self.config,
                &self.direct,
                id,
                language,
                order,
            )
            .await
            {
                Ok(show) => Ok(Some(show.lookup_result())),
                Err(MetadataError::NotFound) => Ok(None),
                Err(error) => Err(error),
            };
        }
        Err(MetadataError::Unavailable)
    }
    async fn lookup_tv_external_term(
        &self,
        term: String,
        remote_id: &str,
        expected_imdb: Option<&str>,
        language: &str,
        order: &str,
    ) -> Result<Vec<LookupResult>> {
        let mut results = if self.config.uses_tv_proxy() {
            match self.search_tv(term, language).await {
                Ok(items) => items,
                Err(error) if Self::fallback_worthy(&error) && self.config.allows_tv_direct() => {
                    direct::tvdb_remote_lookup(&self.http, &self.config, &self.direct, remote_id)
                        .await?
                }
                Err(error) => return Err(error),
            }
        } else if self.config.allows_tv_direct() {
            direct::tvdb_remote_lookup(&self.http, &self.config, &self.direct, remote_id).await?
        } else {
            return Err(MetadataError::Unavailable);
        };
        if let Some(imdb_id) = expected_imdb {
            results.retain(|r| r.imdb_id.as_deref().is_none_or(|known| known == imdb_id));
        }
        if order != "official" {
            let mut ordered = Vec::new();
            for item in results.into_iter().take(5) {
                if let Some(entry) = self
                    .lookup_tv_show_entry(item.external_id, language, order)
                    .await?
                {
                    ordered.push(entry);
                }
            }
            return Ok(ordered);
        }
        Ok(results)
    }
    async fn lookup_tv_in(
        &self,
        term: &str,
        language: &str,
        order: &str,
    ) -> Result<Vec<LookupResult>> {
        if !valid_order(order) {
            return Err(MetadataError::InvalidInput);
        }
        use lookup_query::TvLookupQuery;
        match lookup_query::parse_tv_query(term)? {
            TvLookupQuery::Tvdb(id) => Ok(self
                .lookup_tv_show_entry(id, language, order)
                .await?
                .into_iter()
                .collect()),
            TvLookupQuery::Imdb(id) => {
                self.lookup_tv_external_term(format!("imdb:{id}"), &id, Some(&id), language, order)
                    .await
            }
            TvLookupQuery::Tmdb(id) => {
                let raw = id.to_string();
                self.lookup_tv_external_term(format!("tmdb:{id}"), &raw, None, language, order)
                    .await
            }
            TvLookupQuery::Mal(id) => {
                let raw = id.to_string();
                self.lookup_tv_external_term(format!("mal:{id}"), &raw, None, language, order)
                    .await
            }
            TvLookupQuery::Anilist(id) => {
                let raw = id.to_string();
                self.lookup_tv_external_term(format!("anilist:{id}"), &raw, None, language, order)
                    .await
            }
            TvLookupQuery::Tvmaze(id) => {
                let raw = id.to_string();
                self.lookup_tv_external_term(format!("tvmaze:{id}"), &raw, None, language, order)
                    .await
            }
            TvLookupQuery::TvdbSlug(slug) => {
                if order != "official" {
                    return Err(MetadataError::InvalidInput);
                }
                self.search_tv(slug, language).await
            }
            TvLookupQuery::Text(term) => {
                if order != "official" {
                    return Err(MetadataError::InvalidInput);
                }
                if let Some(split) = split_year(&term) {
                    return by_year(split, |q| self.search_tv(q.to_owned(), language)).await;
                }
                self.search_tv(term, language).await
            }
        }
    }
    async fn search_tv(&self, term: String, language: &str) -> Result<Vec<LookupResult>> {
        if self.config.uses_tv_proxy() {
            let (url, fallback, params) = if self.config.tv_origin.ends_with("/v2/tvdb/") {
                let url = format!("{}search/", self.config.tv_origin);
                (
                    url.clone(),
                    url,
                    vec![
                        (
                            "language".into(),
                            tv_source::provider_language(language)?.to_owned(),
                        ),
                        ("term".into(), term.to_lowercase()),
                    ],
                )
            } else {
                (
                    format!("{}search/{language}", self.config.tv_origin),
                    format!("{}search/en", self.config.tv_origin),
                    vec![("term".into(), term.clone())],
                )
            };
            match self
                .fetch_service::<Vec<Show>>(
                    1,
                    &url,
                    &params,
                    MAX_BODY_BYTES,
                    (language != "en").then_some(fallback),
                )
                .await
            {
                Ok(results) => {
                    return validate_results(
                        results
                            .into_iter()
                            .map(Show::summary)
                            .collect::<Result<Vec<_>>>()?,
                    );
                }
                Err(MetadataError::NotFound) => return Ok(vec![]),
                Err(error) if Self::fallback_worthy(&error) && self.config.allows_tv_direct() => {}
                Err(error) => return Err(error),
            }
        }
        if self.config.allows_tv_direct() {
            return direct::tvdb_search(&self.http, &self.config, &self.direct, &term).await;
        }
        Err(MetadataError::Unavailable)
    }
    pub async fn lookup_movie(&self, term: &str) -> Result<Vec<LookupResult>> {
        use lookup_query::MovieLookupQuery;
        match lookup_query::parse_movie_query(term)? {
            MovieLookupQuery::Tmdb(id) => match self.movie(id).await {
                Ok(movie) => Ok(vec![movie.summary()]),
                Err(MetadataError::NotFound) => Ok(vec![]),
                Err(error) => Err(error),
            },
            MovieLookupQuery::Imdb(id) => {
                if self.config.uses_movie_proxy() {
                    // This route answers with a list, unlike `movie/{id}`.
                    let result: Result<Vec<Movie>> =
                        self.fetch_movie(&format!("movie/imdb/{id}"), &[]).await;
                    match result {
                        Ok(movies) => {
                            return validate_results(
                                movies
                                    .into_iter()
                                    .filter(|movie| movie.imdb_id.as_deref() == Some(id.as_str()))
                                    .map(|movie| movie.details().map(|movie| movie.summary()))
                                    .collect::<Result<Vec<_>>>()?,
                            );
                        }
                        Err(MetadataError::NotFound) => return Ok(vec![]),
                        Err(error)
                            if Self::fallback_worthy(&error)
                                && self.config.allows_movie_direct() => {}
                        Err(error) => return Err(error),
                    }
                }
                if self.config.allows_movie_direct() {
                    return direct::tmdb_find_imdb(&self.http, &self.config, &id).await;
                }
                Err(MetadataError::Unavailable)
            }
            MovieLookupQuery::Text(term) => {
                if let Some(split) = split_year(&term) {
                    return by_year(split, |q| self.search_movie(q.to_owned())).await;
                }
                self.search_movie(term).await
            }
        }
    }
    async fn search_movie(&self, term: String) -> Result<Vec<LookupResult>> {
        if self.config.uses_movie_proxy() {
            match self
                .fetch_movie::<Vec<Movie>>("search", &[("q".into(), term.clone())])
                .await
            {
                Ok(results) => {
                    return validate_results(
                        results
                            .into_iter()
                            .map(|movie| movie.details().map(|movie| movie.summary()))
                            .collect::<Result<Vec<_>>>()?,
                    );
                }
                Err(MetadataError::NotFound) => return Ok(vec![]),
                Err(error)
                    if Self::fallback_worthy(&error) && self.config.allows_movie_direct() => {}
                Err(error) => return Err(error),
            }
        }
        if self.config.allows_movie_direct() {
            return direct::tmdb_search(&self.http, &self.config, &term).await;
        }
        Err(MetadataError::Unavailable)
    }
}
/// A search term that ends in a release year.
#[derive(Debug, PartialEq)]
struct YearTerm<'a> {
    whole: &'a str,
    title: &'a str,
    year: i64,
    /// `Title (2021)` can only be a year. In `Title 2049` the number may belong to the title.
    certain: bool,
}
fn split_year(term: &str) -> Option<YearTerm<'_>> {
    let (head, year, certain) = match term.strip_suffix(')') {
        Some(inner) => {
            let (head, year) = inner.rsplit_once('(')?;
            (head, year, true)
        }
        None => {
            let (head, year) = term.rsplit_once(char::is_whitespace)?;
            (head, year, false)
        }
    };
    let title = head.trim();
    let year = (year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()))
        .then(|| year.parse::<i64>().ok())
        .flatten()
        .filter(|year| (1870..=2199).contains(year))?;
    (!title.is_empty()).then_some(YearTerm {
        whole: term,
        title,
        year,
        certain,
    })
}
/// The catalogues treat a year as title text, so search the title and put its year first.
async fn by_year<'a, F>(
    term: YearTerm<'a>,
    search: impl Fn(&'a str) -> F,
) -> Result<Vec<LookupResult>>
where
    F: Future<Output = Result<Vec<LookupResult>>>,
{
    if !term.certain {
        let results = search(term.whole).await?;
        if !results.is_empty() {
            return Ok(results);
        }
    }
    let mut results = search(term.title).await?;
    results.sort_by_key(|result| result.year != Some(term.year));
    Ok(results)
}
fn input_id(id: i64) -> Result<()> {
    if !(1..=i32::MAX as i64).contains(&id) {
        Err(MetadataError::InvalidInput)
    } else {
        Ok(())
    }
}
fn parse_id(value: &str) -> Result<i64> {
    let value = value.trim();
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(MetadataError::InvalidInput);
    }
    let id = value.parse().map_err(|_| MetadataError::InvalidInput)?;
    input_id(id)?;
    Ok(id)
}
fn identity(id: i64) -> Result<()> {
    input_id(id).map_err(|_| MetadataError::InvalidResponse)
}
fn text(value: &str, max: usize, multiline: bool) -> Result<()> {
    if value.trim().is_empty()
        || value.len() > max
        || value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(())
}
/// Blank scalar facts are unknown; preserve supplied nonblank spelling.
pub(crate) fn canonical_scalar(value: Option<String>) -> Result<Option<String>> {
    value
        .map(|value| {
            if value.len() > 1024 || value.chars().any(char::is_control) {
                return Err(MetadataError::InvalidResponse);
            }
            Ok((!value.trim().is_empty()).then_some(value))
        })
        .transpose()
        .map(Option::flatten)
}
pub(crate) fn canonical_country(value: Option<String>) -> Result<Option<String>> {
    canonical_scalar(value)?
        .map(|value| {
            if value.len() != 3 || !value.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                return Err(MetadataError::InvalidResponse);
            }
            Ok(value.to_ascii_uppercase())
        })
        .transpose()
}
/// Stable case-insensitive sets: sort lowercase keys and retain the smallest
/// original spelling for each key. Validate BEFORE deduplication (including bounds).
pub(crate) fn canonical_set(value: Option<Vec<String>>) -> Result<Option<Vec<String>>> {
    value
        .map(|values| {
            if values.len() > 128
                || serde_json::to_vec(&values)
                    .map_err(|_| MetadataError::InvalidResponse)?
                    .len()
                    > 65536
            {
                return Err(MetadataError::InvalidResponse);
            }
            let mut members = BTreeMap::<String, String>::new();
            for value in values {
                text(&value, 256, false)?;
                members
                    .entry(value.to_lowercase())
                    .and_modify(|prior| {
                        if value < *prior {
                            *prior = value.clone();
                        }
                    })
                    .or_insert(value);
            }
            Ok(members.into_values().collect())
        })
        .transpose()
}
fn canonical_datetime(value: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    let parsed = chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%.f")
        .map_err(|_| MetadataError::InvalidResponse)?
        .and_utc();
    if crate::history::canonical_timestamp(&parsed).as_deref() != Some(value) {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(parsed)
}
/// Derived at retrieval time, never from wire status or reconciliation's clock.
pub(crate) fn derive_movie_status(
    cinema: Option<&str>,
    digital: Option<&str>,
    physical: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<&'static str> {
    let cinema = cinema.map(canonical_datetime).transpose()?;
    let digital = digital.map(canonical_datetime).transpose()?;
    let physical = physical.map(canonical_datetime).transpose()?;
    if digital.is_some_and(|date| date <= now)
        || physical.is_some_and(|date| date <= now)
        || (digital.is_none()
            && physical.is_none()
            && cinema
                .is_some_and(|date| now.signed_duration_since(date) > chrono::Duration::days(90)))
    {
        Ok("released")
    } else if cinema.is_some_and(|date| date < now) {
        Ok("in_cinemas")
    } else {
        Ok("announced")
    }
}
fn valid_imdb(value: &str) -> bool {
    value.strip_prefix("tt").is_some_and(|id| {
        (7..=10).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_digit())
            && id.bytes().any(|b| b != b'0')
    })
}
fn imdb(value: Option<String>) -> Result<Option<String>> {
    match value {
        Some(value) if value.is_empty() => Ok(None),
        Some(value) if valid_imdb(&value) => Ok(Some(value)),
        None => Ok(None),
        _ => Err(MetadataError::InvalidResponse),
    }
}
fn date(value: Option<String>) -> Result<Option<String>> {
    value
        .map(|value| {
            if value.len() != 10
                || value.starts_with("0000")
                || chrono::NaiveDate::parse_from_str(&value, "%Y-%m-%d").is_err()
            {
                return Err(MetadataError::InvalidResponse);
            }
            Ok(value)
        })
        .transpose()
}
fn timestamp(value: Option<String>) -> Result<Option<String>> {
    value
        .map(|value| {
            if value.len() > 40
                || value.split_once('.').is_some_and(|(_, fraction)| {
                    fraction.bytes().take_while(u8::is_ascii_digit).count() > 9
                })
            {
                return Err(MetadataError::InvalidResponse);
            }
            let parsed = chrono::DateTime::parse_from_rfc3339(&value)
                .map_err(|_| MetadataError::InvalidResponse)?;
            crate::history::canonical_timestamp(&parsed.to_utc())
                .ok_or(MetadataError::InvalidResponse)
        })
        .transpose()
}
fn validate_results(results: Vec<LookupResult>) -> Result<Vec<LookupResult>> {
    let mut ids = BTreeSet::new();
    if results.len() > MAX_RESULTS || results.iter().any(|result| !ids.insert(result.external_id)) {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(results)
}
pub(crate) fn valid_order(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub(super) fn parse_date_or_timestamp(value: Option<String>) -> Result<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() == 10 {
        return date(Some(trimmed.to_owned()));
    }
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return date(Some(parsed.to_utc().format("%Y-%m-%d").to_string()));
    }
    Err(MetadataError::InvalidResponse)
}

#[derive(Deserialize)]
pub(super) struct TimeOfDay {
    hours: u8,
    minutes: u8,
}

pub(super) fn parse_air_time(
    air_time: Option<String>,
    time_of_day: Option<TimeOfDay>,
) -> Result<Option<String>> {
    if let Some(raw) = canonical_scalar(air_time)? {
        if raw.len() > 32 {
            return Err(MetadataError::InvalidResponse);
        }
        return Ok(Some(raw));
    }
    if let Some(t) = time_of_day {
        if t.hours > 23 || t.minutes > 59 {
            return Err(MetadataError::InvalidResponse);
        }
        return Ok(Some(format!("{:02}:{:02}", t.hours, t.minutes)));
    }
    Ok(None)
}

pub(super) fn normalize_series_lang(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    ((2..=16).contains(&lower.len())
        && lower
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')))
    .then_some(lower)
}

fn canonical_id_list(values: Option<Vec<i64>>) -> Result<Option<Vec<i64>>> {
    let Some(values) = values else {
        return Ok(None);
    };
    if values.len() > 64 {
        return Err(MetadataError::InvalidResponse);
    }
    let mut set = BTreeSet::new();
    for id in values {
        if !(1..=i64::from(i32::MAX)).contains(&id) {
            return Err(MetadataError::InvalidResponse);
        }
        set.insert(id);
    }
    Ok(Some(set.into_iter().collect()))
}

fn canonical_alt_source_type(raw: Option<String>) -> String {
    raw.map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| {
            (1..=32).contains(&s.len())
                && s.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                })
        })
        .unwrap_or_else(|| "tmdb".into())
}

pub(super) fn canonical_website(raw: Option<String>) -> Option<String> {
    let trimmed = description::blank_is_none(raw, 2048, false)
        .ok()
        .flatten()?;
    if trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let parsed = url::Url::parse(&trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.host().is_none()
    {
        return None;
    }
    Some(trimmed)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct SeasonType {
    pub name: String,
    #[serde(rename = "type")]
    pub order: String,
    pub season_numbers: Vec<u16>,
    pub episode_count: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSeriesTranslation {
    language: Option<String>,
    title: Option<String>,
    overview: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Show {
    #[serde(default, deserialize_with = "lenient")]
    actors: Option<Vec<SeriesActor>>,
    // Optional display facts must not make an otherwise valid series unsearchable.
    #[serde(default, deserialize_with = "lenient")]
    overview: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    content_rating: Option<String>,
    rating: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "lenient")]
    tmdb_id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    tv_rage_id: Option<i64>,
    #[serde(default, alias = "tvmazeId", deserialize_with = "lenient")]
    tv_maze_id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    mal_ids: Option<Vec<i64>>,
    #[serde(default, alias = "anilistIds", deserialize_with = "lenient")]
    ani_list_ids: Option<Vec<i64>>,
    #[serde(default, deserialize_with = "lenient")]
    air_time: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    time_of_day: Option<TimeOfDay>,
    #[serde(default, deserialize_with = "lenient")]
    last_aired: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    original_title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    translations: Option<Vec<WireSeriesTranslation>>,
    runtime: Option<i64>,
    network: Option<String>,
    original_country: Option<String>,
    status: Option<String>,
    genres: Option<Vec<String>>,
    original_language: Option<String>,
    tvdb_id: i64,
    title: String,
    first_aired: Option<String>,
    imdb_id: Option<String>,
    seasons: Option<Vec<Season>>,
    season_types: Option<Vec<SeasonType>>,
    episodes: Option<Vec<Episode>>,
    // Untyped on purpose: an unexpected artwork shape must never fail the whole document.
    images: Option<serde_json::Value>,
}
#[derive(Deserialize)]
struct SeriesActor {
    name: String,
    character: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Season {
    season_number: i64,
    #[serde(default, alias = "name", deserialize_with = "lenient")]
    title: Option<String>,
    images: Option<serde_json::Value>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Episode {
    #[serde(default, deserialize_with = "lenient")]
    directors: Option<Vec<String>>,
    #[serde(default, alias = "credits", deserialize_with = "lenient")]
    writers: Option<Vec<String>>,
    #[serde(default, alias = "dvdSeasonNumber", deserialize_with = "lenient")]
    dvd_season: Option<i64>,
    #[serde(default, alias = "dvdEpisode", deserialize_with = "lenient")]
    dvd_episode_number: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    aired_after_season_number: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    aired_before_season_number: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    aired_before_episode_number: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    image: Option<String>,
    tvdb_id: i64,
    season_number: i64,
    episode_number: i64,
    title: String,
    air_date: Option<String>,
    air_date_utc: Option<String>,
    absolute_episode_number: Option<i64>,
    runtime: Option<i64>,
    overview: Option<String>,
    finale_type: Option<String>,
}
fn parse_series_translations(
    raw: Option<Vec<WireSeriesTranslation>>,
) -> Option<Vec<SeriesTranslation>> {
    let raw = raw?;
    if raw.len() > 256 {
        return None;
    }
    let mut by_lang: BTreeMap<String, SeriesTranslation> = BTreeMap::new();
    for item in raw {
        let Some(language) = item.language.as_deref().and_then(normalize_series_lang) else {
            continue;
        };
        let Ok(Some(title)) = description::blank_is_none(item.title, 1024, false) else {
            continue;
        };
        let overview = description::blank_is_none(item.overview, 65_536, true)
            .ok()
            .flatten();
        if by_lang.len() < 64 || by_lang.contains_key(&language) {
            by_lang
                .entry(language.clone())
                .or_insert(SeriesTranslation {
                    language,
                    title,
                    overview,
                });
        }
    }
    Some(by_lang.into_values().collect())
}
fn parse_dvd_mapping(season_ids: &[i64], episodes: &[Episode]) -> Option<DvdMapping> {
    let mut dvd_slots = BTreeSet::new();
    episodes
        .iter()
        .map(|e| {
            let season = e.dvd_season?;
            let number = e.dvd_episode_number?;
            ((0..=i32::MAX as i64).contains(&season)
                && (0..=i32::MAX as i64).contains(&number)
                && dvd_slots.insert((season, number)))
            .then_some((
                e.tvdb_id,
                [e.season_number, e.episode_number, season, number],
            ))
        })
        .collect::<Option<BTreeMap<_, _>>>()
        .filter(|map| !map.is_empty())
        .and_then(|coordinates| {
            let mut extra_seasons = dvd_slots
                .into_iter()
                .map(|(s, _)| s)
                .collect::<BTreeSet<_>>();
            for season in season_ids {
                extra_seasons.remove(season);
            }
            (season_ids.len() + extra_seasons.len() <= 1000).then_some(DvdMapping {
                coordinates,
                extra_seasons,
            })
        })
}
fn series_status(value: Option<String>) -> Result<Option<String>> {
    Ok(
        canonical_scalar(value)?.map(|value| match value.to_lowercase().as_str() {
            "ended" => "ended".into(),
            "upcoming" => "upcoming".into(),
            _ => "continuing".into(),
        }),
    )
}
impl Show {
    fn facts(&self) -> Result<LookupFacts> {
        let seasons = self
            .seasons
            .iter()
            .flatten()
            .map(|season| season.season_number)
            .collect::<BTreeSet<_>>();
        let orders = self.season_types.as_deref().unwrap_or_default();
        if orders.len() > 64
            || orders.iter().any(|entry| {
                !valid_order(&entry.order)
                    || text(&entry.name, 256, false).is_err()
                    || entry.season_numbers.len() > 1000
                    || entry.episode_count > i32::MAX as u32
            })
        {
            return Err(MetadataError::InvalidResponse);
        }
        Ok(LookupFacts {
            season_types: orders.to_vec(),
            runtime: self.runtime,
            overview: self
                .overview
                .clone()
                .filter(|value| text(value, 65536, true).is_ok()),
            status: series_status(self.status.clone())?,
            genres: canonical_set(self.genres.clone())?.unwrap_or_default(),
            original_language: tv_original_language(self.original_language.clone())?,
            network: canonical_scalar(self.network.clone())?,
            first_aired: date(self.first_aired.clone())?,
            seasons: seasons.into_iter().take(1000).collect(),
            ..Default::default()
        })
    }
    fn summary(self) -> Result<LookupResult> {
        if self
            .runtime
            .is_some_and(|value| !(0..=MAX_SERIES_RUNTIME_MINUTES).contains(&value))
        {
            return Err(MetadataError::InvalidResponse);
        }
        let facts = Box::new(self.facts()?);
        identity(self.tvdb_id)?;
        text(&self.title, 1024, false)?;
        let studio = canonical_scalar(self.network.clone())?;
        let status = series_status(self.status.clone())?;
        canonical_country(self.original_country.clone())?;
        canonical_set(self.genres.clone())?;
        tv_original_language(self.original_language.clone())?;
        let first = date(self.first_aired)?;
        let year = first
            .as_deref()
            .map(|value| {
                value[..4]
                    .parse::<i64>()
                    .map_err(|_| MetadataError::InvalidResponse)
            })
            .transpose()?;
        Ok(LookupResult {
            overview: excerpt(self.overview),
            studio,
            status,
            images: title_images(self.images),
            facts,
            ..LookupResult::new(
                crate::api::MediaDomain::Tv,
                self.tvdb_id,
                self.title,
                year,
                imdb(self.imdb_id)?,
            )
        })
    }
    #[cfg(test)]
    fn details(self) -> Result<SeriesDetails> {
        self.details_for_order("official", false)
    }
    fn details_for_order(
        mut self,
        order: &str,
        order_from_provider: bool,
    ) -> Result<SeriesDetails> {
        let seasons = self.seasons.take().ok_or(MetadataError::InvalidResponse)?;
        let episodes = self.episodes.take().ok_or(MetadataError::InvalidResponse)?;
        let season_covers = |kind: &str| {
            seasons
                .iter()
                .filter_map(|s| {
                    let images = s.images.as_ref()?.as_array()?;
                    let poster = images.iter().take(MAX_TITLE_IMAGES).find_map(|image| {
                        if !image.get("coverType")?.as_str()?.eq_ignore_ascii_case(kind) {
                            return None;
                        }
                        crate::artwork::raster_source(image.get("url")?.as_str()?)
                    });
                    Some((s.season_number, poster))
                })
                .collect()
        };
        let season_posters = season_covers("poster");
        let season_banners = season_covers("banner");
        let episode_credits = episodes
            .iter()
            .filter_map(|episode| {
                if episode.directors.is_none() && episode.writers.is_none() {
                    return None;
                }
                let names = |list: &Option<Vec<String>>| {
                    list.as_deref()
                        .unwrap_or_default()
                        .iter()
                        .take(32)
                        .filter_map(|name| {
                            description::blank_is_none(Some(name.clone()), 256, false)
                                .ok()
                                .flatten()
                        })
                        .collect::<Vec<_>>()
                };
                let mut patch = serde_json::Map::new();
                for (key, list) in [
                    ("director", &episode.directors),
                    ("credits", &episode.writers),
                ] {
                    if list.is_some() {
                        patch.insert(key.into(), serde_json::json!(names(list)));
                    }
                }
                let credits = serde_json::Value::Object(patch).to_string();
                (credits.len() <= 65536).then_some((episode.tvdb_id, credits))
            })
            .collect();
        let season_titles = seasons
            .iter()
            .filter_map(|s| {
                let title = canonical_scalar(s.title.clone()).ok().flatten()?;
                (title.len() <= 1024).then_some((s.season_number, Some(title)))
            })
            .collect();
        let episode_stills = episodes
            .iter()
            .filter_map(|e| {
                Some((
                    e.tvdb_id,
                    crate::artwork::raster_source(e.image.as_deref()?),
                ))
            })
            .collect();
        let season_ids: Vec<_> = seasons.into_iter().map(|s| s.season_number).collect();
        // SkyHook v2 already returns episodes in the requested `seasonType`; legacy DVD mapping
        // is parsed only when a non-v2 fixture carries `dvdSeason`/`dvdEpisodeNumber`.
        let dvd_mapping = (!order_from_provider)
            .then(|| parse_dvd_mapping(&season_ids, &episodes))
            .flatten();
        let details = episodes
            .into_iter()
            .map(|episode| {
                Ok(EpisodeDetails {
                    tvdb_id: episode.tvdb_id,
                    season: episode.season_number,
                    number: episode.episode_number,
                    title: episode.title,
                    air_date: date(episode.air_date)?,
                    air_date_utc: timestamp(episode.air_date_utc)?,
                    absolute_episode_number: episode.absolute_episode_number,
                    runtime: episode.runtime,
                    overview: episode.overview,
                    finale_type: episode.finale_type,
                    aired_after_season_number: episode.aired_after_season_number,
                    aired_before_season_number: episode.aired_before_season_number,
                    aired_before_episode_number: episode.aired_before_episode_number,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let original_language = tv_original_language(self.original_language.take())?;
        let network = canonical_scalar(self.network.take())?;
        let original_country = canonical_country(self.original_country.take())?;
        let status = series_status(self.status.take())?;
        let genres = canonical_set(self.genres.take())?;
        let runtime = self.runtime;
        let images = title_images(self.images.take());
        let first_aired = self.first_aired.clone();
        let last_aired = parse_date_or_timestamp(self.last_aired.take())
            .ok()
            .flatten();
        let air_time = parse_air_time(self.air_time.take(), self.time_of_day.take())
            .ok()
            .flatten();
        let original_title = description::blank_is_none(self.original_title.take(), 1024, false)
            .ok()
            .flatten();
        let overview = self.overview.take();
        let certification = self.content_rating.take();
        let actors = self
            .actors
            .take()
            .filter(|cast| cast.len() <= 500)
            .and_then(|cast| {
                cast.into_iter()
                    .map(|actor| {
                        let name = canonical_scalar(Some(actor.name)).ok()??;
                        let character = canonical_scalar(actor.character).ok()?.unwrap_or_default();
                        Some((name, character))
                    })
                    .collect()
            });
        let rating = self
            .rating
            .as_ref()
            .and_then(|r| r.get("value"))
            .and_then(serde_json::Value::as_f64)
            .filter(|v| (0.0..=10.0).contains(v));
        let ratings_votes = self
            .rating
            .as_ref()
            .and_then(|r| r.get("count").or_else(|| r.get("votes")))
            .and_then(serde_json::Value::as_i64)
            .filter(|v| (0..=9_007_199_254_740_991).contains(v));
        let tmdb_id = self.tmdb_id.filter(|id| *id > 0);
        let tv_rage_id = self
            .tv_rage_id
            .filter(|id| (1..=i64::from(i32::MAX)).contains(id));
        let tvmaze_id = self
            .tv_maze_id
            .filter(|id| (1..=i64::from(i32::MAX)).contains(id));
        let mal_ids = canonical_id_list(self.mal_ids.take()).ok().flatten();
        let anilist_ids = canonical_id_list(self.ani_list_ids.take()).ok().flatten();
        let season_types = self.season_types.clone();
        let translations = parse_series_translations(self.translations.take());
        let summary = self.summary()?;
        SeriesDetails {
            actors,
            overview,
            first_aired,
            last_aired,
            air_time,
            original_title,
            certification,
            rating,
            ratings_votes,
            tmdb_id,
            tv_rage_id,
            tvmaze_id,
            mal_ids,
            anilist_ids,
            season_type: Some(order.to_owned()),
            season_types,
            translations,
            runtime,
            network,
            original_country,
            status,
            genres,
            original_language,
            tvdb_id: summary.external_id,
            title: summary.title,
            year: summary.year,
            imdb_id: summary.imdb_id,
            seasons: season_ids,
            season_titles,
            season_posters,
            season_banners,
            episode_credits,
            episode_stills,
            episodes: details,
            dvd_mapping,
            order_from_provider,
            images,
        }
        .validated()
    }
}
#[derive(Deserialize)]
struct RegionalCertification {
    country: String,
    certification: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Movie {
    #[serde(flatten)]
    extras: description::MovieExtras,
    #[serde(default)]
    collection: collections::WireAssociation,
    certifications: Option<Vec<RegionalCertification>>,
    certification: Option<String>,
    studio: Option<String>,
    genres: Option<Vec<String>>,
    keywords: Option<Vec<String>>,
    tmdb_id: i64,
    title: String,
    year: Option<i64>,
    imdb_id: Option<String>,
    runtime: Option<i64>,
    in_cinema: Option<String>,
    digital_release: Option<String>,
    physical_release: Option<String>,
    premier: Option<String>,
    original_language: Option<String>,
    alternative_titles: Option<Vec<AlternativeTitle>>,
    credits: Option<WireCredits>,
    // Untyped on purpose: an unexpected artwork shape must never fail the whole document.
    images: Option<serde_json::Value>,
    // Descriptive groups: a value that does not decode is absent, never fatal (`lenient`).
    #[serde(default, alias = "website", deserialize_with = "lenient")]
    homepage: Option<String>,
    #[serde(default, alias = "youTubeTrailerId", deserialize_with = "lenient")]
    youtube_trailer_id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    popularity: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    original_title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    overview: Option<String>,
    #[serde(default, deserialize_with = "lenient_rating_map")]
    movie_ratings: Option<BTreeMap<String, Option<collections::CollectionRating>>>,
    #[serde(default, deserialize_with = "lenient")]
    ratings: Option<Vec<collections::CollectionRating>>,
    #[serde(default, deserialize_with = "lenient")]
    translations: Option<Vec<description::WireTranslation>>,
    recommendations: Option<Vec<discovery::WireRecommendation>>,
}
/// Decodes one descriptive group on its own. Anything that is not a valid `T` (a wrong type, a
/// malformed element, `null`) is absent, so `movie_description` can drop it instead of the
/// typed decode rejecting the whole document; an explicit empty list stays `Some(vec![])`.
pub(super) fn lenient<'de, D, T>(d: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}
/// `lenient` for the keyed ratings map, keeping `rating_map`'s unique and bounded sources.
fn lenient_rating_map<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<BTreeMap<String, Option<collections::CollectionRating>>>, D::Error>
{
    let value = serde_json::Value::deserialize(d)?;
    Ok(collections::rating_map(value).ok().flatten())
}
// A supplied set must contain both groups so partial payloads cannot silently erase credits.
#[derive(Deserialize)]
struct WireCredits {
    cast: Vec<WireCredit>,
    crew: Vec<WireCredit>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCredit {
    name: String,
    tmdb_id: i64,
    credit_id: String,
    department: Option<String>,
    job: Option<String>,
    character: Option<String>,
    order: Option<i64>,
    images: Option<Vec<WireCreditImage>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCreditImage {
    cover_type: String,
    url: String,
}
/// `[{coverType,url}]` entries with a recognized cover type; URLs are admitted by the artwork
/// registry when recorded. A list (even empty) replaces recorded sources; anything that is not
/// a list (absent, null, another shape) is treated as absent. Only the first
/// `MAX_TITLE_IMAGES` entries are considered, and malformed entries are skipped.
fn title_images(
    images: Option<serde_json::Value>,
) -> Option<Vec<(crate::artwork::CoverType, String)>> {
    let serde_json::Value::Array(images) = images? else {
        return None;
    };
    Some(crate::artwork::CoverType::sources(
        images.iter().take(MAX_TITLE_IMAGES).filter_map(|image| {
            Some((
                image.get("coverType")?.as_str()?,
                image.get("url")?.as_str()?,
            ))
        }),
    ))
}
const MAX_TITLE_IMAGES: usize = 64;
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlternativeTitle {
    title: String,
    #[serde(default, alias = "type", deserialize_with = "lenient")]
    source_type: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    source_id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    year: Option<i64>,
}
// SkyHook originalLanguage is an ISO code, not a display name or a movie language ID.
// IDs are the TV catalog; absence/unrecognized codes never imply English.
fn tv_original_language(value: Option<String>) -> Result<Option<i64>> {
    let Some(value) = value else { return Ok(None) };
    if value.trim().is_empty() {
        return Ok(None);
    }
    if value.len() > 32 || !value.bytes().all(|c| c.is_ascii_alphabetic() || c == b'-') {
        return Err(MetadataError::InvalidResponse);
    }
    let region = value.split_once('-').map(|(_, region)| region);
    if region.is_some_and(|r| r.len() != 2 || !r.bytes().all(|c| c.is_ascii_alphabetic())) {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(crate::languages::iso_language_id(crate::api::MediaDomain::Tv, &value).map(i64::from))
}

fn original_language(value: Option<String>) -> Result<Option<i64>> {
    let Some(value) = value else { return Ok(None) };
    if !(2..=3).contains(&value.len()) || !value.bytes().all(|c| c.is_ascii_alphabetic()) {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(crate::languages::iso_language_id(crate::api::MediaDomain::Movies, &value).map(i64::from))
}
impl Movie {
    fn details(self) -> Result<MovieDetails> {
        self.details_for("us")
    }
    fn details_for(mut self, country: &str) -> Result<MovieDetails> {
        // Older sources published one US certification. Never relabel that value
        // as a selected foreign region when the array is absent.
        let regional_certifications_json = match self.certifications.as_deref() {
            Some(values) if values.len() <= 256 => {
                let mut ratings = BTreeMap::new();
                for item in values {
                    if item.country.len() == 2
                        && item.country.bytes().all(|b| b.is_ascii_alphabetic())
                        && let Ok(Some(value)) = canonical_scalar(item.certification.clone())
                    {
                        ratings
                            .entry(item.country.to_ascii_lowercase())
                            .or_insert(value);
                    }
                }
                description::writer_facts(ratings)
            }
            None => canonical_scalar(self.certification.clone())
                .ok()
                .flatten()
                .and_then(|v| description::writer_facts(BTreeMap::from([("us".into(), v)]))),
            _ => None,
        };
        let selected = match self.certifications {
            Some(values) if values.len() > 256 => return Err(MetadataError::InvalidResponse),
            Some(values) => values
                .into_iter()
                .find(|v| v.country.eq_ignore_ascii_case(country))
                .and_then(|v| v.certification),
            None if country == "us" => self.certification,
            None => None,
        };
        let collection = self.collection.normalize()?;
        let original_code = self.original_language.clone();
        let mut description = movie_description(
            original_code.as_deref(),
            self.original_title.take(),
            self.overview.take(),
            self.movie_ratings.take(),
            self.ratings.take(),
            self.translations.take(),
        )?;
        description.kodi_json = self.extras.json();
        description.regional_certifications_json = regional_certifications_json;
        identity(self.tmdb_id)?;
        text(&self.title, 1024, false)?;
        let year = self.year.filter(|year| *year != 0);
        if year.is_some_and(|year| !(1..=9999).contains(&year)) {
            return Err(MetadataError::InvalidResponse);
        }
        let runtime = self.runtime;
        if runtime.is_some_and(|n| !(0..=10080).contains(&n)) {
            return Err(MetadataError::InvalidResponse);
        }
        let premier = timestamp(self.premier)?;
        let secondary_year = premier
            .as_ref()
            .and_then(|v| v.get(..4))
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|v| Some(*v) != year);
        let alternative_title_records = self
            .alternative_titles
            .map(|titles| {
                if titles.len() > 64 {
                    return Err(MetadataError::InvalidResponse);
                }
                let mut by_title: BTreeMap<String, MovieAlternativeTitle> = BTreeMap::new();
                for item in titles {
                    text(&item.title, 1024, false)?;
                    let source_type = canonical_alt_source_type(item.source_type);
                    let source_id = item
                        .source_id
                        .filter(|id| (0..=9_007_199_254_740_991).contains(id))
                        .unwrap_or(0);
                    let year = item.year.filter(|y| (1..=9999).contains(y));
                    by_title
                        .entry(item.title.clone())
                        .or_insert(MovieAlternativeTitle {
                            title: item.title,
                            source_type,
                            source_id,
                            year,
                        });
                }
                Ok(by_title.into_values().collect::<Vec<_>>())
            })
            .transpose()?;
        let alternative_titles = alternative_title_records
            .as_ref()
            .map(|items| items.iter().map(|i| i.title.clone()).collect::<Vec<_>>());
        let website = canonical_website(self.homepage);
        let youtube_trailer_id = description::blank_is_none(self.youtube_trailer_id, 128, false)
            .ok()
            .flatten()
            .filter(|v| !v.chars().any(char::is_whitespace));
        let popularity = self
            .popularity
            .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1e12);
        let credits = self
            .credits
            .map(|credits| {
                if credits.cast.len().saturating_add(credits.crew.len()) > MAX_CREDITS {
                    return Err(MetadataError::InvalidResponse);
                }
                Ok(credits
                    .cast
                    .into_iter()
                    .map(|credit| (CreditKind::Cast, credit))
                    .chain(
                        credits
                            .crew
                            .into_iter()
                            .map(|credit| (CreditKind::Crew, credit)),
                    )
                    .map(|(kind, credit)| CreditDetails {
                        credit_tmdb_id: credit.credit_id,
                        person_tmdb_id: credit.tmdb_id,
                        person_name: credit.name,
                        department: if kind == CreditKind::Crew {
                            credit.department
                        } else {
                            None
                        },
                        job: if kind == CreditKind::Crew {
                            credit.job
                        } else {
                            None
                        },
                        character: if kind == CreditKind::Cast {
                            credit.character
                        } else {
                            None
                        },
                        order: credit.order.unwrap_or(0),
                        kind,
                        images: credit
                            .images
                            .unwrap_or_default()
                            .into_iter()
                            .map(|image| CreditImage {
                                cover_type: image.cover_type,
                                url: image.url,
                            })
                            .collect(),
                    })
                    .collect::<Vec<_>>())
            })
            .transpose()?;
        let in_cinemas = timestamp(self.in_cinema)?;
        let digital_release = timestamp(self.digital_release)?;
        let physical_release = timestamp(self.physical_release)?;
        let status = derive_movie_status(
            in_cinemas.as_deref(),
            digital_release.as_deref(),
            physical_release.as_deref(),
            chrono::Utc::now(),
        )?;
        Ok(MovieDetails {
            certification: certification(selected)?,
            studio: canonical_scalar(self.studio)?,
            genres: canonical_set(self.genres)?,
            keywords: canonical_set(self.keywords)?,
            tmdb_id: self.tmdb_id,
            title: self.title,
            year,
            imdb_id: imdb(self.imdb_id)?,
            runtime,
            // Wire status is unrelated to the native home-release lifecycle.
            status: Some(status.into()),
            in_cinemas,
            digital_release,
            physical_release,
            secondary_year,
            original_language: original_language(self.original_language)?,
            website,
            youtube_trailer_id,
            popularity,
            alternative_titles,
            alternative_title_records,
            credits: credits.map(validate_credits).transpose()?,
            collection,
            images: title_images(self.images),
            description,
            recommendations: discovery::recommendations(self.tmdb_id, self.recommendations)?,
        })
    }
}
/// Descriptive facts never decide whether a movie can be added or refreshed: a malformed group
/// is dropped (treated as absent, so stored values stay) instead of rejecting the response.
fn movie_description(
    original_language: Option<&str>,
    original_title: Option<String>,
    overview: Option<String>,
    keyed: Option<BTreeMap<String, Option<collections::CollectionRating>>>,
    legacy: Option<Vec<collections::CollectionRating>>,
    translations: Option<Vec<description::WireTranslation>>,
) -> Result<MovieDescription> {
    use description::{MAX_ORIGINAL_TITLE_BYTES, MAX_OVERVIEW_BYTES, blank_is_none};
    let ratings = collections::validate_ratings(keyed.as_ref(), legacy.as_deref())
        .ok()
        .and_then(|()| description::ratings(keyed.as_ref(), legacy.as_deref()));
    let original_title =
        blank_is_none(original_title, MAX_ORIGINAL_TITLE_BYTES, false).unwrap_or_default();
    MovieDescription {
        regional_certifications_json: None,
        kodi_json: None,
        localized_plots_json: description::localized_plots(translations.as_deref()),
        translations: description::with_original(
            description::translations(translations).unwrap_or_default(),
            original_language,
            original_title.as_deref(),
        ),
        original_title,
        overview: blank_is_none(overview, MAX_OVERVIEW_BYTES, true).unwrap_or_default(),
        ratings,
    }
    .validated()
}
fn validate_year(value: Option<i64>) -> Result<()> {
    if value.is_some_and(|year| !(1..=9999).contains(&year)) {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(())
}
impl SeriesDetails {
    pub(super) fn lookup_result(self) -> LookupResult {
        let facts = Box::new(LookupFacts {
            runtime: self.runtime,
            overview: self.overview.clone(),
            status: self.status.clone(),
            genres: self.genres.clone().unwrap_or_default(),
            original_language: self.original_language,
            imdb_id: self.imdb_id.clone(),
            network: self.network.clone(),
            first_aired: self.first_aired.clone(),
            seasons: self.seasons.clone(),
            season_types: self.season_types.clone().unwrap_or_default(),
            ..Default::default()
        });
        LookupResult {
            overview: excerpt(self.overview),
            studio: self.network,
            status: self.status,
            images: self.images,
            facts,
            ..LookupResult::new(
                crate::api::MediaDomain::Tv,
                self.tvdb_id,
                self.title,
                self.year,
                self.imdb_id,
            )
        }
    }

    pub(crate) fn use_dvd(&mut self) -> Result<()> {
        let map = self
            .dvd_mapping
            .as_ref()
            .ok_or(MetadataError::InvalidInput)?;
        for episode in &mut self.episodes {
            let &[_, _, season, number] = map
                .coordinates
                .get(&episode.tvdb_id)
                .ok_or(MetadataError::InvalidResponse)?;
            episode.season = season;
            episode.number = number;
        }
        self.seasons.extend(&map.extra_seasons);
        Ok(())
    }

    pub(crate) fn validated(mut self) -> Result<Self> {
        if self
            .runtime
            .is_some_and(|value| !(0..=MAX_SERIES_RUNTIME_MINUTES).contains(&value))
        {
            return Err(MetadataError::InvalidResponse);
        }
        identity(self.tvdb_id)?;
        text(&self.title, 1024, false)?;
        validate_year(self.year)?;
        self.imdb_id = imdb(self.imdb_id)?;
        self.first_aired = date(self.first_aired)?;
        self.last_aired = parse_date_or_timestamp(self.last_aired)?;
        self.air_time = parse_air_time(self.air_time, None)?;
        self.original_title = description::blank_is_none(self.original_title, 1024, false)?;
        self.certification = canonical_scalar(self.certification)?;
        self.overview =
            description::blank_is_none(self.overview, description::MAX_OVERVIEW_BYTES, true)?;
        if let Some(id) = self.tmdb_id {
            identity(id)?;
        }
        if let Some(id) = self.tv_rage_id {
            identity(id)?;
        }
        if let Some(id) = self.tvmaze_id {
            identity(id)?;
        }
        self.mal_ids = canonical_id_list(self.mal_ids)?;
        self.anilist_ids = canonical_id_list(self.anilist_ids)?;
        if let Some(order) = &self.season_type
            && !valid_order(order)
        {
            return Err(MetadataError::InvalidResponse);
        }
        if let Some(orders) = &self.season_types {
            if orders.len() > 64
                || orders.iter().any(|entry| {
                    !valid_order(&entry.order)
                        || text(&entry.name, 256, false).is_err()
                        || entry.season_numbers.len() > 1000
                        || entry.episode_count > i32::MAX as u32
                })
            {
                return Err(MetadataError::InvalidResponse);
            }
        }
        if let Some(translations) = &mut self.translations {
            if translations.len() > 64 {
                return Err(MetadataError::InvalidResponse);
            }
            let mut langs = BTreeSet::new();
            for item in translations.iter() {
                if normalize_series_lang(&item.language).as_deref() != Some(item.language.as_str())
                    || !langs.insert(item.language.clone())
                {
                    return Err(MetadataError::InvalidResponse);
                }
                text(&item.title, 1024, false)?;
                if let Some(ov) = &item.overview {
                    text(ov, 65_536, true)?;
                }
            }
            translations.sort_by(|a, b| a.language.cmp(&b.language));
        }
        if self.rating.is_some_and(|v| !(0.0..=10.0).contains(&v))
            || self
                .ratings_votes
                .is_some_and(|v| !(0..=9_007_199_254_740_991).contains(&v))
        {
            return Err(MetadataError::InvalidResponse);
        }
        self.network = canonical_scalar(self.network)?;
        self.original_country = canonical_country(self.original_country)?;
        self.genres = canonical_set(self.genres)?;
        if self.status.as_deref().is_some_and(|status| {
            !matches!(status, "deleted" | "continuing" | "ended" | "upcoming")
        }) || self
            .original_language
            .is_some_and(|value| !(0..=crate::languages::MAX_TV_LANGUAGE).contains(&value))
            || self.seasons.len() > 1000
            || self.episodes.len() > MAX_EPISODES
        {
            return Err(MetadataError::InvalidResponse);
        }
        let seasons = self.seasons.iter().copied().collect::<BTreeSet<_>>();
        if seasons.len() != self.seasons.len()
            || seasons
                .iter()
                .any(|season| !(0..=i32::MAX as i64).contains(season))
        {
            return Err(MetadataError::InvalidResponse);
        }
        self.seasons.sort_unstable();
        let mut ids = BTreeSet::new();
        let mut numbers = BTreeSet::new();
        for episode in &self.episodes {
            identity(episode.tvdb_id)?;
            text(&episode.title, 1024, false)?;
            date(episode.air_date.clone())?;
            if let Some(value) = &episode.air_date_utc {
                canonical_datetime(value)?;
            }
            if !seasons.contains(&episode.season)
                || !(0..=i32::MAX as i64).contains(&episode.number)
                || !ids.insert(episode.tvdb_id)
                || !numbers.insert((episode.season, episode.number))
                || episode
                    .absolute_episode_number
                    .is_some_and(|v| !(0..=i32::MAX as i64).contains(&v))
                || episode
                    .runtime
                    .is_some_and(|v| !(0..=i32::MAX as i64).contains(&v))
                || episode
                    .aired_after_season_number
                    .is_some_and(|v| !(0..=65535).contains(&v))
                || episode
                    .aired_before_season_number
                    .is_some_and(|v| !(0..=65535).contains(&v))
                || episode
                    .aired_before_episode_number
                    .is_some_and(|v| !(0..=65535).contains(&v))
            {
                return Err(MetadataError::InvalidResponse);
            }
            if let Some(value) = &episode.overview
                && !value.is_empty()
            {
                text(value, 32768, true)?;
            }
            if let Some(value) = &episode.finale_type
                && !value.is_empty()
            {
                text(value, 128, false)?;
            }
        }
        if self
            .season_posters
            .keys()
            .chain(self.season_banners.keys())
            .any(|key| !seasons.contains(key))
            || self.season_titles.keys().any(|key| !seasons.contains(key))
            || self.episode_stills.keys().any(|key| !ids.contains(key))
        {
            return Err(MetadataError::InvalidResponse);
        }
        for title in self.season_titles.values_mut() {
            *title = description::blank_is_none(title.take(), 1024, false)?;
        }
        for source in self
            .season_posters
            .values_mut()
            .chain(self.season_banners.values_mut())
            .chain(self.episode_stills.values_mut())
        {
            *source = source.as_deref().and_then(crate::artwork::raster_source);
        }
        Ok(self)
    }
}
fn credit_text(value: Option<String>, max: usize) -> Result<Option<String>> {
    let Some(value) = canonical_scalar(value)? else {
        return Ok(None);
    };
    if value.len() > max {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(Some(value))
}
/// Remote provider references only: https, a registrable-looking DNS name, no credentials or fragment.
pub(crate) fn credit_image_url(value: &str) -> Result<String> {
    if value.len() > MAX_IMAGE_URL || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(MetadataError::InvalidResponse);
    }
    let url = url::Url::parse(value).map_err(|_| MetadataError::InvalidResponse)?;
    let host_ok = matches!(url.host(), Some(url::Host::Domain(host))
        if host.contains('.') && !host.eq_ignore_ascii_case("localhost") && !host.ends_with('.'));
    if url.scheme() != "https"
        || !host_ok
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(url.into())
}
pub(crate) fn validate_credits(credits: Vec<CreditDetails>) -> Result<Vec<CreditDetails>> {
    if credits.len() > MAX_CREDITS {
        return Err(MetadataError::InvalidResponse);
    }
    let mut seen = BTreeSet::new();
    credits
        .into_iter()
        .map(|mut credit| {
            if credit.credit_tmdb_id.is_empty()
                || credit.credit_tmdb_id.len() > 64
                || !credit
                    .credit_tmdb_id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                || !seen.insert(credit.credit_tmdb_id.clone())
                || !(1..=i64::from(i32::MAX)).contains(&credit.person_tmdb_id)
                || !(0..=MAX_CREDIT_ORDER).contains(&credit.order)
                || credit.images.len() > MAX_CREDIT_IMAGES
            {
                return Err(MetadataError::InvalidResponse);
            }
            text(&credit.person_name, 512, false)?;
            credit.department = credit_text(credit.department, 256)?;
            credit.job = credit_text(credit.job, 256)?;
            credit.character = credit_text(credit.character, 1024)?;
            for image in &mut credit.images {
                // The movie service capitalizes values (`Headshot`); storage is lowercase.
                image.cover_type.make_ascii_lowercase();
                if !CREDIT_COVER_TYPES.contains(&image.cover_type.as_str()) {
                    return Err(MetadataError::InvalidResponse);
                }
                image.url = credit_image_url(&image.url)?;
            }
            Ok(credit)
        })
        .collect()
}
fn certification(value: Option<String>) -> Result<Option<String>> {
    let value = canonical_scalar(value)?;
    if value.as_ref().is_some_and(|s| s.len() > 256) {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(value)
}

impl MovieDetails {
    pub(crate) fn validated(mut self) -> Result<Self> {
        identity(self.tmdb_id)?;
        text(&self.title, 1024, false)?;
        validate_year(self.year)?;
        validate_year(self.secondary_year)?;
        self.imdb_id = imdb(self.imdb_id)?;
        self.certification = certification(self.certification)?;
        self.studio = canonical_scalar(self.studio)?;
        self.genres = canonical_set(self.genres)?;
        self.keywords = canonical_set(self.keywords)?;
        self.credits = self.credits.map(validate_credits).transpose()?;
        self.description = self.description.validated()?;
        if let Some(ids) = &self.recommendations {
            discovery::validate_recommendations(self.tmdb_id, ids)?;
        }
        if self.runtime.is_some_and(|v| !(0..=10080).contains(&v))
            || self
                .original_language
                .is_some_and(|v| !(0..=crate::languages::MAX_MOVIE_LANGUAGE).contains(&v))
            || self.status.as_deref().is_some_and(|v| {
                !matches!(
                    v,
                    "deleted" | "tba" | "announced" | "in_cinemas" | "released"
                )
            })
        {
            return Err(MetadataError::InvalidResponse);
        }
        for value in [
            &self.in_cinemas,
            &self.digital_release,
            &self.physical_release,
        ]
        .into_iter()
        .flatten()
        {
            canonical_datetime(value)?;
        }
        self.website = match self.website.take() {
            None => None,
            Some(raw) => {
                let Some(clean) = canonical_website(Some(raw)) else {
                    return Err(MetadataError::InvalidResponse);
                };
                Some(clean)
            }
        };
        self.youtube_trailer_id = description::blank_is_none(self.youtube_trailer_id, 128, false)?;
        if self
            .popularity
            .is_some_and(|v| !v.is_finite() || !(0.0..=1e12).contains(&v))
        {
            return Err(MetadataError::InvalidResponse);
        }
        if let Some(titles) = &self.alternative_titles {
            if titles.len() > 64 {
                return Err(MetadataError::InvalidResponse);
            }
            for title in titles {
                text(title, 1024, false)?;
            }
        }
        if let Some(records) = &mut self.alternative_title_records {
            if records.len() > 64 {
                return Err(MetadataError::InvalidResponse);
            }
            for item in records.iter_mut() {
                text(&item.title, 1024, false)?;
                item.source_type = canonical_alt_source_type(Some(item.source_type.clone()));
                if !(0..=9_007_199_254_740_991).contains(&item.source_id) {
                    return Err(MetadataError::InvalidResponse);
                }
                validate_year(item.year)?;
            }
        }
        Ok(self)
    }
    fn summary(self) -> LookupResult {
        LookupResult {
            overview: excerpt(self.description.overview.clone()),
            studio: self.studio.clone(),
            status: self.status.clone(),
            images: self.images,
            facts: Box::new(LookupFacts {
                runtime: self.runtime,
                overview: self.description.overview,
                status: self.status,
                genres: self.genres.unwrap_or_default(),
                original_language: self.original_language,
                studio: self.studio,
                original_title: self.description.original_title,
                certification: self.certification,
                in_cinemas: self.in_cinemas,
                digital_release: self.digital_release,
                physical_release: self.physical_release,
                ratings: self.description.ratings.unwrap_or_default(),
                ..Default::default()
            }),
            ..LookupResult::new(
                crate::api::MediaDomain::Movies,
                self.tmdb_id,
                self.title,
                self.year,
                self.imdb_id,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn episode_credit_groups_distinguish_omitted_and_empty_lists() {
        for (source, output) in [("directors", "director"), ("writers", "credits")] {
            let mut wire = serde_json::json!({"tvdbId":7,"title":"Series","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":11,"seasonNumber":1,"episodeNumber":1,"title":"First"}]});
            wire["episodes"][0][source] = serde_json::json!([]);
            let details = serde_json::from_value::<Show>(wire)
                .unwrap()
                .details()
                .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&details.episode_credits[&11]).unwrap(),
                serde_json::json!({(output):[]})
            );
        }
    }

    #[test]
    fn dvd_order_requires_complete_unambiguous_provider_numbers() {
        let mut wire = serde_json::json!({
            "tvdbId": 7, "title": "Series", "seasons": [{"seasonNumber":1}],
            "episodes": [
                {"tvdbId":11,"seasonNumber":1,"episodeNumber":1,"title":"First","dvdSeason":1,"dvdEpisodeNumber":2},
                {"tvdbId":12,"seasonNumber":1,"episodeNumber":2,"title":"Second","dvdSeason":1,"dvdEpisodeNumber":1}
            ]
        });
        let parse = |v| {
            serde_json::from_value::<Show>(v)
                .unwrap()
                .details()
                .unwrap()
        };
        let mut series = parse(wire.clone());
        assert_eq!(series.episodes[0].number, 1);
        series.use_dvd().unwrap();
        assert_eq!(
            series
                .episodes
                .iter()
                .find(|e| e.tvdb_id == 11)
                .unwrap()
                .number,
            2
        );
        for invalid in [
            serde_json::json!(2),
            serde_json::json!(1.5),
            serde_json::Value::Null,
        ] {
            wire["episodes"][1]["dvdEpisodeNumber"] = invalid;
            assert!(parse(wire.clone()).use_dvd().is_err());
        }
    }

    fn found(title: &str, year: i64) -> LookupResult {
        LookupResult::new(
            crate::api::MediaDomain::Movies,
            year,
            title.into(),
            Some(year),
            None,
        )
    }
    #[tokio::test]
    async fn a_trailing_year_ranks_the_title_search() {
        assert_eq!(split_year("(2021)"), None);
        assert_eq!(split_year("1917"), None);
        assert_eq!(split_year("Room 1408"), None);
        assert_eq!(split_year("Harbor (Part 2)"), None);
        assert_eq!(split_year("1917 (2019)").unwrap().title, "1917");
        // The catalogue finds nothing for "Dune 2021", and "Blade Runner 2049" is a title.
        let catalogue = |term: &str| {
            let results = match term {
                "Dune" => vec![
                    found("Dune", 1984),
                    found("Dune", 2021),
                    found("Dune", 2000),
                ],
                "Blade Runner 2049" => vec![found("Blade Runner 2049", 2017)],
                "Blade Runner" => vec![found("Blade Runner", 1982)],
                _ => vec![],
            };
            std::future::ready(Ok(results))
        };
        for (term, years) in [
            ("Dune (2021)", vec![2021, 1984, 2000]),
            ("Dune 2021", vec![2021, 1984, 2000]),
            ("Dune (1999)", vec![1984, 2021, 2000]),
            ("Blade Runner 2049", vec![2017]),
        ] {
            let results = by_year(split_year(term).unwrap(), catalogue).await.unwrap();
            assert_eq!(
                results.iter().filter_map(|r| r.year).collect::<Vec<_>>(),
                years,
                "{term}"
            );
        }
    }
    /// A descriptive group of the wrong type is absent: it never rejects the movie, and the
    /// identity and the other groups survive. An explicit empty group stays present, and the
    /// identity fields stay strict.
    #[test]
    fn wrongly_typed_descriptive_groups_are_absent_not_fatal() {
        let base = serde_json::json!({"tmdbId":8,"title":"Arc","originalTitle":"Arco",
            "overview":"Line","movieRatings":{"tmdb":{"count":4,"value":7.0}},
            "translations":[{"title":"Boginn","language":"is"}]});
        let decode = |key: &str, value: serde_json::Value| {
            let mut v = base.clone();
            v[key] = value;
            serde_json::from_value::<Movie>(v)
        };
        for (key, bad) in [
            (
                "translations",
                serde_json::json!([{"title":42,"language":"is"}]),
            ),
            ("translations", serde_json::json!("Boginn")),
            ("originalTitle", serde_json::json!(7)),
            ("overview", serde_json::json!(["Line"])),
            ("movieRatings", serde_json::json!([1])),
            (
                "movieRatings",
                serde_json::json!({"tmdb":{"count":"4","value":7.0}}),
            ),
            ("ratings", serde_json::json!({"value":1})),
        ] {
            let movie = decode(key, bad)
                .unwrap_or_else(|e| panic!("{key}: {e}"))
                .details()
                .unwrap();
            assert_eq!((movie.tmdb_id, movie.title.as_str()), (8, "Arc"));
            let d = movie.description;
            assert_eq!(d.original_title.is_some(), key != "originalTitle", "{key}");
            assert_eq!(d.overview.is_some(), key != "overview", "{key}");
            assert_eq!(d.ratings.is_some(), key != "movieRatings", "{key}");
            assert_eq!(d.translations.is_some(), key != "translations", "{key}");
        }
        let empty = decode("translations", serde_json::json!([]))
            .unwrap()
            .details();
        assert_eq!(empty.unwrap().description.translations, Some(vec![]));
        assert!(decode("tmdbId", serde_json::json!("8")).is_err());
        assert!(decode("title", serde_json::json!(42)).is_err());
    }
    #[test]
    fn certification_selection_never_substitutes_a_different_region() {
        let film = || {
            serde_json::from_value::<Movie>(serde_json::json!({"tmdbId":9,"title":"Fixture","year":2020,"certification":"old","certifications":[{"country":"US","certification":"PG"},{"country":"GB","certification":"12A"}]})).unwrap()
        };
        assert_eq!(
            film().details().unwrap().certification.as_deref(),
            Some("PG")
        );
        assert_eq!(
            film().details_for("gb").unwrap().certification.as_deref(),
            Some("12A")
        );
        assert!(film().details_for("ie").unwrap().certification.is_none());
        let mut legacy = film();
        legacy.certifications = None;
        assert!(legacy.details_for("gb").unwrap().certification.is_none());
    }

    use super::*;
    #[test]
    fn title_images_never_fail_the_document() {
        use crate::artwork::CoverType;
        let movie = |images: serde_json::Value| {
            serde_json::from_value::<Movie>(
                serde_json::json!({"tmdbId":9,"title":"Fixture","images":images}),
            )
            .unwrap()
            .details()
            .unwrap()
            .images
        };
        assert_eq!(
            movie(serde_json::json!([
                {"coverType":"Poster","url":"https://image.tmdb.org/t/p/original/a.jpg"},
                {"coverType":"screenshot","url":"https://image.tmdb.org/s.jpg"},
                {"coverType":"fanart"},
                {"coverType":"fanart","url":7},
                "not an object",
                {"coverType":"Fanart","url":"https://image.tmdb.org/t/p/original/f.jpg","remoteUrl":"x"}
            ])),
            Some(vec![
                (
                    CoverType::Poster,
                    "https://image.tmdb.org/t/p/original/a.jpg".into()
                ),
                (
                    CoverType::Fanart,
                    "https://image.tmdb.org/t/p/original/f.jpg".into()
                ),
            ])
        );
        // An explicit list (even empty) replaces sources; anything else preserves them.
        assert_eq!(movie(serde_json::json!([])), Some(vec![]));
        for absent in [serde_json::Value::Null, serde_json::json!({"poster":"x"})] {
            assert_eq!(movie(absent), None);
        }
    }
    use axum::{
        Router,
        extract::{Path, Query},
        routing::get,
    };
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn autotag_wire_facts_validate_before_canonicalization() {
        let show = |extra: serde_json::Value| {
            let mut value = json!({"tvdbId":1,"title":"TV","seasons":[],"episodes":[]});
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<Show>(value)
                .and_then(|wire| wire.details().map_err(serde::de::Error::custom))
        };
        let movie = |extra: serde_json::Value| {
            let mut value = json!({"tmdbId":1,"title":"Movie"});
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<Movie>(value)
                .and_then(|wire| wire.details().map_err(serde::de::Error::custom))
        };
        let tv = show(json!({"network":"  RÚV  ","originalCountry":"isl","status":"Novel supplied value","genres":["drama","Drama","Áction","áction"]})).unwrap();
        assert_eq!(tv.network.as_deref(), Some("  RÚV  "));
        assert_eq!(tv.original_country.as_deref(), Some("ISL"));
        assert_eq!(tv.status.as_deref(), Some("continuing"));
        assert_eq!(tv.genres.unwrap(), ["Drama", "Áction"]);
        for (wire, expected) in [
            ("EnDeD", "ended"),
            ("UPCOMING", "upcoming"),
            ("deleted", "continuing"),
        ] {
            assert_eq!(
                show(json!({"status":wire})).unwrap().status.as_deref(),
                Some(expected)
            );
        }
        for extra in [
            json!({}),
            json!({"network":null,"originalCountry":null,"status":null,"genres":null}),
            json!({"network":"　 ","originalCountry":" ","status":" "}),
        ] {
            let value = show(extra).unwrap();
            assert!(
                value.network.is_none()
                    && value.original_country.is_none()
                    && value.status.is_none()
                    && value.genres.is_none()
            );
        }
        assert_eq!(show(json!({"genres":[]})).unwrap().genres, Some(vec![]));
        for runtime in [0, 45, 10081, MAX_SERIES_RUNTIME_MINUTES] {
            assert_eq!(
                show(json!({"runtime":runtime})).unwrap().runtime,
                Some(runtime)
            );
        }
        assert_eq!(show(json!({})).unwrap().runtime, None);
        assert_eq!(show(json!({"runtime":null})).unwrap().runtime, None);
        for runtime in [
            json!(-1),
            json!(MAX_SERIES_RUNTIME_MINUTES + 1),
            json!(0.5),
            json!("45"),
            json!([]),
        ] {
            assert!(show(json!({"runtime":runtime})).is_err());
        }
        let mut direct = show(json!({"runtime":45})).unwrap();
        direct.runtime = Some(MAX_SERIES_RUNTIME_MINUTES + 1);
        assert!(direct.validated().is_err());
        let film = movie(json!({"studio":" Studio ","genres":["b","A","a"],"keywords":["Ý","ý"],"runtime":0,"status":{"ignored":"wire"}})).unwrap();
        assert_eq!(film.studio.as_deref(), Some(" Studio "));
        assert_eq!(film.genres.unwrap(), ["A", "b"]);
        assert_eq!(film.keywords.unwrap(), ["Ý"]);
        assert_eq!(film.runtime, Some(0));
        assert_eq!(film.status.as_deref(), Some("announced"));
        assert_eq!(
            movie(json!({"runtime":10080})).unwrap().runtime,
            Some(10080)
        );
        assert_eq!(movie(json!({"runtime":null})).unwrap().runtime, None);
        assert_eq!(
            movie(json!({"originalLanguage":"zz"}))
                .unwrap()
                .original_language,
            None
        );
        assert_eq!(
            show(json!({"originalLanguage":"zz"}))
                .unwrap()
                .original_language,
            None
        );
        for bad in [json!(-1), json!(10081), json!(0.5), json!("0")] {
            assert!(movie(json!({"runtime":bad})).is_err());
        }
        for field in ["network", "originalCountry", "status", "originalLanguage"] {
            assert!(show(json!({field: 0})).is_err(), "{field}");
        }
        for field in ["studio", "originalLanguage"] {
            assert!(movie(json!({field: 0})).is_err(), "{field}");
        }
        for bad in [json!("us"), json!("USA "), json!("ÍSL"), json!("USAA")] {
            assert!(show(json!({"originalCountry":bad})).is_err());
        }
        for bad in [
            json!("\u{0}"),
            json!("\n"),
            json!("\u{85}"),
            json!("é".repeat(513)),
        ] {
            assert!(show(json!({"network":bad})).is_err());
            assert!(movie(json!({"studio":bad})).is_err());
        }
        for bad in [
            json!("drama"),
            json!([null]),
            json!([1]),
            json!([""]),
            json!(["　"]),
            json!(["ok", "bad\u{0}"]),
            json!(["bad\n"]),
            json!(["é".repeat(129)]),
            json!(vec!["x"; 129]),
            json!(vec!["\\".repeat(256); 128]),
        ] {
            assert!(show(json!({"genres":bad})).is_err(), "{bad}");
            assert!(movie(json!({"genres":bad})).is_err());
            assert!(movie(json!({"keywords":bad})).is_err());
        }
        assert!(
            show(json!({"network":"é".repeat(512),"genres":vec!["é".repeat(128);128]})).is_ok()
        );
        assert_eq!(
            canonical_set(Some(vec!["b".into(), "A".into(), "a".into()])).unwrap(),
            canonical_set(Some(vec!["a".into(), "A".into(), "b".into()])).unwrap()
        );
        // Lookup summaries discard facts only after supplied facts have validated.
        assert!(
            serde_json::from_value::<Show>(json!({"tvdbId":1,"title":"TV","genres":[null]}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<Show>(json!({"tvdbId":1,"title":"TV","genres":[""]}))
                .unwrap()
                .summary()
                .is_err()
        );
    }

    #[test]
    fn movie_lifecycle_has_exact_fixed_clock_boundaries() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-07-01T00:00:00Z")
            .unwrap()
            .to_utc();
        let instant = |offset| {
            crate::history::canonical_timestamp(&(now + chrono::Duration::seconds(offset))).unwrap()
        };
        for (offset, expected) in [
            (-1, "in_cinemas"),
            (0, "announced"),
            (1, "announced"),
            (-90 * 86400, "in_cinemas"),
            (-90 * 86400 - 1, "released"),
        ] {
            assert_eq!(
                derive_movie_status(Some(&instant(offset)), None, None, now).unwrap(),
                expected
            );
        }
        for (offset, expected) in [(-1, "released"), (0, "released"), (1, "announced")] {
            assert_eq!(
                derive_movie_status(None, Some(&instant(offset)), None, now).unwrap(),
                expected
            );
            assert_eq!(
                derive_movie_status(None, None, Some(&instant(offset)), now).unwrap(),
                expected
            );
        }
        assert_eq!(
            derive_movie_status(Some(&instant(-100 * 86400)), Some(&instant(1)), None, now)
                .unwrap(),
            "in_cinemas"
        );
        assert_eq!(
            derive_movie_status(None, Some(&instant(1)), Some(&instant(0)), now).unwrap(),
            "released"
        );
        assert_eq!(
            derive_movie_status(None, None, None, now).unwrap(),
            "announced"
        );
        assert!(derive_movie_status(Some("invalid"), Some(&instant(-1)), None, now).is_err());
    }

    #[tokio::test]
    async fn catalog_transport_validation_and_bounds() {
        async fn show(Path(id): Path<i64>) -> Response {
            match id {
                404 => StatusCode::NOT_FOUND.into_response(),
                302 => (StatusCode::FOUND, [("location", "http://private.invalid/")]).into_response(),
                429 => (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")], "PRIVATE_BODY").into_response(),
                500 => (StatusCode::INTERNAL_SERVER_ERROR, "PRIVATE_BODY").into_response(),
                1000 => "x".repeat(MAX_SERIES_BYTES + 1).into_response(),
                _ => Json(json!({"tvdbId": id, "title":"Catalog TV", "firstAired":"2024-02-29","overview":"Story","contentRating":"TV-14","actors":[{"name":"Alex","character":"Sam"}],"rating":{"value":8.4,"count":12},"tmdbId":41, "seasons":[{"seasonNumber":0}],"episodes":[{"tvdbId":20,"seasonNumber":0,"episodeNumber":1,"title":"Special","airDateUtc":"2024-02-29T21:00:00.123400+01:00"}]})).into_response(),
            }
        }
        let router = Router::new()
            .route("/v2/tvdb/shows/eng/{id}/official", get(show))
            .route(
                "/v2/tvdb/search/",
                get(|Query(query): Query<HashMap<String, String>>| async move {
                    if query["language"] == "isl" {
                        return StatusCode::BAD_REQUEST.into_response();
                    }
                    assert_eq!(query["language"], "eng");
                    if query.get("term").unwrap() == "absent" {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    let term = query.get("term").unwrap().as_str();
                    assert!(
                        matches!(term, "a & b + c: test" | "tmdb:1" | "imdb:tt1234567"),
                        "unexpected tv search term: {term}"
                    );
                    Json(json!([{"tvdbId":1,"title":"Catalog TV","imdbId":"tt1234567"}]))
                        .into_response()
                }),
            )
            .route(
                "/search",
                get(|Query(query): Query<HashMap<String, String>>| async move {
                    if query.get("q").unwrap() == "absent" {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    assert_eq!(query.get("q").unwrap(), "A & B + C: Test");
                    Json(json!([{"tmdbId":1,"title":"Catalog Movie","year":0}])).into_response()
                }),
            )
            .route(
                "/movie/{id}",
                get(|Path(id): Path<i64>| async move {
                    Json(json!({"tmdbId":id,"title":"Movie","imdbId":"tt1234567"}))
                }),
            )
            .route(
                "/movie/imdb/{id}",
                get(|Path(id): Path<String>| async move {
                    Json(match id.as_str() {
                        "tt0000001" => json!([]),
                        "tt0000002" => json!([{"tmdbId":2,"title":"Other","imdbId":"tt9999999"}]),
                        "tt0000003" => json!([
                            {"tmdbId":3,"title":"Twin","imdbId":id},
                            {"tmdbId":4,"title":"Other","imdbId":"tt9999999"},
                            {"tmdbId":5,"title":"Twin","imdbId":id},
                        ]),
                        "tt0000004" => json!([
                            {"tmdbId":6,"title":"Repeat","imdbId":id},
                            {"tmdbId":6,"title":"Repeat","imdbId":id},
                        ]),
                        _ => json!([{"tmdbId":1,"title":"Movie","imdbId":id}]),
                    })
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = MetadataClient::with_origins(&format!("{origin}v2/tvdb/"), &origin).unwrap();
        // A localized search rejected by the provider retries with the English query parameter.
        assert_eq!(
            client
                .lookup_tv_in("A & B + C: Test", "is", "official")
                .await
                .unwrap()[0]
                .external_id,
            1
        );
        assert_eq!(
            client.lookup_tv("A & B + C: Test").await.unwrap()[0].year,
            None
        );
        assert_eq!(
            client.lookup_movie("A & B + C: Test").await.unwrap()[0].year,
            None
        );
        assert!(client.lookup_tv("absent").await.unwrap().is_empty());
        assert!(client.lookup_movie("absent").await.unwrap().is_empty());
        assert_eq!(
            client.lookup_tv("tvdb:1").await.unwrap()[0].media_type,
            crate::api::MediaDomain::Tv
        );
        assert_eq!(
            client.lookup_movie("tmdb:1").await.unwrap()[0].media_type,
            crate::api::MediaDomain::Movies
        );
        let series = client.series(1).await.unwrap();
        assert_eq!(series.year, Some(2024));
        assert_eq!(series.first_aired.as_deref(), Some("2024-02-29"));
        assert_eq!(series.overview.as_deref(), Some("Story"));
        assert_eq!(series.certification.as_deref(), Some("TV-14"));
        assert_eq!(series.actors, Some(vec![("Alex".into(), "Sam".into())]));
        assert_eq!(series.rating, Some(8.4));
        assert_eq!(series.tmdb_id, Some(41));
        assert_eq!(
            series.episodes[0].air_date_utc.as_deref(),
            Some("2024-02-29 20:00:00.1234")
        );
        assert_eq!(
            client.lookup_tv("tvdbid: 1 ").await.unwrap()[0].external_id,
            1
        );
        assert_eq!(
            client.lookup_movie("tmdb:1").await.unwrap()[0].external_id,
            1
        );
        assert_eq!(
            client.lookup_movie("imdb:tt1234567").await.unwrap()[0].external_id,
            1
        );
        // The route lists every match: none, one or several, each checked against the ID (#286).
        for (term, expected) in [
            ("imdb:tt0000001", vec![]),
            ("imdb:tt0000002", vec![]),
            ("imdb:tt0000003", vec![3, 5]),
        ] {
            let found = client.lookup_movie(term).await.unwrap();
            let ids: Vec<i64> = found.iter().map(|movie| movie.external_id).collect();
            assert_eq!(ids, expected, "{term}");
        }
        assert!(matches!(
            client.lookup_movie("imdb:tt0000004").await,
            Err(MetadataError::InvalidResponse)
        ));
        // Reasoning (#895): TV interactive lookup now accepts external-ID prefixes
        // (`tmdb:`, `imdb:`, `mal:`, `anilist:`, `tvmaze:`), while invalid IDs remain rejected.
        assert_eq!(client.lookup_tv("tmdb:1").await.unwrap()[0].external_id, 1);
        assert_eq!(
            client.lookup_tv("imdb:tt1234567").await.unwrap()[0].external_id,
            1
        );
        for term in [
            "tvdb:0",
            "tvdb:../1",
            "tvdb:-1",
            "tmdb:0",
            "imdb:notanid",
            "",
        ] {
            assert!(matches!(
                client.lookup_tv(term).await,
                Err(MetadataError::InvalidInput)
            ));
        }
        assert!(client.lookup_tv("tvdb:404").await.unwrap().is_empty());
        assert!(matches!(
            client.series(404).await,
            Err(MetadataError::NotFound)
        ));
        assert!(matches!(
            client.series(302).await,
            Err(MetadataError::Unavailable)
        ));
        assert!(matches!(
            client.series(500).await,
            Err(MetadataError::Unavailable)
        ));
        assert!(matches!(
            client.series(1000).await,
            // A transport refusal is distinct from malformed catalog JSON.
            Err(MetadataError::ResponseTooLarge)
        ));
        assert!(matches!(
            client.series(429).await,
            Err(MetadataError::RateLimited(Some(60)))
        ));
        assert!(matches!(
            client.series(1).await,
            Err(MetadataError::RateLimited(_))
        ));
        assert!(
            client.movie(1).await.is_ok(),
            "Movie lane is independent of TV cooldown"
        );
        let response = MetadataError::Unavailable.into_response();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("PRIVATE"));
        for origin in [
            "http://127.0.0.1:0/",
            "http://127.0.0.1:1/path",
            "http://127.0.0.1:1/?q=x",
            "http://user@127.0.0.1:1/",
            "http://localhost:123/",
            "https://private.invalid/",
        ] {
            assert!(MetadataClient::with_origins(origin, MOVIE_ORIGIN).is_err());
        }
        assert!(timestamp(Some("2024-01-01T00:00:00.1234567891Z".into())).is_err());
        assert!(date(Some("2023-02-29".into())).is_err());
        assert!(date(Some("0000-01-01".into())).is_err());
        assert!(
            validate_results(
                (0..101)
                    .map(|id| LookupResult::new(
                        crate::api::MediaDomain::Tv,
                        id,
                        "x".into(),
                        None,
                        None
                    ))
                    .collect()
            )
            .is_err()
        );
        server.abort();
        let _ = server.await;
    }

    /// The live movie service serves PascalCase keys; the parsers must accept them.
    #[tokio::test]
    async fn movie_service_documents_parse_in_the_served_pascal_case() {
        let fixture = |name: &str| -> serde_json::Value {
            let path = format!(
                "{}/tests/fixtures/metadata-live/{name}",
                env!("CARGO_MANIFEST_DIR")
            );
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let movie = fixture("radarr-movie-603.json");
        let collection = fixture("radarr-collection-2344.json");
        let search = fixture("radarr-search-matrix.json");
        let by_imdb = movie.clone();
        let router = axum::Router::new()
            .route("/movie/603", get(move || async move { Json(movie) }))
            .route(
                "/movie/collection/2344",
                get(move || async move { Json(collection) }),
            )
            .route("/search", get(move || async move { Json(search) }))
            .route(
                "/movie/imdb/tt0133093",
                get(move || async move { Json(vec![by_imdb]) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = MetadataClient::with_origins(&origin, &origin).unwrap();

        let details = client.movie_for_country(603, "US").await.unwrap();
        assert_eq!(
            (details.tmdb_id, details.title.as_str(), details.year),
            (603, "The Matrix", Some(1999))
        );
        assert_eq!(details.imdb_id.as_deref(), Some("tt0133093"));
        assert_eq!(details.certification.as_deref(), Some("R"));
        assert!(details.credits.as_ref().is_some_and(|c| !c.is_empty()));
        assert!(details.images.as_ref().is_some_and(|i| {
            i.iter()
                .any(|(_, url)| url.starts_with("https://image.tmdb.org/"))
        }));

        let graph = client.collection(2344).await.unwrap();
        assert_eq!(graph.title, "The Matrix Collection");
        let members: Vec<i64> = graph.movies.iter().map(|m| m.movie.tmdb_id).collect();
        assert_eq!(members, [603, 604]);

        let found = client.lookup_movie("the matrix").await.unwrap();
        assert!(found.iter().any(|r| r.external_id == 603));
        let found = client.lookup_movie("imdb:tt0133093").await.unwrap();
        assert_eq!(found[0].external_id, 603);
        server.abort();
        let _ = server.await;
    }

    /// A repeated key, or a PascalCase key that lowers onto a camelCase one, must fail the
    /// movie-service document instead of letting the last value win (bodies are served raw
    /// because a `serde_json::Value` would already have collapsed the duplicates).
    #[tokio::test]
    async fn movie_service_documents_reject_repeated_and_colliding_keys() {
        fn raw(body: &'static str) -> axum::routing::MethodRouter {
            get(move || async move {
                (
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    body,
                )
            })
        }
        let router = axum::Router::new()
            .route("/movie/1", raw(r#"{"TmdbId":1,"Title":"Control"}"#))
            .route("/movie/8", raw(r#"{"tmdbId":8,"tmdbId":9,"title":"M"}"#))
            .route("/movie/9", raw(r#"{"tmdbId":9,"title":"M","title":"N"}"#))
            .route("/movie/10", raw(r#"{"TmdbId":10,"tmdbId":10,"title":"M"}"#))
            .route(
                "/movie/11",
                raw(r#"{"tmdbId":11,"title":"M","credits":{"cast":[],"Cast":[],"crew":[]}}"#),
            )
            .route(
                "/movie/collection/7",
                raw(r#"{"TmdbId":7,"Name":"C","Parts":[{"TmdbId":8,"tmdbId":8,"Title":"M"}]}"#),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = MetadataClient::with_origins(&origin, &origin).unwrap();

        let control = client.movie_for_country(1, "us").await.unwrap();
        assert_eq!((control.tmdb_id, control.title.as_str()), (1, "Control"));
        for id in [8, 9, 10, 11] {
            assert!(
                matches!(
                    client.movie_for_country(id, "us").await,
                    Err(MetadataError::InvalidResponse)
                ),
                "movie {id} must be rejected"
            );
        }
        assert!(matches!(
            client.collection(7).await,
            Err(MetadataError::InvalidResponse)
        ));
        server.abort();
        let _ = server.await;
    }
}

//! Read-only descriptive facts for a library movie (ui.037 movie detail, #122): original and
//! translated titles, overview, certification, studio, genres, ratings and artwork routes.
//! Facts are written only by the movie metadata add/refresh transaction; reading never fetches
//! metadata, never queues commands and has no TV counterpart.
use crate::{
    api::ApiErrorEnvelope,
    db::Database,
    metadata::{
        MovieRating,
        description::{parse_ratings, parse_translations, translated_title},
    },
};
use axum::{
    Json, Router,
    extract::{Path, RawQuery, State, rejection::PathRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use std::sync::Arc;

const MAX_ID: i64 = 9_007_199_254_740_991;

#[derive(Debug)]
struct Error(StatusCode, &'static str, &'static str);
type Result<T> = std::result::Result<T, Error>;
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(ApiErrorEnvelope::new(self.1, self.2))).into_response()
    }
}
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        storage()
    }
}
fn storage() -> Error {
    Error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "database_error",
        "Movie facts could not be read",
    )
}
fn bad(message: &'static str) -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_request", message)
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "MovieFacts")]
pub struct MovieFacts {
    pub movie_id: i64,
    pub metadata_id: i64,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub original_title: Option<String>,
    pub original_language: Option<&'static str>,
    pub collections: Vec<(i64, String)>,
    pub tags: Vec<String>,
    /// Title in the movie information language, when the provider translated it.
    pub translated_title: Option<String>,
    /// Movie information language used for the title and overview.
    pub language: String,
    pub overview: Option<String>,
    /// For the configured certification country.
    pub certification: Option<String>,
    pub studio: Option<String>,
    pub runtime: Option<i64>,
    pub status: Option<String>,
    pub in_cinemas: Option<String>,
    pub digital_release: Option<String>,
    pub physical_release: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub youtube_trailer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub popularity: Option<f64>,
    pub genres: Vec<String>,
    /// Sorted by source; empty when the provider supplied none or the movie was never refreshed.
    pub ratings: Vec<MovieRating>,
    /// Artwork routes; they may answer 404 until artwork is cached.
    pub poster: Option<String>,
    pub fanart: Option<String>,
}

pub fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/movies/{id}/facts", get(read))
        .with_state(db)
}

async fn read(
    query: RawQuery,
    State(db): State<Arc<Database>>,
    id: std::result::Result<Path<i64>, PathRejection>,
) -> Result<Json<MovieFacts>> {
    if query.0.is_some() {
        return Err(bad("Movie facts take no query parameters"));
    }
    let id = id.map_err(|_| bad("Invalid movie id"))?.0;
    if !(1..=MAX_ID).contains(&id) {
        return Err(bad("Identifiers must be positive integers"));
    }
    let c = db.connect().await?;
    // One read transaction: the language and the facts come from the same snapshot.
    let tx = c.transaction().await?;
    let language = crate::library::movie_info_language(&tx)
        .await
        .map_err(|_| storage())?;
    let row = tx
        .query(
            "SELECT d.id,d.tmdb_id,d.title,d.original_title,d.overview,d.certification,d.studio,d.genres_json,d.ratings_json,d.translations_json,d.runtime,d.status,d.in_cinemas,d.digital_release,d.physical_release,d.localized_plots_json,d.original_language,d.website,d.youtube_trailer_id,d.popularity FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(
            StatusCode::NOT_FOUND,
            "movie_not_found",
            "Movie does not exist",
        ))?;
    let tmdb_id: Option<i64> = row.get(1)?;
    let title: String = row.get(2)?;
    let genres = row
        .get::<Option<String>>(7)?
        .map(|v| serde_json::from_str::<Vec<String>>(&v).map_err(|_| storage()))
        .transpose()?
        .unwrap_or_default();
    let translations = row
        .get::<Option<String>>(9)?
        .map(|v| parse_translations(&v).ok_or_else(storage))
        .transpose()?
        .unwrap_or_default();
    let overview = match row.get::<Option<String>>(15)? {
        Some(json) => crate::metadata::description::translated_plot(&json, &language)
            .map_err(|_| storage())?,
        None => None,
    };
    let metadata_id: i64 = row.get(0)?;
    let mut collections = Vec::new();
    let mut members = tx
        .query(
            "SELECT c.id,c.title FROM movie_collection_members m JOIN movie_collections c ON c.id=m.collection_id WHERE m.metadata_id=? ORDER BY c.title,c.id",
            [metadata_id],
        )
        .await?;
    while let Some(member) = members.next().await? {
        collections.push((member.get(0)?, member.get(1)?));
    }
    let mut tags = Vec::new();
    let mut labels = tx
        .query(
            "SELECT t.label FROM movie_tags m JOIN tags t ON t.id=m.tag_id WHERE m.movie_id=? ORDER BY t.label",
            [id],
        )
        .await?;
    while let Some(label) = labels.next().await? {
        tags.push(label.get(0)?);
    }
    let facts = MovieFacts {
        movie_id: id,
        metadata_id,
        collections,
        tags,
        original_language: row
            .get::<Option<i64>>(16)?
            .and_then(crate::languages::movie_language_name),
        tmdb_id,
        translated_title: translated_title(&translations, &language, &title),
        title,
        original_title: row.get(3)?,
        language,
        overview: match overview {
            Some(plot) => Some(plot),
            None => row.get(4)?,
        },
        certification: row.get(5)?,
        studio: row.get(6)?,
        runtime: row.get(10)?,
        status: row.get(11)?,
        in_cinemas: row.get(12)?,
        digital_release: row.get(13)?,
        physical_release: row.get(14)?,
        website: row.get(17)?,
        youtube_trailer_id: row.get(18)?,
        popularity: row.get(19)?,
        genres,
        ratings: row
            .get::<Option<String>>(8)?
            .map(|v| parse_ratings(&v).ok_or_else(storage))
            .transpose()?
            .unwrap_or_default(),
        poster: crate::collections::artwork_path("movie", tmdb_id, "poster"),
        fanart: crate::collections::artwork_path("movie", tmdb_id, "fanart"),
    };
    drop(row);
    tx.commit().await?;
    Ok(Json(facts))
}

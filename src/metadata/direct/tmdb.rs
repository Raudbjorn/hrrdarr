//! Direct TMDB v3 API adapter for movie details, search, IMDb find, and changes.
use super::super::{
    CollectionAssociation, CollectionSummary, CreditDetails, CreditImage, CreditKind, LookupFacts,
    LookupResult, MAX_CREDITS, MAX_RESULTS, MetadataError, MovieAlternativeTitle, MovieDescription,
    MovieDetails, MovieRating, Result, TitleTranslation, canonical_set, canonical_website,
    config::MetadataOriginConfig, derive_movie_status, description, discovery, excerpt, imdb,
    input_id, original_language, timestamp, validate_credits, validate_results,
};
use crate::{
    api::MediaDomain,
    artwork::CoverType,
    providers::http::{HttpClient, HttpRequestBody, MAX_BODY_BYTES},
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const LANE_TMDB_DIRECT: u128 = 6;
const TMDB_IMAGE_BASE: &str = "https://image.tmdb.org/t/p/original";
const MAX_TMDB_CHANGE_PAGES: usize = 5;

#[derive(Deserialize)]
struct TmdbMovie {
    #[serde(flatten)]
    extras: description::MovieExtras,
    id: i64,
    title: String,
    #[serde(default)]
    original_title: Option<String>,
    #[serde(default)]
    original_language: Option<String>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    imdb_id: Option<String>,
    #[serde(default)]
    runtime: Option<i64>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    popularity: Option<f64>,
    #[serde(default)]
    vote_average: Option<f64>,
    #[serde(default)]
    vote_count: Option<i64>,
    #[serde(default)]
    poster_path: Option<String>,
    #[serde(default)]
    backdrop_path: Option<String>,
    #[serde(default)]
    genres: Option<Vec<TmdbNamed>>,
    #[serde(default)]
    production_companies: Option<Vec<TmdbNamed>>,
    #[serde(default)]
    belongs_to_collection: Option<TmdbCollection>,
    #[serde(default)]
    alternative_titles: Option<TmdbAltTitles>,
    #[serde(default)]
    keywords: Option<TmdbKeywords>,
    #[serde(default)]
    videos: Option<TmdbVideos>,
    #[serde(default)]
    release_dates: Option<TmdbReleaseDates>,
    #[serde(default)]
    translations: Option<TmdbTranslations>,
    #[serde(default)]
    recommendations: Option<TmdbRecommendations>,
    #[serde(default)]
    credits: Option<TmdbCredits>,
}
#[derive(Deserialize)]
struct TmdbNamed {
    name: String,
}
#[derive(Deserialize)]
struct TmdbCollection {
    id: i64,
    name: String,
}
#[derive(Deserialize)]
struct TmdbAltTitles {
    #[serde(default)]
    titles: Vec<TmdbAltTitle>,
}
#[derive(Deserialize)]
struct TmdbAltTitle {
    title: String,
}
#[derive(Deserialize)]
struct TmdbKeywords {
    #[serde(default)]
    keywords: Vec<TmdbNamed>,
}
#[derive(Deserialize)]
struct TmdbVideos {
    #[serde(default)]
    results: Vec<TmdbVideo>,
}
#[derive(Deserialize)]
struct TmdbVideo {
    site: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    key: Option<String>,
}
#[derive(Deserialize)]
struct TmdbReleaseDates {
    #[serde(default)]
    results: Vec<TmdbCountryRelease>,
}
#[derive(Deserialize)]
struct TmdbCountryRelease {
    iso_3166_1: String,
    #[serde(default)]
    release_dates: Vec<TmdbReleaseDateEntry>,
}
#[derive(Deserialize)]
struct TmdbReleaseDateEntry {
    #[serde(default)]
    certification: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<i64>,
}
#[derive(Deserialize)]
struct TmdbTranslations {
    #[serde(default)]
    translations: Vec<TmdbTranslationItem>,
}
#[derive(Deserialize)]
struct TmdbTranslationItem {
    iso_639_1: String,
    #[serde(default)]
    iso_3166_1: Option<String>,
    data: Option<TmdbTranslationData>,
}
#[derive(Deserialize)]
struct TmdbTranslationData {
    #[serde(default)]
    title: Option<String>,
}
#[derive(Deserialize)]
struct TmdbRecommendations {
    #[serde(default)]
    results: Vec<TmdbSimpleId>,
}
#[derive(Deserialize)]
struct TmdbSimpleId {
    id: i64,
}
#[derive(Deserialize)]
struct TmdbCredits {
    #[serde(default)]
    cast: Vec<TmdbCreditPerson>,
    #[serde(default)]
    crew: Vec<TmdbCreditPerson>,
}
#[derive(Deserialize)]
struct TmdbCreditPerson {
    id: i64,
    name: String,
    credit_id: String,
    #[serde(default)]
    character: Option<String>,
    #[serde(default)]
    department: Option<String>,
    #[serde(default)]
    job: Option<String>,
    #[serde(default)]
    order: Option<i64>,
    #[serde(default)]
    profile_path: Option<String>,
}
#[derive(Deserialize)]
struct TmdbSearchResponse {
    #[serde(default)]
    results: Vec<TmdbSearchMovie>,
}
#[derive(Deserialize)]
struct TmdbFindResponse {
    #[serde(default)]
    movie_results: Vec<TmdbSearchMovie>,
}
#[derive(Deserialize)]
struct TmdbSearchMovie {
    id: i64,
    title: String,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    poster_path: Option<String>,
}
#[derive(Deserialize)]
struct TmdbChangesResponse {
    #[serde(default)]
    results: Vec<TmdbChangeItem>,
    #[serde(default)]
    total_pages: usize,
}
#[derive(Deserialize)]
struct TmdbChangeItem {
    id: i64,
    #[serde(default)]
    adult: Option<bool>,
}

struct ParsedReleaseInfo {
    certification: Option<String>,
    in_cinemas: Option<String>,
    digital: Option<String>,
    physical: Option<String>,
}

async fn tmdb_get<T: serde::de::DeserializeOwned + Send + 'static>(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    path: &str,
    extra_query: &[(String, String)],
) -> Result<T> {
    let key = cfg
        .tmdb_api_key
        .as_deref()
        .ok_or(MetadataError::Unavailable)?;
    let mut query = extra_query.to_vec();
    query.push(("api_key".into(), key.to_owned()));
    let op = http
        .operation(Uuid::from_u128(LANE_TMDB_DIRECT))?
        .with_response_limit(MAX_BODY_BYTES);
    let reply = op
        .request(
            &format!("{}{path}", cfg.tmdb_direct_origin),
            &query,
            &[],
            HttpRequestBody::Empty,
        )
        .await?;
    match reply.status {
        404 => Err(MetadataError::NotFound),
        200 => serde_json::from_slice(&reply.body).map_err(|_| MetadataError::InvalidResponse),
        _ => Err(MetadataError::Unavailable),
    }
}

fn tmdb_image(path: Option<&str>) -> Option<String> {
    let p = path?.trim();
    if p.starts_with('/') && p.len() <= 256 && !p.chars().any(char::is_whitespace) {
        Some(format!("{TMDB_IMAGE_BASE}{p}"))
    } else {
        None
    }
}

fn parse_release_dates(raw: Option<TmdbReleaseDates>, country: &str) -> ParsedReleaseInfo {
    let (mut cert, mut in_cinemas, mut digital, mut physical) = (None, None, None, None);
    if let Some(rd) = raw {
        for group in rd.results {
            if group.iso_3166_1.eq_ignore_ascii_case(country) {
                for entry in &group.release_dates {
                    if cert.is_none()
                        && let Some(c) = entry
                            .certification
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                    {
                        cert = Some(c.to_owned());
                    }
                }
            }
            for entry in group.release_dates {
                let parsed = entry
                    .release_date
                    .and_then(|raw| timestamp(Some(raw)).ok().flatten());
                match entry.kind {
                    Some(3) if in_cinemas.is_none() => in_cinemas = parsed,
                    Some(4) if digital.is_none() => digital = parsed,
                    Some(5) if physical.is_none() => physical = parsed,
                    _ => {}
                }
            }
        }
    }
    ParsedReleaseInfo {
        certification: cert,
        in_cinemas,
        digital,
        physical,
    }
}

fn parse_translations(raw: Option<TmdbTranslations>) -> Option<Vec<TitleTranslation>> {
    raw.map(|list| {
        let mut by_lang = BTreeMap::new();
        for item in list.translations {
            let code = match item.iso_3166_1.as_deref().filter(|r| !r.is_empty()) {
                Some(region) => format!("{}-{region}", item.iso_639_1),
                None => item.iso_639_1,
            };
            if let Some(lang) = description::language(&code)
                && let Some(title) = item
                    .data
                    .and_then(|d| d.title)
                    .filter(|t| !t.trim().is_empty())
            {
                by_lang.entry(lang).or_insert(title);
            }
        }
        by_lang
            .into_iter()
            .take(64)
            .map(|(language, title)| TitleTranslation { language, title })
            .collect()
    })
}

fn parse_credits(raw: Option<TmdbCredits>) -> Result<Option<Vec<CreditDetails>>> {
    raw.map(|c| {
        let list: Vec<CreditDetails> = c
            .cast
            .into_iter()
            .map(|p| (CreditKind::Cast, p))
            .chain(c.crew.into_iter().map(|p| (CreditKind::Crew, p)))
            .take(MAX_CREDITS)
            .map(|(kind, p)| CreditDetails {
                credit_tmdb_id: p.credit_id,
                person_tmdb_id: p.id,
                person_name: p.name,
                department: (kind == CreditKind::Crew).then_some(p.department).flatten(),
                job: (kind == CreditKind::Crew).then_some(p.job).flatten(),
                character: (kind == CreditKind::Cast).then_some(p.character).flatten(),
                order: p.order.unwrap_or(0).max(0),
                kind,
                images: tmdb_image(p.profile_path.as_deref())
                    .into_iter()
                    .map(|url| CreditImage {
                        cover_type: "headshot".into(),
                        url,
                    })
                    .collect(),
            })
            .collect();
        validate_credits(list)
    })
    .transpose()
}

fn parse_youtube_trailer(raw: Option<TmdbVideos>) -> Option<String> {
    raw.and_then(|v| {
        v.results
            .into_iter()
            .find(|item| {
                item.site
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("youtube"))
                    && item
                        .kind
                        .as_deref()
                        .is_some_and(|k| k.eq_ignore_ascii_case("trailer"))
            })
            .and_then(|item| item.key)
            .filter(|k| !k.trim().is_empty() && k.len() <= 128)
    })
}

pub(in crate::metadata) async fn tmdb_movie(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    id: i64,
    country: &str,
) -> Result<MovieDetails> {
    input_id(id)?;
    let wire: TmdbMovie = tmdb_get(
        http,
        cfg,
        &format!("movie/{id}"),
        &[(
            "append_to_response".into(),
            "alternative_titles,credits,release_dates,keywords,recommendations,translations,videos"
                .into(),
        )],
    )
    .await?;
    if wire.id != id {
        return Err(MetadataError::InvalidResponse);
    }
    let year = wire
        .release_date
        .as_deref()
        .and_then(|d| d.get(..4))
        .and_then(|y| y.parse::<i64>().ok())
        .filter(|y| (1..=9999).contains(y));
    let releases = parse_release_dates(wire.release_dates, country);
    let mut images = Vec::new();
    if let Some(url) = tmdb_image(wire.poster_path.as_deref()) {
        images.push((CoverType::Poster, url));
    }
    if let Some(url) = tmdb_image(wire.backdrop_path.as_deref()) {
        images.push((CoverType::Fanart, url));
    }
    let alt_records: Option<Vec<MovieAlternativeTitle>> = wire.alternative_titles.map(|list| {
        let mut seen = BTreeSet::new();
        list.titles
            .into_iter()
            .filter(|t| !t.title.trim().is_empty() && seen.insert(t.title.clone()))
            .take(64)
            .map(|t| MovieAlternativeTitle {
                title: t.title,
                source_type: "tmdb".into(),
                source_id: 0,
                year: None,
            })
            .collect()
    });
    let alternative_titles = alt_records
        .as_ref()
        .map(|list| list.iter().map(|t| t.title.clone()).collect());
    let ratings = wire.vote_average.map(|value| {
        vec![MovieRating {
            source: "tmdb".into(),
            value,
            votes: wire.vote_count.unwrap_or(0).max(0),
            rating_type: Some("user".into()),
        }]
    });
    let status = derive_movie_status(
        releases.in_cinemas.as_deref(),
        releases.digital.as_deref(),
        releases.physical.as_deref(),
        chrono::Utc::now(),
    )?;
    MovieDetails {
        certification: releases.certification,
        studio: wire
            .production_companies
            .and_then(|c| c.into_iter().next())
            .map(|c| c.name),
        genres: canonical_set(wire.genres.map(|g| g.into_iter().map(|x| x.name).collect()))?,
        keywords: canonical_set(
            wire.keywords
                .map(|k| k.keywords.into_iter().map(|x| x.name).collect()),
        )?,
        tmdb_id: wire.id,
        title: wire.title,
        year,
        imdb_id: imdb(wire.imdb_id)?,
        runtime: wire.runtime.filter(|v| (0..=10080).contains(v)),
        status: Some(status.into()),
        in_cinemas: releases.in_cinemas,
        digital_release: releases.digital,
        physical_release: releases.physical,
        secondary_year: None,
        original_language: original_language(wire.original_language)?,
        website: canonical_website(wire.homepage),
        youtube_trailer_id: parse_youtube_trailer(wire.videos),
        popularity: wire.popularity.filter(|v| v.is_finite() && *v >= 0.0),
        alternative_titles,
        alternative_title_records: alt_records,
        credits: parse_credits(wire.credits)?,
        collection: match wire.belongs_to_collection {
            Some(c) if c.id > 0 && !c.name.trim().is_empty() => {
                CollectionAssociation::Present(CollectionSummary {
                    tmdb_id: c.id,
                    title: c.name,
                })
            }
            _ => CollectionAssociation::Clear,
        },
        images: Some(images),
        description: MovieDescription {
            kodi_json: wire.extras.json(),
            original_title: wire.original_title,
            overview: wire.overview,
            ratings,
            translations: parse_translations(wire.translations),
            ..Default::default()
        }
        .validated()?,
        recommendations: wire.recommendations.map(|r| {
            r.results
                .into_iter()
                .map(|x| x.id)
                .filter(|x| *x > 0 && *x != wire.id)
                .take(discovery::MAX_RECOMMENDATIONS)
                .collect()
        }),
    }
    .validated()
}

fn tmdb_search_result(item: TmdbSearchMovie, imdb_id: Option<String>) -> LookupResult {
    let year = item
        .release_date
        .as_deref()
        .and_then(|d| d.get(..4))
        .and_then(|y| y.parse::<i64>().ok())
        .filter(|y| (1..=9999).contains(y));
    let images = tmdb_image(item.poster_path.as_deref()).map(|url| vec![(CoverType::Poster, url)]);
    LookupResult {
        overview: excerpt(item.overview),
        images,
        facts: Box::new(LookupFacts {
            overview: None,
            ..Default::default()
        }),
        ..LookupResult::new(MediaDomain::Movies, item.id, item.title, year, imdb_id)
    }
}

pub(in crate::metadata) async fn tmdb_search(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    term: &str,
) -> Result<Vec<LookupResult>> {
    let resp: TmdbSearchResponse = tmdb_get(
        http,
        cfg,
        "search/movie",
        &[("query".into(), term.to_owned())],
    )
    .await?;
    validate_results(
        resp.results
            .into_iter()
            .take(MAX_RESULTS)
            .map(|m| tmdb_search_result(m, None))
            .collect(),
    )
}

pub(in crate::metadata) async fn tmdb_find_imdb(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    imdb_id: &str,
) -> Result<Vec<LookupResult>> {
    let resp: TmdbFindResponse = tmdb_get(
        http,
        cfg,
        &format!("find/{imdb_id}"),
        &[("external_source".into(), "imdb_id".into())],
    )
    .await?;
    validate_results(
        resp.movie_results
            .into_iter()
            .take(MAX_RESULTS)
            .map(|m| tmdb_search_result(m, Some(imdb_id.to_owned())))
            .collect(),
    )
}

pub(in crate::metadata) async fn tmdb_changed_movies(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    since: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<i64>> {
    let start_date = since.format("%Y-%m-%d").to_string();
    let mut ids = BTreeSet::new();
    for page in 1..=MAX_TMDB_CHANGE_PAGES {
        let mut query = vec![("start_date".into(), start_date.clone())];
        if page > 1 {
            query.push(("page".into(), page.to_string()));
        }
        let resp: TmdbChangesResponse = tmdb_get(http, cfg, "movie/changes", &query).await?;
        for item in resp.results {
            if item.adult != Some(true) && (1..=i64::from(i32::MAX)).contains(&item.id) {
                ids.insert(item.id);
            }
        }
        if resp.total_pages <= page {
            return Ok(ids.into_iter().collect());
        }
    }
    // Exhausting MAX_TMDB_CHANGE_PAGES while TMDB advertises more pages means the set is
    // incomplete; fail so incremental refresh falls back to a full pass instead of losing updates.
    Err(MetadataError::ResponseTooLarge)
}

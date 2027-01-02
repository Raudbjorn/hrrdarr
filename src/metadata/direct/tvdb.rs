//! Direct TVDB v4 API adapter for series details, search, and remote-ID lookup.
use super::super::{
    EpisodeDetails, LookupResult, MAX_EPISODES, MAX_SERIES_BYTES, MetadataError, Result,
    SeasonType, SeriesDetails, SeriesTranslation, canonical_country, canonical_scalar,
    canonical_set, config::MetadataOriginConfig, date, excerpt, imdb, input_id,
    normalize_series_lang, parse_air_time, parse_date_or_timestamp, series_status,
    tv_original_language, valid_imdb, valid_order, validate_results,
};
use super::DirectState;
use crate::{
    api::MediaDomain,
    artwork::CoverType,
    providers::http::{HttpClient, HttpRequestBody, MAX_BODY_BYTES},
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const LANE_TVDB_DIRECT: u128 = 5;
const MAX_TVDB_PAGES: usize = 20;

#[derive(Deserialize)]
struct TvdbLoginEnvelope {
    data: Option<TvdbLoginData>,
}
#[derive(Deserialize)]
struct TvdbLoginData {
    token: String,
}
#[derive(Deserialize)]
struct TvdbEnvelope<T> {
    data: Option<T>,
    #[serde(default)]
    links: Option<TvdbLinks>,
}
#[derive(Deserialize)]
struct TvdbLinks {
    #[serde(default)]
    next: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbSeriesExtended {
    id: i64,
    name: String,
    #[serde(default)]
    original_name: Option<String>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    first_aired: Option<String>,
    #[serde(default)]
    last_aired: Option<String>,
    #[serde(default)]
    airs_time: Option<String>,
    #[serde(default)]
    average_runtime: Option<i64>,
    #[serde(default)]
    original_country: Option<String>,
    #[serde(default)]
    original_language: Option<String>,
    #[serde(default)]
    status: Option<TvdbNamed>,
    #[serde(default)]
    original_network: Option<TvdbNamed>,
    #[serde(default)]
    latest_network: Option<TvdbNamed>,
    #[serde(default)]
    genres: Option<Vec<TvdbNamed>>,
    #[serde(default)]
    remote_ids: Option<Vec<TvdbRemoteId>>,
    #[serde(default)]
    season_types: Option<Vec<TvdbSeasonType>>,
    #[serde(default)]
    seasons: Option<Vec<TvdbSeason>>,
    #[serde(default)]
    artworks: Option<Vec<TvdbArtwork>>,
    #[serde(default)]
    translations: Option<TvdbTranslations>,
}
#[derive(Deserialize)]
struct TvdbNamed {
    name: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbRemoteId {
    id: String,
    #[serde(default)]
    source_name: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbSeasonType {
    name: String,
    #[serde(rename = "type")]
    order: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbSeason {
    number: i64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    image: Option<String>,
    #[serde(default, rename = "type")]
    season_type: Option<TvdbSeasonTypeRef>,
}
#[derive(Deserialize)]
struct TvdbSeasonTypeRef {
    #[serde(rename = "type")]
    order: Option<String>,
}
#[derive(Deserialize)]
struct TvdbArtwork {
    #[serde(rename = "type")]
    kind: Option<i64>,
    image: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbTranslations {
    #[serde(default)]
    name_translations: Option<Vec<TvdbTranslationEntry>>,
    #[serde(default)]
    overview_translations: Option<Vec<TvdbTranslationEntry>>,
}
#[derive(Deserialize)]
struct TvdbTranslationEntry {
    language: Option<String>,
    name: Option<String>,
    overview: Option<String>,
}
#[derive(Deserialize)]
struct TvdbEpisodesData {
    #[serde(default)]
    episodes: Vec<TvdbEpisode>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbEpisode {
    id: i64,
    #[serde(default)]
    season_number: i64,
    #[serde(default)]
    number: i64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    aired: Option<String>,
    #[serde(default)]
    runtime: Option<i64>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    absolute_number: Option<i64>,
    #[serde(default)]
    finale_type: Option<String>,
    #[serde(default)]
    airs_after_season: Option<i64>,
    #[serde(default)]
    airs_before_season: Option<i64>,
    #[serde(default)]
    airs_before_episode: Option<i64>,
    #[serde(default)]
    image: Option<String>,
}
#[derive(Deserialize)]
struct TvdbSearchItem {
    #[serde(default)]
    tvdb_id: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    year: Option<String>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    network: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    image_url: Option<String>,
    #[serde(default)]
    remote_ids: Option<Vec<TvdbRemoteId>>,
}
#[derive(Deserialize)]
struct TvdbRemoteMatch {
    series: Option<TvdbRemoteSeries>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbRemoteSeries {
    id: i64,
    name: String,
    #[serde(default)]
    first_aired: Option<String>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    image: Option<String>,
}

struct ParsedRemoteIds {
    imdb_id: Option<String>,
    tmdb_id: Option<i64>,
    tv_rage_id: Option<i64>,
    tvmaze_id: Option<i64>,
    mal_ids: Vec<i64>,
    anilist_ids: Vec<i64>,
}

struct ParsedSeasonsAndEpisodes {
    seasons: Vec<i64>,
    season_titles: BTreeMap<i64, Option<String>>,
    season_posters: BTreeMap<i64, Option<String>>,
    episode_stills: BTreeMap<i64, Option<String>>,
    episodes: Vec<EpisodeDetails>,
}

async fn tvdb_login(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    state: &DirectState,
) -> Result<String> {
    let key = cfg
        .tvdb_api_key
        .as_deref()
        .ok_or(MetadataError::Unavailable)?;
    let body = serde_json::to_vec(&serde_json::json!({ "apikey": key }))
        .map_err(|_| MetadataError::Unavailable)?;
    let op = http
        .operation(Uuid::from_u128(LANE_TVDB_DIRECT))?
        .with_response_limit(MAX_BODY_BYTES);
    let reply = op
        .request(
            &format!("{}login", cfg.tvdb_direct_origin),
            &[],
            &[],
            HttpRequestBody::Json(body),
        )
        .await?;
    if reply.status != 200 {
        return Err(MetadataError::Unavailable);
    }
    let env: TvdbLoginEnvelope =
        serde_json::from_slice(&reply.body).map_err(|_| MetadataError::InvalidResponse)?;
    let token = env.data.ok_or(MetadataError::InvalidResponse)?.token;
    if token.is_empty() || token.len() > 4096 || token.chars().any(char::is_control) {
        return Err(MetadataError::InvalidResponse);
    }
    *state.tvdb_token.lock().await = Some(token.clone());
    Ok(token)
}

async fn tvdb_get_envelope<T: serde::de::DeserializeOwned + Send + 'static>(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    state: &DirectState,
    path: &str,
    query: &[(String, String)],
    limit: usize,
) -> Result<(T, Option<TvdbLinks>)> {
    let cached = state.tvdb_token.lock().await.clone();
    let mut token = match cached {
        Some(t) => t,
        None => tvdb_login(http, cfg, state).await?,
    };
    let url = format!("{}{path}", cfg.tvdb_direct_origin);
    for attempt in 0..2 {
        let op = http
            .operation(Uuid::from_u128(LANE_TVDB_DIRECT))?
            .with_response_limit(limit);
        let reply = op
            .request(
                &url,
                query,
                &[("Authorization".into(), format!("Bearer {token}"))],
                HttpRequestBody::Empty,
            )
            .await?;
        match reply.status {
            401 if attempt == 0 => {
                token = tvdb_login(http, cfg, state).await?;
                continue;
            }
            404 => return Err(MetadataError::NotFound),
            200 => {
                let env: TvdbEnvelope<T> = serde_json::from_slice(&reply.body)
                    .map_err(|_| MetadataError::InvalidResponse)?;
                return Ok((env.data.ok_or(MetadataError::InvalidResponse)?, env.links));
            }
            _ => return Err(MetadataError::Unavailable),
        }
    }
    Err(MetadataError::Unavailable)
}

async fn tvdb_get<T: serde::de::DeserializeOwned + Send + 'static>(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    state: &DirectState,
    path: &str,
    query: &[(String, String)],
    limit: usize,
) -> Result<T> {
    Ok(tvdb_get_envelope(http, cfg, state, path, query, limit)
        .await?
        .0)
}

fn tvdb_remote_ids(remotes: Option<&[TvdbRemoteId]>) -> ParsedRemoteIds {
    let (mut imdb_id, mut tmdb_id, mut tv_rage_id, mut tvmaze_id) = (None, None, None, None);
    let (mut mal, mut anilist) = (BTreeSet::new(), BTreeSet::new());
    for r in remotes.unwrap_or_default() {
        let src = r
            .source_name
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let val = r.id.trim();
        if src.contains("imdb") && valid_imdb(val) {
            imdb_id.get_or_insert_with(|| val.to_owned());
        } else if let Some(num) = val
            .parse::<i64>()
            .ok()
            .filter(|n| (1..=i64::from(i32::MAX)).contains(n))
        {
            if src.contains("themoviedb") || src == "tmdb" {
                tmdb_id.get_or_insert(num);
            } else if src.contains("tvrage") {
                tv_rage_id.get_or_insert(num);
            } else if src.contains("tvmaze") {
                tvmaze_id.get_or_insert(num);
            } else if src.contains("myanimelist") || src == "mal" {
                mal.insert(num);
            } else if src.contains("anilist") {
                anilist.insert(num);
            }
        }
    }
    ParsedRemoteIds {
        imdb_id,
        tmdb_id,
        tv_rage_id,
        tvmaze_id,
        mal_ids: mal.into_iter().collect(),
        anilist_ids: anilist.into_iter().collect(),
    }
}

fn tvdb_translations(raw: Option<TvdbTranslations>) -> Option<Vec<SeriesTranslation>> {
    let raw = raw?;
    let mut by_lang: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    for item in raw.name_translations.unwrap_or_default() {
        if let (Some(lang), Some(title)) = (item.language, item.name)
            && let Some(code) = normalize_series_lang(&lang)
            && !title.trim().is_empty()
        {
            by_lang.entry(code).or_default().0 = Some(title);
        }
    }
    for item in raw.overview_translations.unwrap_or_default() {
        if let (Some(lang), Some(ov)) = (item.language, item.overview)
            && let Some(code) = normalize_series_lang(&lang)
            && !ov.trim().is_empty()
        {
            by_lang.entry(code).or_default().1 = Some(ov);
        }
    }
    let out: Vec<SeriesTranslation> = by_lang
        .into_iter()
        .filter_map(|(language, (title, overview))| {
            Some(SeriesTranslation {
                language,
                title: title?,
                overview,
            })
        })
        .take(64)
        .collect();
    (!out.is_empty()).then_some(out)
}

fn parse_seasons_and_episodes(
    raw_seasons: Option<Vec<TvdbSeason>>,
    raw_episodes: Vec<TvdbEpisode>,
    order: &str,
) -> Result<ParsedSeasonsAndEpisodes> {
    let mut season_set = BTreeSet::new();
    let mut season_titles = BTreeMap::new();
    let mut season_posters = BTreeMap::new();
    for s in raw_seasons.unwrap_or_default() {
        let matches_order = s
            .season_type
            .as_ref()
            .and_then(|t| t.order.as_deref())
            .is_none_or(|o| o.eq_ignore_ascii_case(order));
        if matches_order && s.number >= 0 {
            season_set.insert(s.number);
            if let Some(title) = s.name.filter(|n| !n.trim().is_empty()) {
                season_titles.insert(s.number, Some(title));
            }
            if let Some(img) = s.image.as_deref().and_then(crate::artwork::raster_source) {
                season_posters.insert(s.number, Some(img));
            }
        }
    }
    let mut episode_stills = BTreeMap::new();
    let mut episodes = Vec::with_capacity(raw_episodes.len());
    for ep in raw_episodes {
        season_set.insert(ep.season_number);
        if let Some(img) = ep.image.as_deref().and_then(crate::artwork::raster_source) {
            episode_stills.insert(ep.id, Some(img));
        }
        episodes.push(EpisodeDetails {
            tvdb_id: ep.id,
            season: ep.season_number,
            number: ep.number,
            title: ep
                .name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| format!("Episode {}", ep.number)),
            air_date: date(ep.aired)?,
            air_date_utc: None,
            absolute_episode_number: ep.absolute_number.filter(|v| *v >= 0),
            runtime: ep.runtime.filter(|v| *v >= 0),
            overview: ep.overview,
            finale_type: ep.finale_type,
            aired_after_season_number: ep.airs_after_season,
            aired_before_season_number: ep.airs_before_season,
            aired_before_episode_number: ep.airs_before_episode,
        });
    }
    Ok(ParsedSeasonsAndEpisodes {
        seasons: season_set.into_iter().collect(),
        season_titles,
        season_posters,
        episode_stills,
        episodes,
    })
}

fn parse_artworks(artworks: Option<Vec<TvdbArtwork>>) -> Option<Vec<(CoverType, String)>> {
    artworks.map(|arts| {
        arts.into_iter()
            .filter_map(|a| {
                let kind = match a.kind {
                    Some(2) => CoverType::Poster,
                    Some(3) => CoverType::Fanart,
                    Some(1) => CoverType::Banner,
                    _ => return None,
                };
                Some((kind, a.image?))
            })
            .collect()
    })
}

pub(in crate::metadata) async fn tvdb_series(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    state: &DirectState,
    id: i64,
    language: &str,
    order: &str,
) -> Result<SeriesDetails> {
    input_id(id)?;
    if !valid_order(order) {
        return Err(MetadataError::InvalidInput);
    }
    let provider_lang = super::super::tv_source::provider_language(language)?;
    let wire: TvdbSeriesExtended = tvdb_get(
        http,
        cfg,
        state,
        &format!("series/{id}/extended"),
        &[("meta".into(), "translations".into())],
        MAX_SERIES_BYTES,
    )
    .await?;
    if wire.id != id {
        return Err(MetadataError::InvalidResponse);
    }
    let mut episodes_raw = Vec::new();
    let mut completed = false;
    for page in 0..MAX_TVDB_PAGES {
        let (data, links): (TvdbEpisodesData, Option<TvdbLinks>) = tvdb_get_envelope(
            http,
            cfg,
            state,
            &format!("series/{id}/episodes/{order}"),
            &[("page".into(), page.to_string())],
            MAX_SERIES_BYTES,
        )
        .await?;
        let has_next = links
            .and_then(|l| l.next)
            .is_some_and(|next| !next.trim().is_empty());
        if data.episodes.is_empty() {
            if has_next {
                return Err(MetadataError::InvalidResponse);
            }
            completed = true;
            break;
        }
        let count = data.episodes.len();
        episodes_raw.extend(data.episodes);
        if episodes_raw.len() > MAX_EPISODES {
            return Err(MetadataError::ResponseTooLarge);
        }
        if !has_next && count < 500 {
            completed = true;
            break;
        }
    }
    if !completed {
        // Confirm there is no further page before authorizing catalog reconciliation.
        let (tail, links): (TvdbEpisodesData, Option<TvdbLinks>) = tvdb_get_envelope(
            http,
            cfg,
            state,
            &format!("series/{id}/episodes/{order}"),
            &[("page".into(), MAX_TVDB_PAGES.to_string())],
            MAX_SERIES_BYTES,
        )
        .await?;
        if !tail.episodes.is_empty()
            || links
                .and_then(|l| l.next)
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(MetadataError::ResponseTooLarge);
        }
    }
    let remotes = tvdb_remote_ids(wire.remote_ids.as_deref());
    let parsed = parse_seasons_and_episodes(wire.seasons, episodes_raw, order)?;
    let translations = tvdb_translations(wire.translations);
    let localized = translations
        .as_deref()
        .and_then(|list| list.iter().find(|t| t.language == provider_lang))
        .or_else(|| {
            (language != "en")
                .then(|| {
                    translations
                        .as_deref()
                        .and_then(|list| list.iter().find(|t| t.language == "eng"))
                })
                .flatten()
        });
    let title = localized.map(|t| t.title.clone()).unwrap_or(wire.name);
    let overview = localized.and_then(|t| t.overview.clone()).or(wire.overview);
    let first_aired = date(wire.first_aired)?;
    let year = first_aired
        .as_deref()
        .and_then(|d| d.get(..4))
        .and_then(|y| y.parse::<i64>().ok());
    let season_types = wire.season_types.map(|list| {
        list.into_iter()
            .filter(|st| valid_order(&st.order))
            .map(|st| SeasonType {
                name: st.name,
                order: st.order,
                season_numbers: vec![],
                episode_count: 0,
            })
            .collect()
    });
    let genres = wire
        .genres
        .map(|list| list.into_iter().filter_map(|g| g.name).collect::<Vec<_>>());
    let network = wire
        .latest_network
        .and_then(|n| n.name)
        .or_else(|| wire.original_network.and_then(|n| n.name));
    SeriesDetails {
        actors: None,
        overview,
        first_aired,
        last_aired: parse_date_or_timestamp(wire.last_aired)?,
        air_time: parse_air_time(wire.airs_time, None)?,
        original_title: wire.original_name,
        certification: None,
        rating: None,
        ratings_votes: None,
        tmdb_id: remotes.tmdb_id,
        tv_rage_id: remotes.tv_rage_id,
        tvmaze_id: remotes.tvmaze_id,
        mal_ids: (!remotes.mal_ids.is_empty()).then_some(remotes.mal_ids),
        anilist_ids: (!remotes.anilist_ids.is_empty()).then_some(remotes.anilist_ids),
        season_type: Some(order.to_owned()),
        season_types,
        translations,
        runtime: wire.average_runtime.filter(|v| *v >= 0),
        network: canonical_scalar(network)?,
        original_country: canonical_country(wire.original_country)?,
        status: series_status(wire.status.and_then(|s| s.name))?,
        genres: canonical_set(genres)?,
        original_language: tv_original_language(wire.original_language)?,
        tvdb_id: wire.id,
        title,
        year,
        imdb_id: imdb(remotes.imdb_id)?,
        seasons: parsed.seasons,
        season_titles: parsed.season_titles,
        episodes: parsed.episodes,
        dvd_mapping: None,
        order_from_provider: true,
        season_banners: Default::default(),
        episode_credits: Default::default(),
        season_posters: parsed.season_posters,
        episode_stills: parsed.episode_stills,
        images: parse_artworks(wire.artworks),
    }
    .validated()
}

pub(in crate::metadata) async fn tvdb_search(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    state: &DirectState,
    term: &str,
) -> Result<Vec<LookupResult>> {
    let items: Vec<TvdbSearchItem> = match tvdb_get(
        http,
        cfg,
        state,
        "search",
        &[
            ("query".into(), term.to_owned()),
            ("type".into(), "series".into()),
        ],
        MAX_BODY_BYTES,
    )
    .await
    {
        Ok(items) => items,
        Err(MetadataError::NotFound) => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for item in items {
        let raw_id = item
            .tvdb_id
            .as_deref()
            .or_else(|| item.id.as_deref().and_then(|s| s.strip_prefix("series-")));
        let Some(tvdb_id) = raw_id
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|id| (1..=i64::from(i32::MAX)).contains(id))
        else {
            continue;
        };
        let Some(title) = item.name.filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        let year = item
            .year
            .as_deref()
            .and_then(|y| y.parse::<i64>().ok())
            .filter(|y| (1..=9999).contains(y));
        let remotes = tvdb_remote_ids(item.remote_ids.as_deref());
        let images = item.image_url.map(|url| vec![(CoverType::Poster, url)]);
        out.push(LookupResult {
            overview: excerpt(item.overview),
            studio: item.network,
            status: series_status(item.status)?,
            images,
            ..LookupResult::new(MediaDomain::Tv, tvdb_id, title, year, remotes.imdb_id)
        });
    }
    validate_results(out)
}

pub(in crate::metadata) async fn tvdb_remote_lookup(
    http: &HttpClient,
    cfg: &MetadataOriginConfig,
    state: &DirectState,
    remote_id: &str,
) -> Result<Vec<LookupResult>> {
    let matches: Vec<TvdbRemoteMatch> = match tvdb_get(
        http,
        cfg,
        state,
        &format!("search/remoteid/{remote_id}"),
        &[],
        MAX_BODY_BYTES,
    )
    .await
    {
        Ok(items) => items,
        Err(MetadataError::NotFound) => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for item in matches {
        let Some(s) = item.series else { continue };
        let year = s
            .first_aired
            .as_deref()
            .and_then(|d| d.get(..4))
            .and_then(|y| y.parse::<i64>().ok());
        let images = s.image.map(|url| vec![(CoverType::Poster, url)]);
        out.push(LookupResult {
            overview: excerpt(s.overview),
            images,
            ..LookupResult::new(MediaDomain::Tv, s.id, s.name, year, None)
        });
    }
    validate_results(out)
}

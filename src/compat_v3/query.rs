//! Query strings as real clients send them. The reference applications ignore parameters they do
//! not declare and match declared names in any case, and clients rely on both: Overseerr sends
//! `includeEpisode` to Radarr as well as Sonarr.
use super::{Failure, MediaDomain};
use axum::{extract::Request, http::Uri};

/// Parameters that some operation of the pinned contract declares. One that the called route does
/// not support still reaches its handler and is refused, so no filter is dropped silently.
const SHARED: &[&str] = &[
    "after",
    "allowFoldersWithoutTrailingSlashes",
    "apikey",
    "blocklist",
    "changeCategory",
    "colonReplacementFormat",
    "date",
    "deleteFiles",
    "downloadId",
    "end",
    "eventType",
    "filterExistingFiles",
    "folder",
    "forceSave",
    "forceTest",
    "futureDays",
    "h",
    "id",
    "includeFiles",
    "languages",
    "lastWrite",
    "level",
    "monitored",
    "moveFiles",
    "page",
    "pageSize",
    "pastDays",
    "path",
    "protocol",
    "protocols",
    "quality",
    "removeFromClient",
    "replaceIllegalCharacters",
    "resourceName",
    "skipRedownload",
    "sortDirection",
    "sortKey",
    "start",
    "status",
    "tags",
    "term",
    "title",
    "unmonitored",
];
const TV: &[&str] = &[
    "addImportListExclusion",
    "animeEpisodeFormat",
    "asAllDay",
    "customColonReplacementFormat",
    "dailyEpisodeFormat",
    "episodeFileId",
    "episodeFileIds",
    "episodeId",
    "episodeIds",
    "includeEpisode",
    "includeEpisodeFile",
    "includeEpisodeImages",
    "includeImages",
    "includeSeasonImages",
    "includeSeries",
    "includeUnknownSeriesItems",
    "language",
    "multiEpisodeStyle",
    "premieresOnly",
    "renameEpisodes",
    "seasonFolderFormat",
    "seasonNumber",
    "seasonType",
    "seriesFolderFormat",
    "seriesId",
    "seriesIds",
    "specialsFolderFormat",
    "standardEpisodeFormat",
    "tvdbId",
];
const MOVIES: &[&str] = &[
    "addImportExclusion",
    "excludeLocalCovers",
    "imdbId",
    "includeMovie",
    "includePopular",
    "includeRecommendations",
    "includeTrending",
    "includeUnknownMovieItems",
    "languageId",
    "movieFileIds",
    "movieFolderFormat",
    "movieId",
    "movieIds",
    "movieMetadataId",
    "releaseTypes",
    "renameMovies",
    "standardMovieFormat",
    "tmdbId",
];
/// Selectors this server adds to the contract. File deletion refuses a request that does not say
/// whether to recycle or erase, so losing `mode` would refuse every one of them. The published
/// download links of log files carry `download`.
const ADDED: &[&str] = &["download", "mode"];
/// A native selector. Each mount fixes its library, so a request for another one is refused.
const LIBRARY: &str = "media_type";

/// Drop undeclared parameters and give declared ones their published spelling. `accepted` is false
/// for routes without any parameters.
pub(super) fn normalize(
    request: &mut Request,
    domain: MediaDomain,
    accepted: bool,
) -> Result<(), Failure> {
    let Some(raw) = request.uri().query() else {
        return Ok(());
    };
    let own = if domain == MediaDomain::Tv {
        TV
    } else {
        MOVIES
    };
    // A wrong-library release selector must not silently become an unfiltered listing.
    let release_selectors: &[&str] =
        if request.uri().path().trim_end_matches('/') == "/api/v3/release" {
            &["movieId", "episodeId", "seriesId", "seasonNumber"]
        } else {
            &[]
        };
    let mut kept = url::form_urlencoded::Serializer::new(String::new());
    let mut count = 0;
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        if name == LIBRARY {
            return Err(Failure::unknown(
                "query parameter",
                std::iter::once(&name.into_owned()),
            ));
        }
        let declared = SHARED
            .iter()
            .chain(own)
            .chain(release_selectors)
            .chain(ADDED)
            .find(|known| known.eq_ignore_ascii_case(&name));
        if let Some(known) = declared.filter(|_| accepted) {
            kept.append_pair(known, &value);
            count += 1;
        }
    }
    let path = request.uri().path();
    let target = if count == 0 {
        path.to_owned()
    } else {
        format!("{path}?{}", kept.finish())
    };
    *request.uri_mut() = target
        .parse::<Uri>()
        .map_err(|_| Failure::new(axum::http::StatusCode::BAD_REQUEST))?;
    Ok(())
}

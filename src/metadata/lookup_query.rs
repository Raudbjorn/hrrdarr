//! Interactive TV and Movie lookup query parser supporting scoped external-ID prefixes
//! (`tvdb:`, `imdb:`, `tmdb:`, `mal:`, `anilist:`, `tvmaze:`) and URL-paste
//! (`thetvdb.com`, `imdb.com`, `themoviedb.org`, `myanimelist.net`, `anilist.co`, `tvmaze.com`).
use super::{MetadataError, Result, parse_id, valid_imdb};

const MAX_PLAIN_QUERY_BYTES: usize = 256;
const MAX_URL_QUERY_BYTES: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TvLookupQuery {
    Tvdb(i64),
    TvdbSlug(String),
    Imdb(String),
    Tmdb(i64),
    Mal(i64),
    Anilist(i64),
    Tvmaze(i64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MovieLookupQuery {
    Tmdb(i64),
    Imdb(String),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParsedUrl {
    TvdbId(i64),
    TvdbSlug(String),
    Imdb(String),
    TmdbTv(i64),
    TmdbMovie(i64),
    Mal(i64),
    Anilist(i64),
    Tvmaze(i64),
}

fn leading_id(segment: &str) -> Result<i64> {
    let digits = segment
        .split_once('-')
        .map_or(segment, |(head, _)| head)
        .trim();
    parse_id(digits)
}

fn clean_slug(segment: &str) -> Result<String> {
    let slug = segment.trim();
    if slug.is_empty()
        || slug.len() > 160
        || !slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(MetadataError::InvalidInput);
    }
    Ok(slug.replace('-', " "))
}

fn candidate_url(raw: &str) -> Option<url::Url> {
    if raw.len() > MAX_URL_QUERY_BYTES || raw.chars().any(char::is_control) {
        return None;
    }
    let lowered = raw.to_ascii_lowercase();
    let with_scheme = if lowered.starts_with("http://") || lowered.starts_with("https://") {
        raw.to_owned()
    } else if [
        "thetvdb.com/",
        "www.thetvdb.com/",
        "imdb.com/",
        "www.imdb.com/",
        "m.imdb.com/",
        "themoviedb.org/",
        "www.themoviedb.org/",
        "myanimelist.net/",
        "www.myanimelist.net/",
        "anilist.co/",
        "www.anilist.co/",
        "tvmaze.com/",
        "www.tvmaze.com/",
    ]
    .iter()
    .any(|prefix| lowered.starts_with(prefix))
    {
        format!("https://{raw}")
    } else {
        return None;
    };
    url::Url::parse(&with_scheme).ok()
}

fn parse_catalog_url(raw: &str) -> Result<Option<ParsedUrl>> {
    let Some(url) = candidate_url(raw) else {
        return Ok(None);
    };
    let host = url
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("m."))
        .unwrap_or(&host);
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|seg| !seg.is_empty()).collect())
        .unwrap_or_default();
    match host {
        "thetvdb.com" => {
            if let Some((_, id)) = url
                .query_pairs()
                .find(|(k, _)| k.eq_ignore_ascii_case("id"))
            {
                return Ok(Some(ParsedUrl::TvdbId(parse_id(&id)?)));
            }
            match segments.as_slice() {
                ["dereferrer", "series", id, ..] => Ok(Some(ParsedUrl::TvdbId(parse_id(id)?))),
                ["series", seg, ..] => {
                    if seg.bytes().all(|b| b.is_ascii_digit()) {
                        Ok(Some(ParsedUrl::TvdbId(parse_id(seg)?)))
                    } else {
                        Ok(Some(ParsedUrl::TvdbSlug(clean_slug(seg)?)))
                    }
                }
                _ => Err(MetadataError::InvalidInput),
            }
        }
        "imdb.com" => {
            if let Some(pos) = segments
                .iter()
                .position(|s| s.eq_ignore_ascii_case("title"))
                && let Some(id) = segments.get(pos + 1)
            {
                let id = id.trim();
                if valid_imdb(id) {
                    return Ok(Some(ParsedUrl::Imdb(id.to_owned())));
                }
            }
            Err(MetadataError::InvalidInput)
        }
        "themoviedb.org" => match segments.as_slice() {
            ["tv", seg, ..] => Ok(Some(ParsedUrl::TmdbTv(leading_id(seg)?))),
            ["movie", seg, ..] => Ok(Some(ParsedUrl::TmdbMovie(leading_id(seg)?))),
            _ => Err(MetadataError::InvalidInput),
        },
        "myanimelist.net" => match segments.as_slice() {
            ["anime", seg, ..] => Ok(Some(ParsedUrl::Mal(leading_id(seg)?))),
            _ => Err(MetadataError::InvalidInput),
        },
        "anilist.co" => match segments.as_slice() {
            ["anime", seg, ..] => Ok(Some(ParsedUrl::Anilist(leading_id(seg)?))),
            _ => Err(MetadataError::InvalidInput),
        },
        "tvmaze.com" => match segments.as_slice() {
            ["shows", seg, ..] => Ok(Some(ParsedUrl::Tvmaze(leading_id(seg)?))),
            _ => Err(MetadataError::InvalidInput),
        },
        _ => Ok(None),
    }
}

fn validate_imdb_arg(raw: &str) -> Result<String> {
    let id = raw.trim();
    if !valid_imdb(id) {
        return Err(MetadataError::InvalidInput);
    }
    Ok(id.to_owned())
}

pub(super) fn parse_tv_query(raw: &str) -> Result<TvLookupQuery> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(MetadataError::InvalidInput);
    }
    if let Some(parsed) = parse_catalog_url(trimmed)? {
        return match parsed {
            ParsedUrl::TvdbId(id) => Ok(TvLookupQuery::Tvdb(id)),
            ParsedUrl::TvdbSlug(slug) => Ok(TvLookupQuery::TvdbSlug(slug)),
            ParsedUrl::Imdb(id) => Ok(TvLookupQuery::Imdb(id)),
            ParsedUrl::TmdbTv(id) => Ok(TvLookupQuery::Tmdb(id)),
            ParsedUrl::Mal(id) => Ok(TvLookupQuery::Mal(id)),
            ParsedUrl::Anilist(id) => Ok(TvLookupQuery::Anilist(id)),
            ParsedUrl::Tvmaze(id) => Ok(TvLookupQuery::Tvmaze(id)),
            ParsedUrl::TmdbMovie(_) => Err(MetadataError::InvalidInput),
        };
    }
    if trimmed.len() > MAX_PLAIN_QUERY_BYTES {
        return Err(MetadataError::InvalidInput);
    }
    if let Some((prefix, rest)) = trimmed.split_once(':') {
        match prefix.trim().to_ascii_lowercase().as_str() {
            "tvdb" | "tvdbid" => return Ok(TvLookupQuery::Tvdb(parse_id(rest)?)),
            "imdb" | "imdbid" => return Ok(TvLookupQuery::Imdb(validate_imdb_arg(rest)?)),
            "tmdb" | "tmdbid" => return Ok(TvLookupQuery::Tmdb(parse_id(rest)?)),
            "mal" | "malid" => return Ok(TvLookupQuery::Mal(parse_id(rest)?)),
            "anilist" | "anilistid" => return Ok(TvLookupQuery::Anilist(parse_id(rest)?)),
            "tvmaze" | "tvmazeid" => return Ok(TvLookupQuery::Tvmaze(parse_id(rest)?)),
            _ => {}
        }
    }
    Ok(TvLookupQuery::Text(trimmed.to_owned()))
}

pub(super) fn parse_movie_query(raw: &str) -> Result<MovieLookupQuery> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(MetadataError::InvalidInput);
    }
    if let Some(parsed) = parse_catalog_url(trimmed)? {
        return match parsed {
            ParsedUrl::TmdbMovie(id) => Ok(MovieLookupQuery::Tmdb(id)),
            ParsedUrl::Imdb(id) => Ok(MovieLookupQuery::Imdb(id)),
            ParsedUrl::TvdbId(_)
            | ParsedUrl::TvdbSlug(_)
            | ParsedUrl::TmdbTv(_)
            | ParsedUrl::Mal(_)
            | ParsedUrl::Anilist(_)
            | ParsedUrl::Tvmaze(_) => Err(MetadataError::InvalidInput),
        };
    }
    if trimmed.len() > MAX_PLAIN_QUERY_BYTES {
        return Err(MetadataError::InvalidInput);
    }
    if let Some((prefix, rest)) = trimmed.split_once(':') {
        match prefix.trim().to_ascii_lowercase().as_str() {
            "tmdb" | "tmdbid" => return Ok(MovieLookupQuery::Tmdb(parse_id(rest)?)),
            "imdb" | "imdbid" => return Ok(MovieLookupQuery::Imdb(validate_imdb_arg(rest)?)),
            "tvdb" | "tvdbid" | "mal" | "malid" | "anilist" | "anilistid" | "tvmaze"
            | "tvmazeid" => {
                return Err(MetadataError::InvalidInput);
            }
            _ => {}
        }
    }
    Ok(MovieLookupQuery::Text(trimmed.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tv_prefixes_and_urls() {
        assert_eq!(
            parse_tv_query("tvdb:101").unwrap(),
            TvLookupQuery::Tvdb(101)
        );
        assert_eq!(
            parse_tv_query("TVDBID: 42 ").unwrap(),
            TvLookupQuery::Tvdb(42)
        );
        assert_eq!(
            parse_tv_query("imdb:tt1234567").unwrap(),
            TvLookupQuery::Imdb("tt1234567".into())
        );
        assert_eq!(
            parse_tv_query("tmdb:1396").unwrap(),
            TvLookupQuery::Tmdb(1396)
        );
        assert_eq!(
            parse_tv_query("mal:5114").unwrap(),
            TvLookupQuery::Mal(5114)
        );
        assert_eq!(
            parse_tv_query("anilist:5114").unwrap(),
            TvLookupQuery::Anilist(5114)
        );
        assert_eq!(
            parse_tv_query("tvmaze:169").unwrap(),
            TvLookupQuery::Tvmaze(169)
        );
        assert_eq!(
            parse_tv_query("https://www.thetvdb.com/dereferrer/series/81189").unwrap(),
            TvLookupQuery::Tvdb(81189)
        );
        assert_eq!(
            parse_tv_query("https://thetvdb.com/?tab=series&id=81189").unwrap(),
            TvLookupQuery::Tvdb(81189)
        );
        assert_eq!(
            parse_tv_query("https://thetvdb.com/series/breaking-bad").unwrap(),
            TvLookupQuery::TvdbSlug("breaking bad".into())
        );
        assert_eq!(
            parse_tv_query("https://www.imdb.com/title/tt0903747/?ref_=nv_sr_srsg_0").unwrap(),
            TvLookupQuery::Imdb("tt0903747".into())
        );
        assert_eq!(
            parse_tv_query("https://www.themoviedb.org/tv/1396-breaking-bad").unwrap(),
            TvLookupQuery::Tmdb(1396)
        );
        assert_eq!(
            parse_tv_query("Star Trek: Strange New Worlds").unwrap(),
            TvLookupQuery::Text("Star Trek: Strange New Worlds".into())
        );
        for bad in [
            "tvdb:0",
            "tvdb:../1",
            "imdb:bad",
            "tmdb:0",
            "mal:abc",
            "anilist:-5",
            "tvmaze:0",
            "https://www.themoviedb.org/movie/603-the-matrix",
            "https://www.imdb.com/title/invalid/",
        ] {
            assert!(parse_tv_query(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_movie_prefixes_and_urls() {
        assert_eq!(
            parse_movie_query("tmdb:603").unwrap(),
            MovieLookupQuery::Tmdb(603)
        );
        assert_eq!(
            parse_movie_query("imdb:tt0133093").unwrap(),
            MovieLookupQuery::Imdb("tt0133093".into())
        );
        assert_eq!(
            parse_movie_query("https://www.themoviedb.org/movie/603-the-matrix").unwrap(),
            MovieLookupQuery::Tmdb(603)
        );
        assert_eq!(
            parse_movie_query("https://m.imdb.com/title/tt0133093/").unwrap(),
            MovieLookupQuery::Imdb("tt0133093".into())
        );
        assert_eq!(
            parse_movie_query("A & B + C: Test").unwrap(),
            MovieLookupQuery::Text("A & B + C: Test".into())
        );
        for bad in [
            "tvdb:101",
            "mal:101",
            "anilist:101",
            "tvmaze:101",
            "https://www.thetvdb.com/series/81189",
            "https://www.themoviedb.org/tv/1396-breaking-bad",
            "imdb:tt0000000",
        ] {
            assert!(parse_movie_query(bad).is_err(), "{bad}");
        }
    }
}

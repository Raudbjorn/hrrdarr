use super::*;

pub(super) const CHOICES: &[&str] = &["none", "imdb", "tmdb", "tvdb", "trakt", "tvmaze"];

pub(super) fn fields(mut fields: Vec<Field>, primary: bool) -> Vec<Field> {
    fields.extend([
        Field::boolean("include_imdb", "IMDb link", false),
        Field::boolean("include_tmdb", "TMDb link (movies)", primary),
        Field::boolean("include_tvdb", "TVDb link (TV)", primary),
        Field::boolean("include_trakt", "Trakt link", false),
        Field::boolean("include_tvmaze", "TVMaze link (TV)", false),
    ]);
    fields
}

pub(super) fn owner(m: &Message) -> &Value {
    &m.json[if m.domain == MediaDomain::Tv {
        "series"
    } else {
        "movie"
    }]
}

pub(in crate::notifications::catalog) fn image<'a>(m: &'a Message, kind: &str) -> Option<&'a str> {
    owner(m)["images"]
        .as_array()?
        .iter()
        .find(|v| v["coverType"] == kind)?["remoteUrl"]
        .as_str()
}

pub(super) struct Link {
    pub label: &'static str,
    pub url: String,
}

pub(super) fn links(m: &Message, c: Option<&Config>) -> Vec<Link> {
    let v = owner(m);
    let enabled = |name| c.is_none_or(|c| c.bool(name));
    let mut out = Vec::new();
    if enabled("include_imdb")
        && let Some(id) = v["imdbId"].as_str()
        && id
            .strip_prefix("tt")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        out.push(Link {
            label: "IMDb",
            url: format!("https://www.imdb.com/title/{id}/"),
        });
    }
    let tv = m.domain == MediaDomain::Tv;
    if let Some(id) = v[if tv { "tvdbId" } else { "tmdbId" }]
        .as_u64()
        .filter(|id| *id > 0)
    {
        if tv && enabled("include_tvdb") {
            out.push(Link {
                label: "TVDb",
                url: format!("https://thetvdb.com/dereferrer/series/{id}"),
            });
        } else if !tv && enabled("include_tmdb") {
            out.push(Link {
                label: "TMDb",
                url: format!("https://www.themoviedb.org/movie/{id}"),
            });
        }
        if enabled("include_trakt") {
            let (source, kind) = if tv {
                ("tvdb", "show")
            } else {
                ("tmdb", "movie")
            };
            out.push(Link {
                label: "Trakt",
                url: format!("https://trakt.tv/search/{source}/{id}?id_type={kind}"),
            });
        }
    }
    if tv
        && enabled("include_tvmaze")
        && let Some(id) = v["tvMazeId"].as_u64().filter(|id| *id > 0)
    {
        out.push(Link {
            label: "TVMaze",
            url: format!("https://www.tvmaze.com/shows/{id}"),
        });
    }
    out
}

// The generic movie summary already appends IMDb. Rich destinations control their own links.
pub(super) fn summary(m: &Message) -> &str {
    if let Some((text, url)) = m.text.rsplit_once(" https://www.imdb.com/title/")
        && url.ends_with('/')
        && url.strip_suffix('/') == owner(m)["imdbId"].as_str()
    {
        return text;
    }
    &m.text
}

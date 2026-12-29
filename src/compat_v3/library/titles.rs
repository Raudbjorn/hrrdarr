//! Title forms and catalog facts that clients sort, link and filter by.
use super::*;
use crate::metadata::LookupFacts;

/// Lower-case a title and replace accented Latin letters with their plain form.
fn fold(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    for c in title.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => out.push('a'),
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
            'ď' | 'đ' | 'ð' => out.push('d'),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => out.push('e'),
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => out.push('g'),
            'ĥ' | 'ħ' => out.push('h'),
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => out.push('i'),
            'ĵ' => out.push('j'),
            'ķ' => out.push('k'),
            'ĺ' | 'ļ' | 'ľ' | 'ł' => out.push('l'),
            'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => out.push('o'),
            'ŕ' | 'ŗ' | 'ř' => out.push('r'),
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => out.push('s'),
            'ţ' | 'ť' | 'ŧ' | 'ț' => out.push('t'),
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => out.push('u'),
            'ŵ' => out.push('w'),
            'ý' | 'ÿ' | 'ŷ' => out.push('y'),
            'ź' | 'ż' | 'ž' => out.push('z'),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'þ' => out.push_str("th"),
            'ß' => out.push_str("ss"),
            // Lower-casing İ leaves a combining dot behind.
            '\u{300}'..='\u{36f}' => {}
            c => out.push(c),
        }
    }
    out
}

/// The form lists are ordered by: lower case, without a leading article.
fn sort(title: &str) -> String {
    let folded = title.trim().to_lowercase();
    ["the ", "an ", "a "]
        .iter()
        .find_map(|article| folded.strip_prefix(article))
        .map(str::trim_start)
        .filter(|rest| !rest.is_empty())
        .unwrap_or(&folded)
        .to_owned()
}

/// The form titles are compared by: letters and digits, without small words between others.
fn clean(title: &str) -> String {
    let folded = fold(title).replace(['\'', '’'], "");
    let words = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let last = words.len().saturating_sub(1);
    words
        .iter()
        .enumerate()
        .filter(|(i, word)| {
            *i == 0 || *i == last || !matches!(**word, "a" | "an" | "the" | "and" | "or" | "of")
        })
        .map(|(_, word)| *word)
        .collect()
}

/// The form used in web addresses. A title without Latin letters falls back to its catalog id.
fn slug(title: &str, external: Option<i64>) -> String {
    let folded = fold(title).replace(['\'', '’'], "").replace('&', " and ");
    let slug = folded
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        external.map_or(slug, |id| id.to_string())
    } else {
        slug
    }
}

/// Radarr addresses movies by catalog id, Sonarr addresses series by title.
pub(super) fn forms(domain: MediaDomain, title: &str, external: Option<i64>) -> Value {
    let slug = match domain {
        MediaDomain::Tv => slug(title, external),
        MediaDomain::Movies => external.map(|id| id.to_string()).unwrap_or_default(),
    };
    json!({"sortTitle":sort(title),"cleanTitle":clean(title),"titleSlug":slug})
}

/// Catalog facts in the shape both the library and the lookup resources use.
pub(super) fn facts(domain: MediaDomain, facts: &LookupFacts) -> Result<Value> {
    let language = facts
        .original_language
        .map(|id| language(domain, wire_id(id)?))
        .transpose()?;
    let status = facts
        .status
        .as_deref()
        .map(|s| if s == "in_cinemas" { "inCinemas" } else { s });
    let mut out = json!({"status":status,"genres":facts.genres,"originalLanguage":language});
    match domain {
        MediaDomain::Tv => {
            out["ended"] = json!(status == Some("ended"));
            out["network"] = json!(facts.network);
        }
        MediaDomain::Movies => out["studio"] = json!(facts.studio),
    }
    Ok(out)
}

pub(super) fn merge(row: &mut Value, extra: Value) -> Result<()> {
    let (Some(row), Value::Object(extra)) = (row.as_object_mut(), extra) else {
        return Err(unavailable());
    };
    row.extend(extra);
    Ok(())
}

/// Stored facts by library id.
pub(super) async fn stored(
    tx: &Connection,
    domain: MediaDomain,
    ids: Vec<i64>,
) -> Result<BTreeMap<i64, LookupFacts>> {
    let (from, column) = match domain {
        MediaDomain::Tv => (
            "r.id,r.status,r.genres_json,r.original_language,r.network,r.imdb_id FROM series r",
            "r.id",
        ),
        MediaDomain::Movies => (
            "m.id,d.status,d.genres_json,d.original_language,d.studio,d.imdb_id
             FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id",
            "m.id",
        ),
    };
    let (filter, values) = select(column, ids);
    let mut rows = tx
        .query(&format!("SELECT {from} WHERE {filter}"), values)
        .await?;
    let mut out = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        let maker = row.get::<Option<String>>(4)?;
        let (network, studio) = match domain {
            MediaDomain::Tv => (maker, None),
            MediaDomain::Movies => (None, maker),
        };
        out.insert(
            row.get(0)?,
            LookupFacts {
                status: row.get(1)?,
                genres: row
                    .get::<Option<String>>(2)?
                    .and_then(|raw| serde_json::from_str(&raw).ok())
                    .unwrap_or_default(),
                original_language: row.get(3)?,
                network,
                studio,
                imdb_id: row.get(5)?,
                ..Default::default()
            },
        );
    }
    Ok(out)
}

/// Artwork, other names and, for series, the descriptive facts of each title. Clients index
/// `images` and `alternateTitles` without checking for them, so both are always present.
pub(super) async fn described(
    tx: &Connection,
    app: &Application,
    ids: Vec<i64>,
) -> Result<BTreeMap<i64, Value>> {
    let mut out = ids
        .iter()
        .map(|id| (*id, json!({"images":[],"alternateTitles":[]})))
        .collect::<BTreeMap<_, _>>();
    if ids.is_empty() {
        return Ok(out);
    }
    let prefix = app.prefix();
    let (from, owner, column) = if app.is_tv() {
        (
            "series r",
            "a.domain='series' AND a.owner_id=r.tvdb_id",
            "r.id",
        )
    } else {
        (
            "movies m JOIN movie_metadata d ON d.id=m.metadata_id",
            "a.domain='movie' AND a.owner_id=d.tmdb_id",
            "m.id",
        )
    };
    let (filter, values) = select(column, ids.clone());
    // Clients that take covers by position expect the poster first and the backdrop second.
    let mut rows = tx
        .query(
            &format!(
                "SELECT {column},a.cover_type,a.remote_url FROM {from} JOIN artwork_sources a ON {owner}
                 WHERE {filter} ORDER BY {column},
                   CASE a.cover_type WHEN 'poster' THEN 0 WHEN 'fanart' THEN 1 ELSE 2 END,a.cover_type"
            ),
            values,
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let (id, cover, remote): (i64, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        if let Some(images) = out.get_mut(&id).and_then(|v| v["images"].as_array_mut()) {
            images.push(json!({"coverType":cover,"url":format!("{prefix}/MediaCover/{id}/{cover}.jpg"),"remoteUrl":remote}));
        }
    }
    drop(rows);
    let (filter, values) = select(column, ids);
    if app.is_tv() {
        let mut rows = tx
            .query(
                &format!("SELECT r.id,r.overview,r.certification,r.rating,r.tmdb_id FROM series r WHERE {filter}"),
                values,
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let tmdb = row.get::<Option<i64>>(4)?.map(wire_id).transpose()?;
            let facts = json!({"overview":row.get::<Option<String>>(1)?,"certification":row.get::<Option<String>>(2)?,"ratings":{"votes":0,"value":row.get::<Option<f64>>(3)?.unwrap_or(0.0)},"tmdbId":tmdb.unwrap_or(0)});
            if let Some(known) = out.get_mut(&row.get(0)?) {
                merge(known, facts)?;
            }
        }
    } else {
        let mut rows = tx
            .query(
                &format!("SELECT m.id,t.title FROM movies m JOIN movie_alternative_titles t ON t.metadata_id=m.metadata_id WHERE {filter} ORDER BY m.id,t.title"),
                values,
            )
            .await?;
        while let Some(row) = rows.next().await? {
            if let Some(names) = out
                .get_mut(&row.get(0)?)
                .and_then(|v| v["alternateTitles"].as_array_mut())
            {
                names.push(json!({"title":row.get::<String>(1)?,"sourceType":"tmdb"}));
            }
        }
    }
    Ok(out)
}

/// First and last aired instants of the numbered seasons, and the monitored episodes around now.
pub(super) async fn airings(tx: &Connection, ids: Vec<i64>) -> Result<BTreeMap<i64, Value>> {
    let (filter, values) = select("series_id", ids);
    let mut rows = tx
        .query(
            &format!(
                "SELECT series_id,min(CASE WHEN season>0 THEN air_date_utc END),
                   max(CASE WHEN season>0 AND aired THEN air_date_utc END),
                   max(CASE WHEN monitored=1 AND aired THEN air_date_utc END),
                   min(CASE WHEN monitored=1 AND NOT aired THEN air_date_utc END)
                 FROM (SELECT series_id,season,monitored,air_date_utc,
                         julianday(air_date_utc)<=julianday('now') AS aired
                       FROM episodes WHERE air_date_utc IS NOT NULL AND {filter})
                 GROUP BY series_id"
            ),
            values,
        )
        .await?;
    let mut out = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        let at = |i| Ok::<_, Failure>(instant(row.get::<Option<String>>(i)?));
        out.insert(
            row.get(0)?,
            json!({"firstAired":at(1)?,"lastAired":at(2)?,"previousAiring":at(3)?,"nextAiring":at(4)?}),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_forms_match_what_clients_link_and_sort_by() {
        for (title, sorted, cleaned, slugged) in [
            ("The Wire", "wire", "thewire", "the-wire"),
            (
                "Game of Thrones",
                "game of thrones",
                "gamethrones",
                "game-of-thrones",
            ),
            ("Law & Order", "law & order", "laworder", "law-and-order"),
            (
                "Grey's Anatomy",
                "grey's anatomy",
                "greysanatomy",
                "greys-anatomy",
            ),
            ("Ófærð", "ófærð", "ofaerd", "ofaerd"),
            ("A", "a", "a", "a"),
            ("ドラマ", "ドラマ", "ドラマ", "77"),
        ] {
            let forms = forms(MediaDomain::Tv, title, Some(77));
            assert_eq!(forms["sortTitle"], sorted);
            assert_eq!(forms["cleanTitle"], cleaned);
            assert_eq!(forms["titleSlug"], slugged);
        }
        assert_eq!(
            forms(MediaDomain::Movies, "The Film", Some(77))["titleSlug"],
            "77"
        );
    }
}

use super::*;

pub(super) fn episodes(env: &mut Vec<(String, String)>, eps: &[Episode], release: bool) {
    let key = if release {
        "sonarr_release"
    } else {
        "sonarr_episodefile"
    };
    let join = |field: fn(&Episode) -> &Option<String>, sep: &str| {
        eps.iter()
            .map(|e| field(e).as_deref().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(sep)
    };
    env.push((
        format!("{key}_episodeairdatesutc"),
        join(|e| &e.air_date_utc, ","),
    ));
    env.push((format!("{key}_finaletypes"), join(|e| &e.finale, "|")));
    // A single execve environment value must fit under Linux's 128 KiB limit.
    if eps
        .iter()
        .map(|e| e.overview.as_ref().map_or(0, String::len) + 1)
        .sum::<usize>()
        < 120 * 1024
    {
        env.push((
            format!("{key}_episodeoverviews"),
            join(|e| &e.overview, "|"),
        ));
    }
    if release {
        env.push((
            "sonarr_release_absoluteepisodenumbers".into(),
            eps.iter()
                .map(|e| e.absolute.map(|n| n.to_string()).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(","),
        ));
    } else {
        env.push((
            "sonarr_episodefile_episodeairdates".into(),
            join(|e| &e.air_date, ","),
        ));
    }
}
use crate::{
    custom_formats as formats,
    search::parser::{self, Numbering},
};

pub(super) fn release_type(title: &str) -> &'static str {
    match parser::parse(title, true).ok().and_then(|p| p.numbering) {
        Some(
            Numbering::Season { .. }
            | Numbering::PartialSeason { .. }
            | Numbering::MultiSeason { .. },
        ) => "SeasonPack",
        Some(Numbering::Episodes { episodes, .. }) if episodes.len() > 1 => "MultiEpisode",
        Some(Numbering::Absolute { episodes, .. }) if episodes.len() > 1 => "MultiEpisode",
        Some(_) => "SingleEpisode",
        None => "Unknown",
    }
}

pub(super) async fn custom_formats(
    c: &Connection,
    domain: MediaDomain,
    owner: i64,
    title: &str,
    size: Option<u64>,
) -> Result<(String, String), BuildError> {
    let tv = domain == MediaDomain::Tv;
    let Ok(parsed) = parser::parse(title, tv) else {
        return Ok((String::new(), "0".into()));
    };
    let catalog = formats::catalog(c, domain)
        .await
        .map_err(|_| BuildError::Storage)?;
    if catalog.is_empty() {
        return Ok((String::new(), "0".into()));
    }
    let sql = if tv {
        "SELECT l.quality_profile_id,s.original_language FROM series s LEFT JOIN library_settings l ON l.series_id=s.id WHERE s.id=?"
    } else {
        "SELECT l.quality_profile_id,d.original_language FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id LEFT JOIN library_settings l ON l.movie_id=m.id WHERE m.id=?"
    };
    let (profile, language) = match c.query(sql, [owner]).await?.next().await? {
        Some(row) => (row.get::<Option<i64>>(0)?, row.get::<Option<i64>>(1)?),
        None => (None, None),
    };
    let scores = match profile {
        Some(id) => crate::quality_profiles::fetch(c, crate::search::domain(domain), id)
            .await
            .map_err(|_| BuildError::Storage)?
            .policy
            .map(|p| p.format_items)
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let mut evidence = formats::parsed(title, &parsed, tv, size);
    formats::populate_quality(c, &mut evidence, parsed.quality_name.as_deref(), tv)
        .await
        .map_err(|_| BuildError::Storage)?;
    if !tv || evidence.languages.is_none() {
        formats::assume_original(&mut evidence.languages, language);
    }
    let result = formats::score(&catalog, domain, evidence, language, scores, false)
        .await
        .map_err(|_| BuildError::Storage)?;
    let names = catalog
        .iter()
        .filter(|f| result.format_ids.contains(&f.id))
        .map(|f| f.definition.name.as_str())
        .collect::<Vec<_>>()
        .join("|");
    Ok((names, result.score.to_string()))
}

pub(super) async fn file_delete(
    c: &Connection,
    env: &mut Vec<(String, String)>,
    domain: MediaDomain,
    payload: &Value,
    path: &str,
    owner: i64,
) -> Result<(), BuildError> {
    let tv = domain == MediaDomain::Tv;
    let key = if tv {
        "sonarr_episodefile"
    } else {
        "radarr_moviefile"
    };
    let facts = &payload["facts"];
    let stem = std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let scene = facts["sceneName"].as_str().unwrap_or(stem);
    let parsed = parser::parse(scene, tv).ok();
    let version = i(facts, "qualityVersion")
        .or_else(|| parsed.as_ref()?.revision.as_ref().map(|r| r.version))
        .unwrap_or(1);
    for (name, value) in [
        (
            "quality",
            s(facts, "quality")
                .or_else(|| parsed?.quality_name)
                .unwrap_or_default(),
        ),
        ("qualityversion", version.to_string()),
        (
            "releasegroup",
            s(facts, "releaseGroup")
                .or_else(|| parser::release_group(scene, tv).map(str::to_owned))
                .unwrap_or_default(),
        ),
        ("scenename", s(facts, "sceneName").unwrap_or_default()),
    ] {
        env.push((format!("{key}_{name}"), value));
    }
    if !tv {
        let mut size = i(facts, "size").or_else(|| i(payload, "size"));
        if size.is_none() && payload["reason"] == "Manual" {
            if let Some(row)=c.query("SELECT source_size FROM file_deletions WHERE media_type='movies' AND owner_id=? AND file_id=? AND path=? AND phase IN ('committed','complete') ORDER BY created_at DESC LIMIT 1", params![owner,i(payload,"movie_file_id"),path]).await?.next().await? {
                size=row.get(0)?;
            }
        }
        env.push((
            "radarr_moviefile_size".into(),
            size.map(|n| n.to_string()).unwrap_or_default(),
        ));
    }
    Ok(())
}

pub(super) async fn rename(
    c: &Connection,
    env: &mut Vec<(String, String)>,
    domain: MediaDomain,
    owner: i64,
    root: &str,
    payload: &Value,
) -> Result<(), BuildError> {
    let key = if domain == MediaDomain::Tv {
        "sonarr_episodefile"
    } else {
        "radarr_moviefile"
    };
    let mut rows = c.query("SELECT n.value,o.value,(SELECT file_id FROM rename_events WHERE media_type=?2 AND coalesce(series_id,movie_id)=?3 AND old_path=o.value AND new_path=n.value ORDER BY occurred_at DESC LIMIT 1) FROM json_each(?1,'$.paths') n JOIN json_each(?1,'$.previous_paths') o USING(key) ORDER BY n.key",params![payload.to_string(),crate::search::domain(domain),owner]).await?;
    let (mut ids, mut current, mut previous) = (Vec::new(), Vec::new(), Vec::new());
    while let Some(row) = rows.next().await? {
        current.push(relative(&row.get::<String>(0)?, root));
        previous.push(relative(&row.get::<String>(1)?, root));
        ids.push(
            row.get::<Option<i64>>(2)?
                .map(|n| n.to_string())
                .unwrap_or_default(),
        );
    }
    for (name, value) in [
        ("ids", ids.join(",")),
        ("relativepaths", current.join("|")),
        ("previousrelativepaths", previous.join("|")),
    ] {
        env.push((format!("{key}_{name}"), value));
    }
    Ok(())
}

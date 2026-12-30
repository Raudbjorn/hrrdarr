use super::*;
use crate::{
    commands::rss,
    providers::{indexer, qbittorrent},
    qualities::Definition,
};

// Tracker URLs are private by default. Only recognize numeric detail pages,
// never arbitrary paths, signed queries, userinfo, or the download locator.
fn detail<'a>(raw: Option<&'a str>, download: &str) -> Option<&'a str> {
    let raw = raw?;
    let url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some_and(|f| f != "comments")
        || url.as_str() != raw
        || url::Url::parse(download)
            .is_ok_and(|d| d.origin() == url.origin() && d.path() == url.path())
    {
        return None;
    }
    let id = match (url.path(), url.query()) {
        ("/details.php" | "/comments.php", Some(q)) => q.strip_prefix("id=")?,
        (path, None) => {
            let (prefix, id) = path.rsplit_once('/')?;
            if !matches!(
                prefix,
                "/details" | "/comments" | "/torrents" | "/view" | "/torrent"
            ) {
                return None;
            }
            id
        }
        _ => return None,
    };
    id.parse::<u64>().ok().map(|_| raw)
}

fn imdb(value: Option<&str>) -> u32 {
    value
        .and_then(|s| s.trim_start_matches("tt").parse().ok())
        .unwrap_or_default()
}

fn evidence(row: &mut Value, release: indexer::Release) {
    let facts = release.facts;
    if let indexer::ReleaseIdentifiers::Movie { tmdb_id, imdb_id } = facts.identifiers {
        if let Some(id) = tmdb_id {
            row["tmdbId"] = json!(id);
        }
        if imdb_id.is_some() {
            row["imdbId"] = json!(imdb(imdb_id.as_deref()));
        }
    }
    row["infoUrl"] = json!(detail(facts.info_url.as_deref(), &release.download_url));
    row["commentUrl"] = json!(detail(facts.comments_url.as_deref(), &release.download_url));
    if let Some(torrent) = facts.torrent {
        let hash = torrent
            .info_hash
            .as_deref()
            .and_then(|s| qbittorrent::hash(s).ok())
            .or_else(|| {
                qbittorrent::magnet_hashes(torrent.magnet_url.as_deref()?)
                    .ok()?
                    .into_iter()
                    .next()
            });
        if hash.is_some() {
            row["infoHash"] = json!(hash);
        }
    }
}

pub(super) async fn describe(
    c: &libsql::Connection,
    client: Option<&RefreshClient>,
    command: Option<&search::SearchCommand>,
    qualities: &[Definition],
    offers: &mut [Value],
    start: usize,
) -> Result<()> {
    if offers.is_empty() {
        return Ok(());
    }
    let mut keys = Vec::with_capacity(offers.len());
    for (index, offer) in offers.iter_mut().enumerate() {
        let parsed = offer["title"]
            .as_str()
            .and_then(|s| crate::search::parser::parse(s, false).ok());
        let name = parsed.as_ref().and_then(|p| p.quality_name.as_deref());
        let definition = qualities.iter().find(|d| {
            Some(d.quality.id) == offer["quality"]["quality"]["id"].as_i64()
                || name.is_some_and(|n| d.quality.name.eq_ignore_ascii_case(n))
        });
        offer["quality"]["quality"] = definition.map_or_else(
            || json!({"id":0,"name":"Unknown","source":"unknown","resolution":0}),
            |d| json!(d.quality),
        );
        if let Some(rev) = parsed.as_ref().and_then(|p| p.revision.as_ref()) {
            offer["quality"]["revision"] =
                json!({"version":rev.version,"real":rev.real,"isRepack":rev.is_repack});
        }
        offer["movieTitles"] = json!(parsed.iter().map(|p| &p.title).collect::<Vec<_>>());
        offer["movieRequested"] = json!(command.is_some());
        offer["releaseWeight"] = json!(start + index);
        for field in ["history", "infoHash", "infoUrl", "commentUrl"] {
            offer[field] = Value::Null;
        }
        keys.push(json!([
            offer["guid"],
            offer["movieId"],
            offer["quality"]["quality"]["id"]
        ]));
    }
    // One bounded lookup per page. An RSS receipt can outlive its sealed payload.
    let mut rows = c.query("WITH page AS (SELECT key AS n,value->>0 AS guid,value->>1 AS movie,value->>2 AS quality FROM json_each(?1))
        SELECT page.n,d.tmdb_id,d.imdb_id,CASE WHEN ?2 IS NULL THEN r.private_payload ELSE s.private_payload END,
            r.media_type,r.indexer_id,r.indexer_revision,r.client_id,r.client_revision,r.selection_kind,
            r.observed_hash,strftime('%Y-%m-%dT%H:%M:%SZ',r.updated_at,'unixepoch'),strftime('%Y-%m-%dT%H:%M:%SZ',f.failed_at,'unixepoch'),
            (SELECT count(DISTINCT coalesce(-i.group_id,i.quality_id)) FROM quality_profile_items i
             WHERE i.profile_id=q.profile_id AND i.position<q.position AND (q.group_id IS NULL OR i.group_id IS NOT q.group_id))
        FROM page LEFT JOIN movies m ON m.id=page.movie LEFT JOIN movie_metadata d ON d.id=m.metadata_id
        LEFT JOIN library_settings l ON l.movie_id=m.id LEFT JOIN quality_profile_items q ON q.profile_id=l.quality_profile_id AND q.quality_id=page.quality
        LEFT JOIN search_results s ON s.id=page.guid AND s.command_id=?2
        LEFT JOIN rss_candidates r ON r.id=CASE WHEN ?2 IS NULL THEN page.guid ELSE s.selected_candidate_id END AND r.media_type='movies'
        LEFT JOIN download_failures f ON f.candidate_id=r.id",params![json!(keys).to_string(),command.map(|cmd|cmd.id.to_string())]).await?;
    while let Some(data) = rows.next().await? {
        let row = &mut offers[data.get::<i64>(0)? as usize];
        row["tmdbId"] = json!(data.get::<Option<i64>>(1)?.unwrap_or_default());
        row["imdbId"] = json!(imdb(data.get::<Option<String>>(2)?.as_deref()));
        let revision = &row["quality"]["revision"];
        row["qualityWeight"] = json!(
            data.get::<i64>(13)? * 100
                + revision["real"].as_i64().unwrap_or_default() * 10
                + revision["version"].as_i64().unwrap_or(1)
        );
        if let Some(hash) = data.get::<Option<String>>(10)? {
            if row["protocol"] == "torrent" {
                row["infoHash"] = json!(qbittorrent::hash(&hash).ok());
            }
            row["history"] =
                json!({"grabbed":data.get::<String>(11)?,"failed":data.get::<Option<String>>(12)?});
        }
        if let Some(client) = client
            && let Some(payload) = data.get::<Option<Vec<u8>>>(3)?
        {
            let guid = Uuid::parse_str(row["guid"].as_str().ok_or_else(unavailable)?)
                .map_err(|_| unavailable())?;
            let context = if let Some(command) = command {
                search::envelope(guid, command)
            } else {
                rss::payload_context(guid, rss::target_row(&data, 4, 9).map_err(command_error)?)
            };
            let mut bytes = client
                .open_release(&context, &payload)
                .map_err(|_| unavailable())?;
            let release = indexer::decode_private(&bytes);
            bytes.fill(0);
            evidence(row, release.map_err(|_| unavailable())?);
        }
    }
    Ok(())
}

//! Capture before another upgrade can reuse a movie file ID or retire an episode file.
use super::*;

const EVENT_BYTES: usize = 16 * 1024;

pub(crate) async fn capture(c: &Connection, operation: &str) -> Result<(), libsql::Error> {
    // The import_history trigger runs in this transaction. No subscriber means no event.
    let Some(event) = c
        .query(
            "SELECT sequence,payload_json,scope FROM notification_events
        WHERE sequence=(SELECT max(sequence) FROM notification_events) AND kind='import' AND fanned_out=0 AND json_extract(payload_json,'$.operation_id')=?
        ORDER BY sequence DESC LIMIT 1",
            [operation],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(());
    };
    let scope: String = event.get(2)?;
    let details=c.query(
        "SELECT json_object('quality',q.name,'qualityVersion',json_extract(m.revision_json,'$.version'),
           'releaseGroup',m.release_group,'sceneName',coalesce(r.title,m.original_release_title),
           'indexerFlags',m.indexer_flags,'downloadClient',p.name,'downloadClientType',p.implementation,
           'downloadId',r.observed_hash,'imdbId',s.imdb_id,'tmdbId',s.tmdb_id,'type',l.series_type),
           m.media_info_json
         FROM import_history h
         JOIN file_metadata m ON m.media_type=?2 AND (m.episode_file_id=h.episode_file_id OR m.movie_file_id=h.movie_file_id)
         LEFT JOIN quality_definitions q ON q.media_type=m.media_type AND q.quality_id=m.quality_id
         LEFT JOIN rss_candidate_imports a ON a.operation_id=h.operation_id
         LEFT JOIN scan_import_facts f ON f.operation_id=h.operation_id
         LEFT JOIN downloaded_scan_commands d ON d.id=f.command_id
         LEFT JOIN rss_candidates r ON r.id=coalesce(a.candidate_id,d.candidate_id) AND r.media_type=m.media_type
         LEFT JOIN providers p ON p.id=r.client_id
         LEFT JOIN episodes e ON e.id=h.episode_id
         LEFT JOIN series s ON s.id=e.series_id
         LEFT JOIN library_settings l ON l.series_id=s.id
         WHERE h.operation_id=?1",params![operation,scope.clone()]).await?.next().await?;
    let Some(row) = details else { return Ok(()) };
    let mut payload: Value = serde_json::from_str(&event.get::<String>(1)?)
        .map_err(|_| libsql::Error::InvalidColumnType)?;
    let mut facts: Value = serde_json::from_str(&row.get::<String>(0)?)
        .map_err(|_| libsql::Error::InvalidColumnType)?;
    if let Some(raw) = row.get::<Option<String>>(1)?
        && let Ok(info) = serde_json::from_str::<Value>(&raw)
    {
        for (key, wire) in [
            ("video_codec", "videoCodec"),
            ("audio_codec", "audioCodec"),
            ("audio_channels", "audioChannels"),
            ("resolution", "resolution"),
            ("video_bit_depth", "videoBitDepth"),
            ("audio_languages", "audioLanguages"),
            ("subtitles", "subtitles"),
            ("run_time", "runTime"),
        ] {
            if info[key].is_string() || info[key].is_number() {
                facts["mediaInfo"][wire] = info[key].clone();
            }
        }
    }
    payload["facts"] = facts;
    // Optional detail must never push a valid import over the 16 KiB outbox limit.
    if payload.to_string().len() > EVENT_BYTES {
        payload["facts"]["mediaInfo"] = Value::Null;
    }
    if payload.to_string().len() > EVENT_BYTES {
        return Ok(());
    }
    if i(&payload, "is_upgrade") == Some(1) {
        let mut rows=c.query(
            "SELECT json_object('id',json_extract(old,'$.file_id'),'path',json_extract(old,'$.path'),
              'size',json_extract(old,'$.metadata.size'),'quality',q.name,
              'qualityVersion',json_extract(json_extract(old,'$.metadata.revision_json'),'$.version'),
              'releaseGroup',json_extract(old,'$.metadata.release_group'),'sceneName',json_extract(old,'$.metadata.original_release_title'))
             FROM (SELECT old_file_json old FROM rss_candidate_imports WHERE operation_id=?1 AND old_file_json IS NOT NULL
                   UNION ALL SELECT old_file_json FROM scan_import_replacements WHERE operation_id=?1)
             LEFT JOIN quality_definitions q ON q.media_type=?2 AND q.quality_id=json_extract(old,'$.metadata.quality_id')
             WHERE ?2='movies' OR NOT EXISTS(SELECT 1 FROM episodes WHERE episode_file_id=json_extract(old,'$.file_id'))
             ORDER BY json_extract(old,'$.file_id') LIMIT 101",params![operation,scope]).await?;
        let mut deleted = Vec::new();
        let mut bytes = payload.to_string().len() + 64;
        while let Some(old) = rows.next().await? {
            let raw: String = old.get(0)?;
            bytes += raw.len() + 1;
            if bytes > EVENT_BYTES || deleted.len() == 100 {
                payload["facts"]["deletedFilesTruncated"] = json!(true);
                break;
            }
            deleted.push(
                serde_json::from_str::<Value>(&raw)
                    .map_err(|_| libsql::Error::InvalidColumnType)?,
            );
        }
        payload["facts"]["deletedFiles"] = json!(deleted);
    }
    let encoded = payload.to_string();
    if encoded.len() <= EVENT_BYTES {
        c.execute(
            "UPDATE notification_events SET payload_json=? WHERE sequence=?",
            params![encoded, event.get::<i64>(0)?],
        )
        .await?;
    }
    Ok(())
}

pub(super) fn enrich(
    body: &mut Value,
    env: &mut Vec<(String, String)>,
    domain: MediaDomain,
    payload: &Value,
) {
    let facts = &payload["facts"];
    if !facts.is_object() {
        return;
    }
    let p = prefix(domain);
    let (file, key) = if domain == MediaDomain::Tv {
        ("episodeFile", "episodefile")
    } else {
        ("movieFile", "moviefile")
    };
    for (field, suffix) in [
        ("quality", "quality"),
        ("qualityVersion", "qualityversion"),
        ("releaseGroup", "releasegroup"),
        ("sceneName", "scenename"),
        ("indexerFlags", "indexerflags"),
    ] {
        let value = &facts[field];
        if !value.is_null() {
            body[file][field] = value.clone();
            env.push((
                format!("{p}_{key}_{suffix}"),
                value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string()),
            ));
        }
    }
    if let Some(info) = facts["mediaInfo"].as_object() {
        body[file]["mediaInfo"] = facts["mediaInfo"].clone();
        for (name, v) in info {
            env.push((
                format!("{p}_{key}_mediainfo_{}", name.to_ascii_lowercase()),
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string()),
            ));
        }
    }
    for (field, suffix) in [
        ("downloadClient", "client"),
        ("downloadClientType", "client_type"),
        ("downloadId", "id"),
    ] {
        if let Some(value) = s(facts, field) {
            body[field] = json!(value);
            env.push((format!("{p}_download_{suffix}"), value));
        }
    }
    if domain == MediaDomain::Tv {
        for field in ["imdbId", "tmdbId", "type"] {
            if !facts[field].is_null() {
                body["series"][field] = facts[field].clone();
                env.push((
                    format!("sonarr_series_{}", field.to_ascii_lowercase()),
                    s(facts, field).unwrap_or_else(|| facts[field].to_string()),
                ));
            }
        }
    }
    if let Some(deleted) = facts["deletedFiles"].as_array() {
        body["deletedFiles"] = json!(deleted);
        env.push((format!("{p}_deleted{key}_count"), deleted.len().to_string()));
        if facts["deletedFilesTruncated"] == true {
            body["deletedFilesTruncated"] = json!(true);
        }
        for (field, suffix) in [("id", "ids"), ("path", "paths"), ("quality", "qualities")] {
            let values = deleted
                .iter()
                .map(|old| match &old[field] {
                    Value::Null => String::new(),
                    Value::String(v) => v.clone(),
                    v => v.to_string(),
                })
                .collect::<Vec<_>>();
            env.push((format!("{p}_deleted{key}_{suffix}"), values.join("|")));
        }
    }
}

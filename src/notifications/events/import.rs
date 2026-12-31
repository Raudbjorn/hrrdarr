//! Capture before another upgrade can reuse a movie file ID or retire an episode file.
use super::*;

const EVENT_BYTES: usize = 16 * 1024;

pub(crate) async fn capture(c: &Connection, operation: &str) -> Result<(), libsql::Error> {
    enrich_import_event(c, operation).await?;
    // Non-scan TV imports (direct, manual, tracked single-file) have no scan settlement
    // boundary, so emit their grouped TV import_complete event in the same transaction
    // even when subscribers listen only to `on_import_complete` (not per-file `on_import`).
    super::completion::record_tv_import_complete(c, &[operation]).await?;
    Ok(())
}

async fn enrich_import_event(c: &Connection, operation: &str) -> Result<(), libsql::Error> {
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
           m.media_info_json,strftime('%Y-%m-%dT%H:%M:%SZ',h.imported_at)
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
    facts["dateAdded"] = json!(row.get::<Option<String>>(2)?);
    facts["mediaInfo"] = media_info(row.get(1)?);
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
              'dateAdded',json_extract(old,'$.metadata.date_added'),'recycleBinPath',json_extract(old,'$.recycle_bin_path'),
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

pub(super) fn media_info(raw: Option<String>) -> Value {
    let Some(info) = raw.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) else {
        return Value::Null;
    };
    let mut result = Value::Null;
    for (key, wire) in [
        ("video_codec", "videoCodec"),
        ("audio_codec", "audioCodec"),
        ("audio_format", "audioFormat"),
        ("audio_channels", "audioChannels"),
        ("resolution", "resolution"),
        ("scan_type", "scanType"),
        ("video_dynamic_range_type", "videoDynamicRangeType"),
        ("video_bit_depth", "videoBitDepth"),
        ("audio_languages", "audioLanguages"),
        ("subtitles", "subtitles"),
        ("run_time", "runTime"),
    ] {
        if info[key].is_string() || info[key].is_number() {
            result[wire] = info[key].clone();
        }
    }
    result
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
    if facts["dateAdded"].is_string() {
        body[file]["dateAdded"] = facts["dateAdded"].clone();
    }
    if let Some(info) = facts["mediaInfo"].as_object() {
        body[file]["mediaInfo"] = facts["mediaInfo"].clone();
        if let Some((width, height)) = info
            .get("resolution")
            .and_then(Value::as_str)
            .and_then(|r| r.split_once('x'))
        {
            env.push((format!("{p}_{key}_mediainfo_width"), width.into()));
            env.push((format!("{p}_{key}_mediainfo_height"), height.into()));
        }
        if let Some(languages) = info.get("audioLanguages").and_then(Value::as_str) {
            env.push((format!("{p}_{key}_mediainfo_languages"), languages.into()));
        }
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
                let key = format!("sonarr_series_{}", field.to_ascii_lowercase());
                if let Some((_, value)) = env.iter_mut().find(|(name, _)| *name == key) {
                    *value = s(facts, field).unwrap_or_else(|| facts[field].to_string());
                }
            }
        }
    }
    if let Some(deleted) = facts["deletedFiles"].as_array() {
        body["deletedFiles"] = json!(deleted);
        let root = body[if domain == MediaDomain::Tv {
            "series"
        } else {
            "movie"
        }]["path"]
            .as_str()
            .unwrap_or_default();
        for (field, suffix) in [
            ("path", "paths"),
            ("relativePath", "relativepaths"),
            ("dateAdded", "dateadded"),
            ("recycleBinPath", "recyclebinpaths"),
        ] {
            let values = deleted
                .iter()
                .map(|old| {
                    s(old, field).unwrap_or_else(|| {
                        if field == "relativePath" {
                            relative(old["path"].as_str().unwrap_or_default(), root)
                        } else {
                            String::new()
                        }
                    })
                })
                .collect::<Vec<_>>();
            env.push((format!("{p}_deleted{suffix}"), values.join("|")));
        }
        if facts["deletedFilesTruncated"] == true {
            body["deletedFilesTruncated"] = json!(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;

    #[test]
    fn movie_upgrade_keeps_deleted_fields_aligned() {
        let mut body = json!({"movie":{"path":"/movies/A"},"movieFile":{}});
        let mut env = Vec::new();
        enrich(
            &mut body,
            &mut env,
            MediaDomain::Movies,
            &json!({"facts":{"mediaInfo":{"resolution":"1920x1080"},"deletedFiles":[{"path":"/movies/A/old/a.mkv","dateAdded":"2025-01-01"},{"path":"/movies/A/b.mkv","recycleBinPath":"/bin/b"}]}}),
        );
        let vars = env.into_iter().collect::<std::collections::HashMap<_, _>>();
        assert_eq!(vars["radarr_deletedrelativepaths"], "old/a.mkv|b.mkv");
        assert_eq!(vars["radarr_deleteddateadded"], "2025-01-01|");
        assert_eq!(vars["radarr_deletedrecyclebinpaths"], "|/bin/b");
        assert_eq!(vars["radarr_moviefile_mediainfo_height"], "1080");
        assert_eq!(vars["radarr_moviefile_mediainfo_width"], "1920");
    }

    #[tokio::test]
    async fn capture_emits_non_scan_tv_import_complete_even_when_only_on_import_complete_is_enabled()
     {
        let dir = std::env::temp_dir().join(format!("hrrdarr-import-cap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Database::open_local(dir.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        // Subscribe ONLY to on_import_complete (on_import = 0).
        c.execute_batch(
            "INSERT INTO notifications(id,name,implementation,enabled,settings_json,created_at,updated_at)
               VALUES('11111111-1111-1111-1111-111111111111','Complete Only','webhook',1,'{\"url\":\"http://127.0.0.1:9/h\",\"method\":\"POST\"}',1,1);
             INSERT INTO notification_scopes(notification_id,media_type,on_import,on_import_complete)
               VALUES('11111111-1111-1111-1111-111111111111','tv',0,1);
             INSERT INTO series(id,tvdb_id,title,year,path) VALUES(1,901,'Direct Show',2024,'/tv/Direct Show');
             INSERT INTO seasons(series_id,number) VALUES(1,1);
             INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/tv/Direct Show/S01E01.mkv');
             INSERT INTO file_metadata(media_type,episode_file_id,size,date_added,quality_id)
               VALUES('tv',1,42,'2025-01-01T00:00:00Z',7);
             INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(1,1,1,1,'Ep1',1);
             INSERT INTO operations VALUES('op-direct','episode',1,NULL,'/dl/ep1.mkv','copy','/tv/Direct Show/S01E01.mkv','preview','');
             INSERT INTO import_journal(operation_id,plan_json,phase,stage_json) VALUES('op-direct','{}','staging','{}');
             INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256)
               VALUES('op-direct','episode',1,1,'/dl/ep1.mkv','/tv/Direct Show/S01E01.mkv',42,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');",
        )
        .await
        .unwrap();
        // Trigger inserted no per-file import row (on_import = 0), so capture must still emit import_complete_v1.
        capture(&c, "op-direct").await.unwrap();
        c.execute_batch(
            "INSERT INTO notification_scopes(notification_id,media_type,on_import)
               VALUES('11111111-1111-1111-1111-111111111111','movies',1);
             INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(2,4202,'Sea Glass',2025);
             INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'/movies/Sea Glass');
             INSERT INTO movie_files(id,movie_id,path) VALUES(2,2,'/movies/Sea Glass/film.mkv');
             INSERT INTO operations VALUES('film','movie',NULL,2,'/dl/film.mkv','copy','/movies/Sea Glass/film.mkv','preview','');
             INSERT INTO import_journal(operation_id,plan_json,phase,stage_json) VALUES('film','{}','staging','{}');
             INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256)
               VALUES('film','movie',2,2,'/dl/film.mkv','/movies/Sea Glass/film.mkv',100,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');",
        )
        .await
        .unwrap();
        capture(&c, "film").await.unwrap();
        drop(c);
        drop(db);
        let db = Database::open_local(dir.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        capture(&c, "op-direct").await.unwrap();
        let mut rows = c
            .query(
                &format!("SELECT sequence,{},scope,payload_json FROM notification_events e WHERE kind='import' ORDER BY sequence", completion::EVENT_KIND_SQL),
                (),
            )
            .await
            .unwrap();
        let tv = rows.next().await.unwrap().unwrap();
        assert_eq!(tv.get::<String>(1).unwrap(), "import_complete");
        let msg = build(
            &c,
            &EventRow {
                sequence: tv.get(0).unwrap(),
                kind: EventKind::ImportComplete,
                scope: Scope::Domain(MediaDomain::Tv),
                subject_id: Some(1),
                payload: serde_json::from_str(&tv.get::<String>(3).unwrap()).unwrap(),
                tag_ids: None,
            },
            MediaDomain::Tv,
        )
        .await
        .unwrap();
        assert_eq!(msg.json["series"]["title"], "Direct Show");
        assert_eq!(msg.json["episodes"][0]["title"], "Ep1");
        assert_eq!(msg.json["episodeFiles"][0]["quality"], "Bluray-1080p");
        assert_eq!(msg.json["sourcePath"], "/dl/ep1.mkv");
        let movie = rows.next().await.unwrap().unwrap();
        assert_eq!(movie.get::<String>(1).unwrap(), "import");
        assert_eq!(movie.get::<String>(2).unwrap(), "movies");
        assert!(rows.next().await.unwrap().is_none(), "duplicate completion");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

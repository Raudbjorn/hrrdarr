//! Downloaded scan settlement is the group boundary. A file receipt alone
//! never signals the end of a scan, even for a multi-episode file.
use super::*;

// The frozen event table already accepts import records. Version their
// payload to distinguish the group from legacy per-file deliveries. Use
// the same projection for fan-out, retries and the public delivery journal.
pub(crate) const EVENT_KIND_SQL: &str = "CASE WHEN e.kind='import' AND e.scope='tv' AND json_extract(e.payload_json,'$.subtype') IN ('scan_complete_v1','import_complete_v1') THEN 'import_complete' ELSE e.kind END";

/// Called only by the winning terminal transition, in the same transaction.
/// Match credited TV child members against their committed history, excluding
/// unsuccessful, historical and cancelled files. A complete tracked scan can
/// also include earlier credits. Those are not new imports in this command.
pub(crate) async fn settled_scan(c: &Connection, command: &str) -> Result<(), libsql::Error> {
    c.execute(
        "INSERT INTO notification_events(kind,scope,subject_id,payload_json,created_at)
         SELECT 'import','tv',x.series_id,
            json_object('subtype','scan_complete_v1','command_id',p.id,'season',e.season,
                        'episode_count',count(*),'file_count',count(DISTINCT h.operation_id)),
            p.completed_at
         FROM downloaded_scan_commands p
         JOIN downloaded_scan_children x ON x.command_id=p.id AND x.disposition='imported'
         JOIN downloaded_scan_child_episodes m ON m.command_id=p.id AND m.child_id=x.id AND m.series_id=x.series_id
         JOIN episodes e ON e.id=m.episode_id AND e.series_id=x.series_id
         JOIN import_journal j ON j.operation_id=x.operation_id AND j.phase='complete'
         JOIN import_history h ON h.operation_id=x.operation_id AND h.media_type='episode'
         WHERE p.id=? AND p.media_type='tv' AND p.status='succeeded' AND p.outcome='success'
            AND p.coverage_state IN ('complete','untracked')
            AND (h.episode_id=e.id OR EXISTS(SELECT 1 FROM import_history_episodes he WHERE he.operation_id=h.operation_id AND he.episode_id=e.id))
            AND EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id
                       WHERE n.enabled=1 AND s.media_type='tv' AND s.on_import_complete=1)
         GROUP BY p.id,x.series_id,e.season",
        [command]
    ).await?;
    Ok(())
}

/// Emit grouped TV `import_complete` events for committed non-scan episode import operations
/// (manual import, direct import, or tracked download processing), grouped by `(series_id, season)`.
/// Returns how many `import_complete` outbox rows were inserted.
pub async fn record_tv_import_complete(
    c: &Connection,
    operation_ids: &[&str],
) -> Result<usize, libsql::Error> {
    if operation_ids.is_empty() || operation_ids.len() > 500 {
        return Ok(0);
    }
    let subscribed: i64 = c
        .query(
            "SELECT EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND s.media_type='tv' AND s.on_import_complete=1)",
            (),
        )
        .await?
        .next()
        .await?
        .map_or(Ok(0), |r| r.get(0))?;
    if subscribed == 0 {
        return Ok(0);
    }
    let unique_ops: Vec<&str> = operation_ids
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let encoded_ops =
        serde_json::to_string(&unique_ops).map_err(|_| libsql::Error::InvalidColumnType)?;
    let mut rows = c
        .query(
            "SELECT e.series_id,e.season,e.id,h.episode_file_id,h.operation_id,h.source
             FROM import_history h
             JOIN json_each(?1) op ON op.value=h.operation_id
             JOIN episodes e ON e.id IN (SELECT h.episode_id UNION SELECT episode_id FROM import_history_episodes WHERE operation_id=h.operation_id)
             WHERE h.media_type='episode'
               AND NOT EXISTS(SELECT 1 FROM scan_import_facts WHERE operation_id=h.operation_id)
               AND NOT EXISTS(SELECT 1 FROM downloaded_scan_children WHERE operation_id=h.operation_id)
               AND NOT EXISTS(
                   SELECT 1 FROM notification_events n, json_each(n.payload_json,'$.operation_ids') prior
                   WHERE n.kind='import' AND n.scope='tv' AND n.subject_id=e.series_id
                     AND json_extract(n.payload_json,'$.subtype')='import_complete_v1'
                     AND json_extract(n.payload_json,'$.season')=e.season AND prior.value=h.operation_id)
             ORDER BY e.series_id,e.season,h.operation_id,e.number,e.id",
            [encoded_ops],
        )
        .await?;
    #[derive(Default)]
    struct Group {
        ops: std::collections::BTreeSet<String>,
        episode_ids: std::collections::BTreeSet<i64>,
        file_ids: std::collections::BTreeSet<i64>,
        source_path: String,
    }
    let mut groups: std::collections::BTreeMap<(i64, i64), Group> =
        std::collections::BTreeMap::new();
    while let Some(r) = rows.next().await? {
        let series_id: i64 = r.get(0)?;
        let season: i64 = r.get(1)?;
        let episode_id: i64 = r.get(2)?;
        let file_id: i64 = r.get(3)?;
        let op_id: String = r.get(4)?;
        let source: String = r.get(5)?;
        let entry = groups.entry((series_id, season)).or_default();
        entry.ops.insert(op_id);
        entry.episode_ids.insert(episode_id);
        entry.file_ids.insert(file_id);
        if entry.source_path.is_empty() {
            entry.source_path = source;
        }
    }
    drop(rows);
    let mut inserted = 0;
    for ((series_id, season), group) in groups {
        // Respect the render() bound (1..=1000 distinct episodes) rather than writing an
        // unrenderable outbox row.
        if group.episode_ids.is_empty()
            || group.episode_ids.len() > 1000
            || group.file_ids.is_empty()
        {
            continue;
        }
        let op_list: Vec<String> = group.ops.into_iter().collect();
        let payload = json!({
            "subtype": "import_complete_v1",
            "operation_ids": op_list,
            "season": season,
            "episode_count": group.episode_ids.len(),
            "file_count": group.file_ids.len(),
            "source_path": group.source_path,
        });
        c.execute(
            "INSERT INTO notification_events(kind,scope,subject_id,payload_json,created_at) VALUES('import','tv',?,?,CAST(strftime('%s','now') AS INTEGER))",
            params![series_id, payload.to_string()],
        )
        .await?;
        inserted += 1;
    }
    Ok(inserted)
}

pub(super) async fn render(c: &Connection, event: &EventRow) -> Result<Message, BuildError> {
    let id = event.subject_id.ok_or(BuildError::Storage)?;
    let subtype = s(&event.payload, "subtype").ok_or(BuildError::Storage)?;
    let season = i(&event.payload, "season").ok_or(BuildError::Storage)?;
    let v = series(c, id, &event.payload).await?;
    let mut rows = if subtype == "scan_complete_v1" {
        let command = s(&event.payload, "command_id").ok_or(BuildError::Storage)?;
        c.query(
            "SELECT e.id,e.season,e.number,e.title,e.air_date,h.episode_file_id,h.destination,h.source,h.size,p.source_path,
                    (SELECT q.name FROM file_metadata fm JOIN quality_definitions q ON q.media_type=fm.media_type AND q.quality_id=fm.quality_id WHERE fm.episode_file_id=h.episode_file_id),
                    client.name, client.implementation, r.observed_hash,
                    (SELECT media_info_json FROM file_metadata WHERE episode_file_id=h.episode_file_id),
                    strftime('%Y-%m-%dT%H:%M:%SZ',h.imported_at),
                    (SELECT json_extract(revision_json,'$.version') FROM file_metadata WHERE episode_file_id=h.episode_file_id),
                    (SELECT release_group FROM file_metadata WHERE episode_file_id=h.episode_file_id),
                    (SELECT original_release_title FROM file_metadata WHERE episode_file_id=h.episode_file_id),r.title,e.air_date_utc,CASE WHEN length(CAST(e.overview AS BLOB))<=4096 THEN e.overview END,e.absolute_episode_number,e.finale_type
             FROM downloaded_scan_child_episodes m
             JOIN downloaded_scan_children x ON x.id=m.child_id AND x.command_id=m.command_id AND x.series_id=m.series_id
             JOIN downloaded_scan_commands p ON p.id=x.command_id
             JOIN episodes e ON e.id=m.episode_id AND e.series_id=m.series_id
             JOIN import_history h ON h.operation_id=x.operation_id AND h.media_type='episode'
             LEFT JOIN rss_candidates r ON r.id=p.candidate_id
             LEFT JOIN providers client ON client.id=r.client_id
             WHERE m.command_id=? AND m.series_id=? AND e.season=? AND x.disposition='imported'
               AND (h.episode_id=e.id OR EXISTS(SELECT 1 FROM import_history_episodes he WHERE he.operation_id=h.operation_id AND he.episode_id=e.id))
             ORDER BY e.number,e.id LIMIT 1001",
            params![command, id, season],
        )
        .await?
    } else if subtype == "import_complete_v1" {
        let op_ids = event
            .payload
            .get("operation_ids")
            .and_then(Value::as_array)
            .filter(|arr| !arr.is_empty() && arr.len() <= 500)
            .ok_or(BuildError::Storage)?;
        let encoded = serde_json::to_string(op_ids).map_err(|_| BuildError::Storage)?;
        let source_path = s(&event.payload, "source_path").unwrap_or_default();
        c.query(
            "SELECT e.id,e.season,e.number,e.title,e.air_date,h.episode_file_id,h.destination,h.source,h.size,?4,
                    (SELECT q.name FROM file_metadata fm JOIN quality_definitions q ON q.media_type=fm.media_type AND q.quality_id=fm.quality_id WHERE fm.episode_file_id=h.episode_file_id),
                    client.name, client.implementation, r.observed_hash,
                    (SELECT media_info_json FROM file_metadata WHERE episode_file_id=h.episode_file_id),
                    strftime('%Y-%m-%dT%H:%M:%SZ',h.imported_at),
                    (SELECT json_extract(revision_json,'$.version') FROM file_metadata WHERE episode_file_id=h.episode_file_id),
                    (SELECT release_group FROM file_metadata WHERE episode_file_id=h.episode_file_id),
                    (SELECT original_release_title FROM file_metadata WHERE episode_file_id=h.episode_file_id),r.title,e.air_date_utc,CASE WHEN length(CAST(e.overview AS BLOB))<=4096 THEN e.overview END,e.absolute_episode_number,e.finale_type
             FROM import_history h
             JOIN json_each(?1) op ON op.value=h.operation_id
             LEFT JOIN rss_candidate_imports a ON a.operation_id=h.operation_id
             LEFT JOIN rss_candidates r ON r.id=a.candidate_id AND r.media_type='tv'
             LEFT JOIN providers client ON client.id=r.client_id
             JOIN episodes e ON e.series_id=?2 AND e.season=?3
               AND (h.episode_id=e.id OR EXISTS(SELECT 1 FROM import_history_episodes he WHERE he.operation_id=h.operation_id AND he.episode_id=e.id))
             WHERE h.media_type='episode'
             ORDER BY e.number,e.id,h.rowid DESC",
            params![encoded, id, season, source_path],
        )
        .await?
    } else {
        return Err(BuildError::Storage);
    };
    let mut eps = Vec::new();
    let mut episode_files = Vec::new();
    let mut seen_eps = std::collections::BTreeSet::new();
    let mut ids = std::collections::BTreeSet::new();
    let mut files = Vec::new();
    let mut versions = Vec::new();
    let mut groups = Vec::new();
    let mut scenes = Vec::new();
    let mut paths = Vec::new();
    let mut source = String::new();
    let dedupe_episodes = subtype == "import_complete_v1";
    let mut client_name: Option<String> = None;
    let mut client_type: Option<String> = None;
    let mut download_id: Option<String> = None;
    while let Some(r) = rows.next().await? {
        let ep_id: i64 = r.get(0)?;
        if !dedupe_episodes || seen_eps.insert(ep_id) {
            episode_files.push(r.get::<i64>(5)?);
            eps.push(Episode {
                id: ep_id,
                season: r.get(1)?,
                number: r.get(2)?,
                title: r.get(3)?,
                air_date: r.get(4)?,
                air_date_utc: r.get(20)?,
                overview: r.get(21)?,
                absolute: r.get(22)?,
                finale: r.get(23)?,
            });
            if eps.len() > 1000 {
                return Err(BuildError::Storage);
            }
        }
        let file: i64 = r.get(5)?;
        if ids.insert(file) {
            let path: String = r.get(6)?;
            let quality: Option<String> = r.get(10)?;
            versions.push(r.get::<Option<i64>>(16)?.unwrap_or(1).to_string());
            groups.push(r.get::<Option<String>>(17)?.unwrap_or_default());
            scenes.push(
                r.get::<Option<String>>(18)?
                    .or(r.get(19)?)
                    .unwrap_or_default(),
            );
            files.push(json!({"id":file,"path":&path,"relativePath":relative(&path,&v.path),"sourcePath":r.get::<String>(7)?,"size":r.get::<i64>(8)?,"quality":quality.or_else(|| quality_from_path(&path, true)),
                "mediaInfo":super::import::media_info(r.get(14)?),"dateAdded":r.get::<Option<String>>(15)?}));
            paths.push(path);
            source = r.get(9)?;
            if client_name.is_none() {
                client_name = r.get(11)?;
                client_type = r.get(12)?;
                download_id = r.get(13)?;
            }
        }
    }
    // Refuse truncated groups and changed membership rather than advertising
    // a different batch after a restart or metadata change.
    if eps.is_empty()
        || eps.len() > 1000
        || i(&event.payload, "episode_count") != Some(eps.len() as i64)
        || i(&event.payload, "file_count") != Some(files.len() as i64)
    {
        return Err(BuildError::Storage);
    }
    let mut env = base_env(MediaDomain::Tv, "Download");
    tv_env(&mut env, &v);
    script_env::episodes(&mut env, &eps, false);
    for (key, value) in [
        ("count", files.len().to_string()),
        ("paths", paths.join("|")),
        (
            "ids",
            files
                .iter()
                .map(|f| f["id"].to_string())
                .collect::<Vec<_>>()
                .join("|"),
        ),
        (
            "relativepaths",
            paths
                .iter()
                .map(|p| relative(p, &v.path))
                .collect::<Vec<_>>()
                .join("|"),
        ),
        (
            "episodeids",
            eps.iter()
                .map(|e| e.id.to_string())
                .collect::<Vec<_>>()
                .join(","),
        ),
        (
            "episodenumbers",
            eps.iter()
                .map(|e| e.number.to_string())
                .collect::<Vec<_>>()
                .join(","),
        ),
        ("seasonnumber", season.to_string()),
        (
            "qualities",
            files
                .iter()
                .map(|f| f["quality"].as_str().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("|"),
        ),
        ("qualityversions", versions.join("|")),
        ("releasegroups", groups.join("|")),
        ("scenenames", scenes.join("|")),
        ("episodecount", eps.len().to_string()),
        (
            "episodetitles",
            eps.iter()
                .map(|e| e.title.as_str())
                .collect::<Vec<_>>()
                .join("|"),
        ),
    ] {
        env.push((format!("sonarr_episodefile_{key}"), value));
    }
    let destination = if paths.len() == 1 {
        paths[0].clone()
    } else {
        folder(&paths[0])
    };
    for (key, value) in [
        ("sourcepath", source.clone()),
        ("sourcefolder", folder(&source)),
        ("destinationfolder", folder(&destination)),
        ("destinationpath", destination),
        (
            "release_quality",
            s(&files[0], "quality").unwrap_or_default(),
        ),
        ("release_qualityversion", versions[0].clone()),
        ("release_group", groups[0].clone()),
        (
            "release_releasetype",
            script_env::release_type(if scenes[0].is_empty() {
                &source
            } else {
                &scenes[0]
            })
            .into(),
        ),
        ("download_client", client_name.clone().unwrap_or_default()),
        (
            "download_client_type",
            client_type.clone().unwrap_or_default(),
        ),
        ("download_id", download_id.clone().unwrap_or_default()),
    ] {
        env.push((format!("sonarr_{key}"), value));
    }
    Ok(Message {
        kind: EventKind::ImportComplete,
        domain: MediaDomain::Tv,
        title: "Import Complete".into(),
        text: format!(
            "{} - {} episode(s) imported in {} file(s)",
            v.title,
            eps.len(),
            files.len()
        ),
        json: {
            let mut json = json!({"eventType":"Download","instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"tv",
                "series":series_json(&v,true),"episodes":episodes_json(&eps),"episodeFiles":files,"sourcePath":source,
                "downloadClient":client_name,"downloadClientType":client_type,"downloadId":download_id});
            for (index, file) in episode_files.into_iter().enumerate() {
                json["episodes"][index]["episodeFileId"] = json!(file);
            }
            let url = application_url(c).await;
            stamp_url(&mut json, &mut env, &url);
            json
        },
        paths,
        env,
        severity: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;

    #[tokio::test]
    async fn record_tv_import_complete_deduplicates_shared_file_and_overlapping_episodes_for_render()
     {
        let dir =
            std::env::temp_dir().join(format!("hrrdarr-complete-dedup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Database::open_local(dir.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO notifications(id,name,implementation,enabled,settings_json,created_at,updated_at)
               VALUES('22222222-2222-2222-2222-222222222222','Grouped','webhook',1,'{\"url\":\"http://127.0.0.1:9/h\",\"method\":\"POST\"}',1,1);
             INSERT INTO notification_scopes(notification_id,media_type,on_import,on_import_complete)
               VALUES('22222222-2222-2222-2222-222222222222','tv',0,1);
             INSERT INTO series(id,tvdb_id,title,year,path) VALUES(1,902,'Bay Watch',2024,'/tv/Bay Watch');
             INSERT INTO seasons(series_id,number) VALUES(1,1);
             INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'/tv/Bay Watch/S01E01E02.mkv');
             INSERT INTO file_metadata(media_type,episode_file_id,media_info_json)
               VALUES('tv',10,'{\"resolution\":\"3840x2160\",\"video_dynamic_range_type\":\"HDR10\",\"audio_format\":\"eac3\",\"audio_channels\":5.1}');
             INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES
               (1,1,1,1,'First',10),(2,1,1,2,'Second',10);
             INSERT INTO operations VALUES
               ('op-a','episode',1,NULL,'/dl/a.mkv','copy','/tv/Bay Watch/S01E01E02.mkv','preview',''),
               ('op-b','episode',1,NULL,'/dl/b.mkv','copy','/tv/Bay Watch/S01E01E02.mkv','preview','');
             INSERT INTO operation_episodes(operation_id,episode_id) VALUES
               ('op-a',1),('op-b',1),('op-b',2);
             INSERT INTO import_journal(operation_id,plan_json,phase,stage_json) VALUES
               ('op-a','{}','staging','{}'),('op-b','{}','staging','{}');
             INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES
               ('op-a','episode',1,10,'/dl/a.mkv','/tv/Bay Watch/S01E01E02.mkv',100,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'),
               ('op-b','episode',1,10,'/dl/b.mkv','/tv/Bay Watch/S01E01E02.mkv',150,'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb');
             INSERT INTO import_history_episodes(operation_id,episode_id,episode_file_id) VALUES
               ('op-a',1,10),('op-b',1,10),('op-b',2,10);",
        )
        .await
        .unwrap();

        let inserted = record_tv_import_complete(&c, &["op-a", "op-b"])
            .await
            .unwrap();
        assert_eq!(inserted, 1);
        let row = c
            .query(
                "SELECT sequence,payload_json FROM notification_events WHERE kind='import' AND scope='tv' ORDER BY sequence DESC LIMIT 1",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        let sequence: i64 = row.get(0).unwrap();
        let payload: Value = serde_json::from_str(&row.get::<String>(1).unwrap()).unwrap();
        assert_eq!(payload["episode_count"], 2, "distinct episodes: {payload}");
        assert_eq!(payload["file_count"], 1, "distinct file IDs: {payload}");

        let msg = build(
            &c,
            &EventRow {
                sequence,
                kind: EventKind::ImportComplete,
                scope: Scope::Domain(MediaDomain::Tv),
                subject_id: Some(1),
                payload,
                tag_ids: None,
            },
            MediaDomain::Tv,
        )
        .await
        .expect("overlapping ops on one file must render cleanly");
        let vars = msg
            .env
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(vars["sonarr_sourcefolder"], "/dl");
        assert_eq!(
            vars["sonarr_destinationpath"],
            "/tv/Bay Watch/S01E01E02.mkv"
        );
        assert_eq!(vars["sonarr_episodefile_qualityversions"], "1");
        assert_eq!(msg.json["episodes"].as_array().unwrap().len(), 2);
        assert_eq!(msg.json["episodeFiles"].as_array().unwrap().len(), 1);
        for episode in msg.json["episodes"].as_array().unwrap() {
            assert_eq!(episode["episodeFileId"], 10);
        }
        assert_eq!(
            msg.json["episodeFiles"][0]["mediaInfo"],
            json!({"resolution":"3840x2160","videoDynamicRangeType":"HDR10","audioFormat":"eac3","audioChannels":5.1})
        );
        assert_eq!(msg.text, "Bay Watch - 2 episode(s) imported in 1 file(s)");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

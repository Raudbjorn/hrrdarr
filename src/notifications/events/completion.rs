//! Downloaded scan settlement is the group boundary. A file receipt alone
//! never signals the end of a scan, even for a multi-episode file.
use super::*;

// The frozen event table already accepts import records. Version their
// payload to distinguish the group from legacy per-file deliveries. Use
// the same projection for fan-out, retries and the public delivery journal.
pub(crate) const EVENT_KIND_SQL: &str = "CASE WHEN e.kind='import' AND e.scope='tv' AND json_extract(e.payload_json,'$.subtype')='scan_complete_v1' THEN 'import_complete' ELSE e.kind END";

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

pub(super) async fn render(c: &Connection, event: &EventRow) -> Result<Message, BuildError> {
    let id = event.subject_id.ok_or(BuildError::Storage)?;
    let command = s(&event.payload, "command_id").ok_or(BuildError::Storage)?;
    let season = i(&event.payload, "season").ok_or(BuildError::Storage)?;
    let v = series(c, id, &event.payload).await?;
    let mut rows=c.query(
        "SELECT e.id,e.season,e.number,e.title,e.air_date,h.episode_file_id,h.destination,h.source,h.size,p.source_path,
                (SELECT q.name FROM file_metadata fm JOIN quality_definitions q ON q.media_type=fm.media_type AND q.quality_id=fm.quality_id WHERE fm.episode_file_id=h.episode_file_id),
                client.name, client.implementation, r.observed_hash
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
        params![command,id,season]
    ).await?;
    let mut eps = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    let mut files = Vec::new();
    let mut paths = Vec::new();
    let mut source = String::new();
    let mut client_name: Option<String> = None;
    let mut client_type: Option<String> = None;
    let mut download_id: Option<String> = None;
    while let Some(r) = rows.next().await? {
        eps.push(Episode {
            id: r.get(0)?,
            season: r.get(1)?,
            number: r.get(2)?,
            title: r.get(3)?,
            air_date: r.get(4)?,
            air_date_utc: None,
            overview: None,
        });
        let file: i64 = r.get(5)?;
        if ids.insert(file) {
            let path: String = r.get(6)?;
            let quality: Option<String> = r.get(10)?;
            files.push(json!({"id":file,"path":&path,"relativePath":relative(&path,&v.path),"sourcePath":r.get::<String>(7)?,"size":r.get::<i64>(8)?,"quality":quality.clone().or_else(|| quality_from_path(&path, true))}));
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
    tv_env(&mut env, &v, true);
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
        ("sourcepath", source.clone()),
    ] {
        env.push((format!("sonarr_episodefile_{key}"), value));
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
            let url = application_url(c).await;
            stamp_url(&mut json, &mut env, &url);
            json
        },
        paths,
        env,
        severity: None,
    })
}

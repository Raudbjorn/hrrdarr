use super::*;
use axum::{body::Body, http::Request};
use serde_json::{Value, json};
use std::sync::Arc;
use tower_service::Service;

// Equal source IDs and hosts in both applications. The source's top-level eligibility tags are
// separate from Flood's wire tags. No live client or source installation is involved.
async fn client_export(path: &Path, app: Application, media: &str) -> Result<Vec<u8>, Error> {
    fixture(path, app, false).await;
    let db = libsql::Builder::new_local(path).build().await?;
    let source = db.connect()?;
    source
        .execute_batch(
            "DELETE FROM Indexers WHERE Id > 2; DELETE FROM DownloadClients;
         ALTER TABLE Indexers ADD COLUMN DownloadClientId INTEGER DEFAULT 0;
         UPDATE Indexers SET DownloadClientId=CASE Id WHEN 1 THEN 3 ELSE 6 END;
         CREATE TABLE Tags(Id INTEGER, Label TEXT); INSERT INTO Tags VALUES(7,'restricted');
         ALTER TABLE DownloadClients ADD COLUMN Tags TEXT DEFAULT '[7]'",
        )
        .await?;
    let tv = matches!(app, Application::Sonarr);
    let (category, imported, directory, recent, older) = if tv {
        (
            "tvCategory",
            "tvImportedCategory",
            "tvDirectory",
            "recentTvPriority",
            "olderTvPriority",
        )
    } else {
        (
            "movieCategory",
            "movieImportedCategory",
            "movieDirectory",
            "recentMoviePriority",
            "olderMoviePriority",
        )
    };
    let done = format!("{media}-done");
    let mut qb = json!({(category):media, (imported):done, (recent):1, (older):0,
        "apiKey":"PRIVATE_QB", "initialState":2, "contentLayout":1});
    if tv {
        qb["seedTimeType"] = json!(1);
        qb["addSeriesTags"] = json!(true);
    }
    let mut flood = json!({"tags":[media], "postImportTags":[done], "additionalTags":[],
        "username":"PRIVATE_USER", "password":"PRIVATE_FLOOD"});
    if tv {
        flood["startOnAdd"] = json!(false);
    } else {
        flood["addPaused"] = json!(true);
    }
    let sab = if tv {
        json!({"apiKey":"PRIVATE_SAB", (recent):2, (older):-2})
    } else {
        json!({"username":"PRIVATE_USER", "password":"PRIVATE_SAB", (recent):2, (older):-2})
    };
    let clients = [
        ("QBittorrent", qb),
        (
            "Aria2",
            json!({"rpcPath":"/jsonrpc", "directory":media, "secretToken":"PRIVATE_ARIA"}),
        ),
        (
            "Deluge",
            json!({(category):media, (imported):done, (recent):1, (older):0,
            "password":"PRIVATE_DELUGE", "addPaused":true, "downloadDirectory":"/incoming",
            "completedDirectory":"/complete", "PRIVATE_FUTURE_OPTION":"PRIVATE_UNKNOWN"}),
        ),
        (
            "TorrentDownloadStation",
            json!({"host":"nas.example", "useSsl":true, "port":5001,
            "tvCategory":media, "username":"PRIVATE_USER", "password":"PRIVATE_NAS"}),
        ),
        ("Flood", flood),
        (
            "Nzbget",
            json!({(recent):900, (older):-50, "addPaused":true,
            "username":"PRIVATE_USER", "password":"PRIVATE_NZBGET"}),
        ),
        (
            "RTorrent",
            json!({(category):media, (imported):done, (directory):"/downloads",
            (recent):3, (older):2, "addStopped":true, "username":"PRIVATE_USER", "password":"PRIVATE_RT"}),
        ),
        ("Sabnzbd", sab),
        (
            "Transmission",
            json!({(category):media, (imported):done, (recent):1, (older):0,
            "addPaused":true, "username":"PRIVATE_USER", "password":"PRIVATE_TRANSMISSION"}),
        ),
        (
            "UTorrent",
            json!({(category):media, (imported):done, (recent):1, (older):0,
            "intialState":if tv { 1 } else { 2 }, "urlBase":"/proxy", "username":"PRIVATE_USER",
            "password":"PRIVATE_UT"}),
        ),
    ];
    for (i, (kind, settings)) in clients.into_iter().enumerate() {
        let contract = kind.strip_prefix("Torrent").unwrap_or(kind);
        source.execute(
            "INSERT INTO DownloadClients(Id,Name,Implementation,ConfigContract,Settings,Priority,Enable)
             VALUES(?1,?2,?2,?3,?4,?1+10,1)",
            params![i as i64 + 1, kind, format!("{contract}Settings"), settings.to_string()],
        ).await?;
    }
    drop(source);
    drop(db);
    Ok(std::fs::read(path)?)
}

#[tokio::test]
async fn ten_client_exports_round_trip_scopes_priorities_and_private_credentials()
-> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let scratch = Sandbox::new();
    let key = CredentialKey::from_hex(&"37".repeat(32)).unwrap();
    let db = Arc::new(destination(&scratch.0.join("both.db")).await);
    let c = db.connect().await?;
    let mut router = hrrdarr::providers::router(db.clone(), None);
    for (app, media, other) in [
        (Application::Sonarr, "tv", "movies"),
        (Application::Radarr, "movies", "tv"),
    ] {
        let path = scratch.0.join(format!("{media}.db"));
        let bytes = client_export(&path, app, media).await?;
        let before = scalar(&c, "SELECT count(*) FROM providers").await;
        let preview =
            snapshots::import_with_providers(&db, app, bytes.clone(), true, Some(&key)).await?;
        assert!(!preview.applied && preview.conflicts == 0);
        assert_eq!(scalar(&c, "SELECT count(*) FROM providers").await, before);
        let report =
            snapshots::import_with_providers(&db, app, bytes.clone(), false, Some(&key)).await?;
        assert!(report.applied && report.provider_conflicts.is_empty());
        assert_eq!(
            serde_json::to_value(&preview.unsupported)?,
            serde_json::to_value(&report.unsupported)?
        );
        assert!(!serde_json::to_string(&report)?.contains("PRIVATE_"));
        assert_eq!(
            report
                .unsupported
                .iter()
                .filter(|row| row.table == "DownloadClients"
                    && row.columns.iter().any(|name| name.starts_with("Settings")))
                .count(),
            1,
            "only the unrecognized Deluge option is not mapped"
        );
        assert_eq!(scalar(&c, "SELECT count(*) FROM providers WHERE typeof(credentials)='blob' AND instr(credentials,cast('PRIVATE_' AS BLOB))=0").await, before + 12);
        assert_eq!(scalar(&c, &format!("SELECT count(*) FROM download_client_tags d JOIN tags t ON t.id=d.tag_id AND d.media_type=t.media_type WHERE t.label='restricted' AND d.media_type='{media}'")).await, 10);
        assert_eq!(scalar(&c, &format!(
            "SELECT count(*) FROM provider_scopes i JOIN provider_scopes d
             ON i.download_client_id=d.provider_id AND i.media_type=d.media_type
             WHERE i.media_type='{media}' AND ((i.implementation='torznab' AND d.implementation='deluge')
                OR (i.implementation='newznab' AND d.implementation='nzbget'))"
        )).await, 2);
        let replay = snapshots::import_with_providers(&db, app, bytes, false, Some(&key)).await?;
        assert!(replay.applied && replay.mapped == 0 && replay.provider_conflicts.is_empty());
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM providers").await,
            before + 12
        );

        let response = router
            .call(
                Request::get(format!("/api/v1/providers?media_type={media}")).body(Body::empty())?,
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
        assert!(!String::from_utf8_lossy(&body).contains("PRIVATE_"));
        let page: Value = serde_json::from_slice(&body)?;
        assert_eq!(page["total"], 12);
        let items = page["items"].as_array().unwrap();
        let scope = |kind: &str| {
            let row = items
                .iter()
                .find(|item| item["settings"]["implementation"] == kind)
                .unwrap();
            &row["settings"][media]
        };
        let tv = media == "tv";
        for (position, (kind, endpoint)) in [
            ("qbittorrent", "http://localhost:8080"),
            ("aria2", "http://localhost:6800/jsonrpc"),
            ("deluge", "http://localhost:8112"),
            ("downloadstation", "https://nas.example:5001"),
            ("flood", "http://localhost:3000"),
            ("nzbget", "http://localhost:6789"),
            ("rtorrent", "http://localhost:8080/RPC2"),
            ("sabnzbd", "http://localhost:8080"),
            ("transmission", "http://localhost:9091/transmission"),
            ("utorrent", "http://localhost:8080/proxy/gui"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = items
                .iter()
                .find(|item| item["settings"]["implementation"] == kind)
                .unwrap();
            assert_eq!(row["priority"], position + 11);
            assert_eq!(row["enabled"], false);
            assert_eq!(row["test_status"], "never_tested");
            assert_eq!(row["has_credentials"], true);
            assert_eq!(row["settings"]["endpoint"], endpoint);
            assert!(row["settings"][other].is_null());
            let current = scope(kind);
            assert_eq!(current["tags"].as_array().unwrap().len(), 1);
            match kind {
                "transmission" => assert_eq!(
                    current["placement"],
                    json!({"strategy":"category","category":media})
                ),
                "nzbget" if !tv => assert_eq!(current["category"], "Movies"),
                _ => assert_eq!(current["category"], media),
            }
            if matches!(
                kind,
                "qbittorrent" | "deluge" | "flood" | "rtorrent" | "transmission" | "utorrent"
            ) {
                assert_eq!(current["imported_category"], format!("{media}-done"));
            }
            if matches!(kind, "deluge" | "rtorrent" | "transmission" | "utorrent") {
                assert_eq!(current["recent_priority"], "first");
                assert_eq!(current["older_priority"], "last");
            }
            if matches!(
                kind,
                "flood" | "deluge" | "rtorrent" | "nzbget" | "transmission" | "utorrent"
            ) {
                assert_eq!(current["add_paused"], kind != "utorrent" || !tv);
            }
        }
        assert_eq!(scope("qbittorrent")["initial_state"], "stopped");
        assert_eq!(scope("qbittorrent")["content_layout"], "original");
        assert_eq!(scope("qbittorrent")["add_tags"], tv);
        assert_eq!(
            scope("qbittorrent")["use_inactive_seeding_time"] == true,
            tv
        );
        assert_eq!(scope("deluge")["directory"], "/incoming");
        assert_eq!(scope("deluge")["completed_directory"], "/complete");
        assert_eq!(scope("rtorrent")["directory"], "/downloads");
        assert_eq!(
            scope("utorrent")["utorrent_initial_state"],
            if tv { "forced" } else { "paused" }
        );
        assert_eq!(scope("nzbget")["recent_priority"], "force");
        assert_eq!(scope("nzbget")["older_priority"], "low");
        assert_eq!(scope("sabnzbd")["recent_priority"], "force");
        assert_eq!(scope("sabnzbd")["older_priority"], "paused");

        // A new export must not silently overwrite a mapped post-import location or a password.
        let changed = edit(&path, "UPDATE DownloadClients SET Settings=json_set(Settings,'$.completedDirectory','/moved') WHERE Id=3;
            UPDATE DownloadClients SET Settings=json_set(Settings,'$.password','PRIVATE_CHANGED') WHERE Id=6;").await;
        let conflict =
            snapshots::import_with_providers(&db, app, changed, false, Some(&key)).await?;
        assert!(!conflict.applied && conflict.conflicts == 2);
        assert!(!serde_json::to_string(&conflict)?.contains("PRIVATE_"));
        let mut clients: Vec<_> = conflict
            .provider_conflicts
            .iter()
            .filter(|c| c.table == "DownloadClients" && c.blocking)
            .map(|c| c.source_id)
            .collect();
        clients.sort_unstable();
        assert_eq!(clients, [3, 6]);
        assert_eq!(
            conflict
                .provider_conflicts
                .iter()
                .filter(|c| { c.reason == snapshots::ProviderConflictReason::ClientUnmapped })
                .count(),
            2
        );
    }
    Ok(())
}

#[tokio::test]
async fn unsupported_ownership_and_credentials_stay_archived_with_bound_indexers()
-> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let scratch = Sandbox::new();
    for (app, media, prefix) in [
        (Application::Sonarr, "tv", "tv"),
        (Application::Radarr, "movies", "movie"),
    ] {
        let path = scratch.0.join(format!("{media}.db"));
        fixture(&path, app, false).await;
        let bytes = edit(&path, &format!(r#"
            DELETE FROM Indexers WHERE Id != 1;
            ALTER TABLE Indexers ADD COLUMN DownloadClientId INTEGER DEFAULT 4;
            DELETE FROM DownloadClients;
            INSERT INTO DownloadClients VALUES
             (1,'XML RPC','Aria2','Aria2Settings','{{"rpcPath":"/rpc","directory":"tv","secretToken":"PRIVATE_KEY"}}',1,1),
             (2,'Outside root','Aria2','Aria2Settings','{{"rpcPath":"/jsonrpc","directory":"/media/tv"}}',1,1),
             (3,'Shared','Transmission','TransmissionSettings','{{"{prefix}Category":"scoped","{prefix}Directory":"/media/shared"}}',1,1),
             (4,'All tags required','Flood','FloodSettings','{{"tags":["common","specific"],"postImportTags":["done"]}}',1,1),
             (5,'No label','Flood','FloodSettings','{{"tags":[]}}',1,1),
             (6,'NAS folder','TorrentDownloadStation','DownloadStationSettings','{{"tvDirectory":"shared/home","username":"PRIVATE_USER","password":"PRIVATE_SECRET"}}',1,1),
             (7,'Low priority','RTorrent','RTorrentSettings','{{"{prefix}Category":"scoped","recent{}Priority":1}}',1,1),
             (8,'Masked','Sabnzbd','SabnzbdSettings','{{"apiKey":"********"}}',1,1),
             (9,'Default category','Nzbget','NzbgetSettings','{{"{prefix}Category":""}}',1,1),
             (10,'Multiple import tags','Flood','FloodSettings','{{"tags":["single"],"postImportTags":["done","also-done"]}}',1,1);
        "#, if media == "tv" { "Tv" } else { "Movie" })).await;
        let db = destination(&scratch.0.join(format!("{media}-dest.db"))).await;
        let report = snapshots::import_with_providers(&db, app, bytes, false, None).await?;
        assert!(report.applied);
        assert!(!serde_json::to_string(&report)?.contains("PRIVATE_"));
        assert_eq!(
            report
                .unsupported
                .iter()
                .filter(|row| row.table == "DownloadClients"
                    && row
                        .columns
                        .iter()
                        .any(|name| name.contains("not reconstructed")))
                .count(),
            10
        );
        assert_eq!(
            serde_json::to_value(&report.provider_conflicts)?,
            json!([{"table":"Indexers","source_id":1,"reason":"client_unmapped","candidates":0,"blocking":false}])
        );
        let c = db.connect().await?;
        assert_eq!(scalar(&c, "SELECT count(*) FROM providers").await, 0);
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM snapshot_records WHERE source_table='DownloadClients'"
            )
            .await,
            10
        );
    }
    Ok(())
}

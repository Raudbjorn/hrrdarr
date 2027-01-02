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
            -- Reasoning: Flood multi-tags/postImportTags and rTorrent Low priority are now
            -- reconstructed (#900); keep invalid tag syntax, colliding import tags, and relative
            -- rTorrent directories as genuinely unsupported archive rows.
            INSERT INTO DownloadClients VALUES
             (1,'XML RPC','Aria2','Aria2Settings','{{"rpcPath":"/rpc","directory":"tv","secretToken":"PRIVATE_KEY"}}',1,1),
             (2,'Outside root','Aria2','Aria2Settings','{{"rpcPath":"/jsonrpc","directory":"/media/tv"}}',1,1),
             (3,'Shared','Transmission','TransmissionSettings','{{"{prefix}Category":"scoped","{prefix}Directory":"/media/shared"}}',1,1),
             (4,'Bad extra tag','Flood','FloodSettings','{{"tags":["common","bad/tag"],"postImportTags":["done"]}}',1,1),
             (5,'No label','Flood','FloodSettings','{{"tags":[]}}',1,1),
             (6,'NAS folder','TorrentDownloadStation','DownloadStationSettings','{{"tvDirectory":"shared/home","username":"PRIVATE_USER","password":"PRIVATE_SECRET"}}',1,1),
             (7,'Relative dir','RTorrent','RTorrentSettings','{{"{prefix}Category":"scoped","{prefix}Directory":"relative/path"}}',1,1),
             (8,'Masked','Sabnzbd','SabnzbdSettings','{{"apiKey":"********"}}',1,1),
             (9,'Default category','Nzbget','NzbgetSettings','{{"{prefix}Category":""}}',1,1),
             (10,'Colliding import tag','Flood','FloodSettings','{{"tags":["single"],"postImportTags":["done","single"]}}',1,1);
        "#)).await;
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

// The sole Torznab indexer prefers source client 1. A rejected client must never silently
// convert that binding into permission to use any other client.
async fn torrent_archive(
    path: &Path,
    app: Application,
    rows: Vec<(&str, &str, Value)>,
) -> Result<Vec<u8>, Error> {
    fixture(path, app, false).await;
    let db = libsql::Builder::new_local(path).build().await?;
    let c = db.connect()?;
    c.execute_batch(
        "DELETE FROM Indexers WHERE Id != 1; DELETE FROM DownloadClients;
         ALTER TABLE Indexers ADD COLUMN DownloadClientId INTEGER DEFAULT 1;
         CREATE TABLE Tags(Id INTEGER, Label TEXT); INSERT INTO Tags VALUES(7,'restricted');
         ALTER TABLE DownloadClients ADD COLUMN Tags TEXT DEFAULT '[7]'",
    )
    .await?;
    for (position, (implementation, contract, settings)) in rows.into_iter().enumerate() {
        c.execute(
            "INSERT INTO DownloadClients(Id,Name,Implementation,ConfigContract,Settings,Priority,Enable)
             VALUES(?1,?2,?2,?3,?4,3,1)",
            params![position as i64 + 1, implementation, contract, settings.to_string()],
        )
        .await?;
    }
    drop(c);
    drop(db);
    Ok(std::fs::read(path)?)
}

#[tokio::test]
async fn torrent_exports_keep_each_app_placement_tags_and_sealed_access_on_replay()
-> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let scratch = Sandbox::new();
    let key = CredentialKey::from_hex(&"45".repeat(32)).unwrap();
    let db = Arc::new(destination(&scratch.0.join("shared.db")).await);
    let conn = db.connect().await?;
    let mut api = hrrdarr::providers::router(db.clone(), None);
    for (app, media, other) in [
        (Application::Sonarr, "tv", "movies"),
        (Application::Radarr, "movies", "tv"),
    ] {
        let tv = media == "tv";
        let mut freebox = json!({"appId":"PRIVATE_APP","appToken":"PRIVATE_TOKEN",
            "recentPriority":1,"olderPriority":0,"addPaused":true});
        let mut vuze = json!({"username":"PRIVATE_USER","password":"PRIVATE_PASSWORD",
            "addPaused":true,"urlBase":"/rpc-proxy/"});
        if tv {
            freebox["category"] = json!("series");
            vuze["tvCategory"] = json!("shows");
            vuze["recentTvPriority"] = json!(1);
        } else {
            freebox["destinationDirectory"] = json!("/volume/films");
            freebox["host"] = json!("box.example");
            freebox["port"] = json!(8443);
            freebox["apiUrl"] = json!("/box/v1/");
            vuze["movieDirectory"] = json!("/volume/movies");
            vuze["olderMoviePriority"] = json!(1);
        }
        let mut clients = vec![
            ("TorrentFreeboxDownload", "FreeboxDownloadSettings", freebox),
            ("Vuze", "TransmissionSettings", vuze),
            (
                "Hadouken",
                "HadoukenSettings",
                json!({"username":"PRIVATE_HD","password":"PRIVATE_PASS"}),
            ),
            (
                "TorrentBlackhole",
                "TorrentBlackholeSettings",
                json!({
                    "torrentFolder":format!("/fictional/in/{media}"),
                    "watchFolder":format!("/fictional/out/{media}"),
                    "readOnly":true,"saveMagnetFiles":true,"magnetFileExtension":".magnet"
                }),
            ),
        ];
        if tv {
            clients.push(("TriblerDownloadClient", "TriblerDownloadSettings", json!({
                "apiKey":"PRIVATE_TRIBLER","tvCategory":"series","anonymityLevel":0,"safeSeeding":false
            })));
        }
        let expected = clients.len();
        let path = scratch.0.join(format!("{media}.db"));
        let bytes = torrent_archive(&path, app, clients).await?;
        for replay in [false, true] {
            let report =
                snapshots::import_with_providers(&db, app, bytes.clone(), false, Some(&key))
                    .await?;
            // Reasoning: previously returned early on a Vuze replay conflict because
            // `providers::import_configuration` omitted `ProviderSettings::Vuze` when assigning
            // `download_client_tags`, causing replay to see mismatched tags. With Vuze tag
            // assignment wired, both Sonarr and Radarr Vuze exports apply and replay idempotently.
            assert!(report.applied, "{media} replay={replay}: {report:?}");
            assert!(
                report.provider_conflicts.is_empty(),
                "{media} replay={replay}: {:?}",
                report.provider_conflicts
            );
            assert!(!serde_json::to_string(&report)?.contains("PRIVATE_"));
            assert!(
                !report
                    .unsupported
                    .iter()
                    .any(|u| u.table == "DownloadClients"
                        && u.columns.iter().any(|c| c.starts_with("Settings")))
            );
            if replay {
                assert_eq!(report.mapped, 0);
            }
        }
        let response = api
            .call(
                Request::get(format!("/api/v1/providers?media_type={media}")).body(Body::empty())?,
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
        assert!(!String::from_utf8_lossy(&body).contains("PRIVATE_"));
        let page: Value = serde_json::from_slice(&body)?;
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), expected + 1);
        for item in items {
            assert_eq!(item["enabled"], false);
            assert_eq!(item["test_status"], "never_tested");
            assert!(item["settings"][other].is_null());
            let kind = item["settings"]["implementation"].as_str().unwrap();
            if kind != "torznab" {
                assert_eq!(item["settings"][media]["tags"].as_array().unwrap().len(), 1);
                assert_eq!(item["has_credentials"], kind != "torrentblackhole");
            }
        }
        let client = |kind: &str| {
            items
                .iter()
                .find(|p| p["settings"]["implementation"] == kind)
                .unwrap()
        };
        let box_client = client("freebox");
        assert_eq!(
            client("torznab")["settings"][media]["download_client_id"],
            box_client["id"]
        );
        let settings = &box_client["settings"];
        assert_eq!(
            settings["endpoint"],
            if tv {
                "https://mafreebox.freebox.fr:443/api/v1"
            } else {
                "https://box.example:8443/box/v1"
            }
        );
        assert_eq!(
            settings[media]["category"],
            if tv { "series" } else { "freebox" }
        );
        assert_eq!(
            settings["directory"],
            if tv {
                Value::Null
            } else {
                json!("/volume/films")
            }
        );
        assert_eq!(settings[media]["recent_priority"], "first");
        assert_eq!(settings[media]["older_priority"], "last");
        assert_eq!(settings[media]["add_paused"], true);
        let vuze = &client("vuze")["settings"];
        assert_eq!(vuze["endpoint"], "http://localhost:9091/rpc-proxy");
        assert_eq!(
            vuze[media]["placement"],
            if tv {
                json!({"strategy":"category","category":"shows"})
            } else {
                json!({"strategy":"directory","directory":"/volume/movies"})
            }
        );
        assert_eq!(vuze[media]["add_paused"], true);
        assert_eq!(
            vuze[media][if tv {
                "recent_priority"
            } else {
                "older_priority"
            }],
            "first"
        );
        let hadouken = &client("hadouken")["settings"];
        assert_eq!(hadouken["endpoint"], "http://localhost:7070");
        assert_eq!(
            hadouken[media]["category"],
            if tv { "sonarr-tv" } else { "radarr" }
        );
        assert_eq!(
            client("torrentblackhole")["settings"]["save_magnet_files"],
            true
        );
        if tv {
            let tribler = &client("tribler")["settings"];
            assert_eq!(tribler["endpoint"], "http://localhost:20100");
            assert_eq!(tribler["anonymity_level"], 0);
            assert_eq!(tribler["safe_seeding"], false);
        }
        assert_eq!(
            scalar(
                &conn,
                &format!(
                    "SELECT count(*) FROM providers p JOIN provider_scopes s ON p.id=s.provider_id
             WHERE s.media_type='{media}' AND typeof(p.credentials)='blob'
             AND instr(p.credentials,cast('PRIVATE_' AS BLOB))=0"
                )
            )
            .await,
            expected as i64
        );
    }
    Ok(())
}

#[tokio::test]
async fn unscoped_torrent_exports_do_not_gain_authority_or_release_indexer_preferences()
-> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let scratch = Sandbox::new();
    for (app, media) in [(Application::Sonarr, "tv"), (Application::Radarr, "movies")] {
        let mut clients = vec![
            // The pinned RQbitSettings has a server URL but no explicit output root or category.
            (
                "RQBit",
                "RQbitSettings",
                json!({"host":"localhost","port":3030,"urlBase":"/"}),
            ),
            ("Vuze", "TransmissionSettings", json!({})),
            (
                "Hadouken",
                "HadoukenSettings",
                json!({"username":"PRIVATE_USER","password":"********"}),
            ),
            (
                "Hadouken",
                "HadoukenSettings",
                json!({"apiKey":"PRIVATE_KEY"}),
            ),
            ("Hadouken", "HadoukenSettings", json!({"category":""})),
            (
                "TriblerDownloadClient",
                "TriblerDownloadSettings",
                json!({"apiKey":"********","tvCategory":"series"}),
            ),
            (
                "TriblerDownloadClient",
                "TriblerDownloadSettings",
                json!({"apiKey":"PRIVATE_KEY","tvDirectory":"/out","tvCategory":"series"}),
            ),
            // Reasoning: TorrentBlackhole readOnly=false, custom magnetFileExtension, and Vuze
            // category+importedCategory now reconstruct (#900); keep overlapping folders,
            // forbidden extensions (.exe), and Vuze directory+importedCategory as unsupported.
            (
                "TorrentBlackhole",
                "TorrentBlackholeSettings",
                json!({"torrentFolder":"/in/series","watchFolder":"/out/movies"}),
            ),
            (
                "TorrentBlackhole",
                "TorrentBlackholeSettings",
                json!({"torrentFolder":"/in/series","watchFolder":"/in/series","readOnly":false}),
            ),
            (
                "TorrentBlackhole",
                "TorrentBlackholeSettings",
                json!({"torrentFolder":"/in/series","watchFolder":"/out/series","magnetFileExtension":".exe"}),
            ),
        ];
        if media == "movies" {
            clients.push((
                "TriblerDownloadClient",
                "TriblerDownloadSettings",
                json!({"apiKey":"PRIVATE_KEY","tvCategory":"series"}),
            ));
        }
        let (category, directory, imported) = if media == "tv" {
            ("tvCategory", "tvDirectory", "tvImportedCategory")
        } else {
            ("movieCategory", "movieDirectory", "movieImportedCategory")
        };
        for settings in [
            json!({(category):"shows",(directory):"/out"}),
            json!({(directory):"/out",(imported):"done"}),
            json!({(category):"shows","username":"PRIVATE_USER","password":"********"}),
        ] {
            clients.push(("Vuze", "TransmissionSettings", settings));
        }
        for settings in [
            json!({"appId":"PRIVATE_APP","appToken":"PRIVATE_TOKEN"}),
            json!({"appId":"PRIVATE_APP","appToken":"PRIVATE_TOKEN","category":"shows","destinationDirectory":"/out"}),
            json!({"appId":"PRIVATE_APP","appToken":"PRIVATE_TOKEN","category":"shows","useSsl":false}),
            json!({"appId":"PRIVATE_APP","appToken":"********","category":"shows"}),
            json!({"appId":"PRIVATE_APP","appToken":"PRIVATE_TOKEN","category":"shows","urlBase":"/other"}),
        ] {
            clients.push((
                "TorrentFreeboxDownload",
                "FreeboxDownloadSettings",
                settings,
            ));
        }
        let expected = clients.len();
        let path = scratch.0.join(format!("{media}.db"));
        let bytes = torrent_archive(&path, app, clients).await?;
        let db = destination(&scratch.0.join(format!("{media}-dest.db"))).await;
        let report = snapshots::import_with_providers(&db, app, bytes, false, None).await?;
        assert!(report.applied);
        assert!(!serde_json::to_string(&report)?.contains("PRIVATE_"));
        assert_eq!(
            report
                .unsupported
                .iter()
                .filter(|u| u.table == "DownloadClients")
                .count(),
            expected
        );
        assert!(report.unsupported.iter().any(|u| {
            u.columns
                .iter()
                .any(|c| c.contains("RQBit") && c.contains("root"))
        }));
        assert_eq!(
            serde_json::to_value(&report.provider_conflicts)?,
            json!([{"table":"Indexers","source_id":1,"reason":"client_unmapped","candidates":0,"blocking":false}])
        );
        let conn = db.connect().await?;
        assert_eq!(scalar(&conn, "SELECT count(*) FROM providers").await, 0);
        assert_eq!(
            scalar(
                &conn,
                "SELECT count(*) FROM snapshot_records WHERE source_table='DownloadClients'"
            )
            .await,
            expected as i64
        );
    }
    Ok(())
}

#[tokio::test]
async fn usenet_downloadstation_and_vuze_exports_round_trip_disabled_sealed_and_replay_safe()
-> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let scratch = Sandbox::new();
    let key = CredentialKey::from_hex(&"58".repeat(32)).unwrap();
    let db = Arc::new(destination(&scratch.0.join("vuze-dsm.db")).await);
    let conn = db.connect().await?;
    let mut api = hrrdarr::providers::router(db.clone(), None);
    for (app, media, other) in [
        (Application::Sonarr, "tv", "movies"),
        (Application::Radarr, "movies", "tv"),
    ] {
        let tv = media == "tv";
        let (cat_key, dir_key) = if tv {
            ("tvCategory", "tvDirectory")
        } else {
            ("movieCategory", "movieDirectory")
        };
        let dsm_settings = json!({
            "host": "nas.local",
            "port": 5001,
            "useSsl": true,
            "username": "PRIVATE_DSM_USER",
            "password": "PRIVATE_DSM_PASS",
            (cat_key): format!("usenet-{media}")
        });
        let vuze_settings = if tv {
            json!({
                "host": "vuze.local",
                "port": 9091,
                "urlBase": "/transmission/",
                "username": "PRIVATE_VUZE_USER",
                "password": "PRIVATE_VUZE_PASS",
                "tvCategory": "vuze-tv",
                "recentTvPriority": 1,
                "olderTvPriority": 0,
                "addPaused": true
            })
        } else {
            json!({
                "host": "vuze.local",
                "port": 9091,
                "urlBase": "/transmission/",
                "username": "PRIVATE_VUZE_USER",
                "password": "PRIVATE_VUZE_PASS",
                "movieDirectory": "/downloads/vuze-movies",
                "recentMoviePriority": 0,
                "olderMoviePriority": 1,
                "addPaused": false
            })
        };
        let rows = vec![
            (
                "UsenetDownloadStation",
                "DownloadStationSettings",
                dsm_settings,
            ),
            ("Vuze", "TransmissionSettings", vuze_settings),
            // Unsupported UsenetDownloadStation entries stay archived and reported unsupported.
            (
                "UsenetDownloadStation",
                "DownloadStationSettings",
                json!({
                    "host": "nas.local",
                    "port": 5000,
                    "username": "PRIVATE_DSM_USER",
                    "password": "PRIVATE_DSM_PASS",
                    (dir_key): "shared/usenet"
                }),
            ),
            (
                "UsenetDownloadStation",
                "DownloadStationSettings",
                json!({
                    "host": "nas.local",
                    "port": 5000,
                    "username": "PRIVATE_DSM_USER",
                    "password": "********",
                    (cat_key): "masked"
                }),
            ),
        ];
        let path = scratch.0.join(format!("vuze-dsm-{media}.db"));
        let bytes = torrent_archive(&path, app, rows).await?;
        let preview =
            snapshots::import_with_providers(&db, app, bytes.clone(), true, Some(&key)).await?;
        assert!(!preview.applied && preview.conflicts == 0);
        let report =
            snapshots::import_with_providers(&db, app, bytes.clone(), false, Some(&key)).await?;
        assert!(
            report.applied && report.provider_conflicts.is_empty(),
            "{report:?}"
        );
        assert!(!serde_json::to_string(&report)?.contains("PRIVATE_"));
        assert_eq!(
            report
                .unsupported
                .iter()
                .filter(|u| u.table == "DownloadClients"
                    && u.columns.iter().any(|c| c.contains("not reconstructed")))
                .count(),
            2
        );
        assert!(!report.unsupported.iter().any(|u| {
            u.table == "DownloadClients"
                && u.columns
                    .iter()
                    .any(|c| c == "Settings (unsupported fields)")
        }));
        let replay =
            snapshots::import_with_providers(&db, app, bytes.clone(), false, Some(&key)).await?;
        assert!(replay.applied && replay.mapped == 0 && replay.provider_conflicts.is_empty());

        let response = api
            .call(
                Request::get(format!("/api/v1/providers?media_type={media}")).body(Body::empty())?,
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
        assert!(!String::from_utf8_lossy(&body).contains("PRIVATE_"));
        let page: Value = serde_json::from_slice(&body)?;
        let items = page["items"].as_array().unwrap();
        let dsm = items
            .iter()
            .find(|p| p["settings"]["implementation"] == "usenetdownloadstation")
            .expect("usenetdownloadstation imported");
        assert_eq!(dsm["enabled"], false);
        assert_eq!(dsm["test_status"], "never_tested");
        assert_eq!(dsm["has_credentials"], true);
        assert_eq!(dsm["settings"]["endpoint"], "https://nas.local:5001");
        assert_eq!(
            dsm["settings"][media]["category"],
            format!("usenet-{media}")
        );
        assert_eq!(dsm["settings"][media]["tags"].as_array().unwrap().len(), 1);
        assert!(dsm["settings"][other].is_null());

        let vuze = items
            .iter()
            .find(|p| p["settings"]["implementation"] == "vuze")
            .expect("vuze imported");
        assert_eq!(vuze["enabled"], false);
        assert_eq!(vuze["test_status"], "never_tested");
        assert_eq!(vuze["has_credentials"], true);
        assert_eq!(
            vuze["settings"]["endpoint"],
            "http://vuze.local:9091/transmission"
        );
        assert_eq!(vuze["settings"][media]["tags"].as_array().unwrap().len(), 1);
        assert!(vuze["settings"][other].is_null());
        assert_eq!(
            scalar(
                &conn,
                &format!(
                    "SELECT count(*) FROM providers p JOIN provider_scopes s ON p.id=s.provider_id
                     WHERE s.media_type='{media}' AND s.implementation IN ('usenetdownloadstation','vuze')
                     AND typeof(p.credentials)='blob' AND instr(p.credentials,cast('PRIVATE_' AS BLOB))=0"
                )
            )
            .await,
            2
        );

        // Changing password on a subsequent export raises a blocking conflict instead of overwriting.
        let changed = edit(
            &path,
            "UPDATE DownloadClients SET Settings=json_set(Settings,'$.password','PRIVATE_ROTATED') WHERE Id=1;",
        )
        .await;
        let conflict =
            snapshots::import_with_providers(&db, app, changed, false, Some(&key)).await?;
        assert!(!conflict.applied && conflict.conflicts == 1);
        assert!(!serde_json::to_string(&conflict)?.contains("PRIVATE_"));
        assert!(
            conflict
                .provider_conflicts
                .iter()
                .any(|c| c.table == "DownloadClients" && c.source_id == 1 && c.blocking)
        );
    }
    Ok(())
}

#[tokio::test]
async fn issue_900_client_fields_reconstruct_both_domains() -> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let scratch = Sandbox::new();
    let key = CredentialKey::from_hex(&"67".repeat(32)).unwrap();
    let db = Arc::new(destination(&scratch.0.join("parity900.db")).await);
    let mut api = hrrdarr::providers::router(db.clone(), None);
    for (app, media) in [(Application::Sonarr, "tv"), (Application::Radarr, "movies")] {
        let tv = media == "tv";
        let (cat, imp, dir, recent, older) = if tv {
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
        let rows = vec![
            (
                "Flood",
                "FloodSettings",
                json!({
                    "tags": [media, "hd"],
                    "postImportTags": ["done", "archived"],
                    "destination": format!("/flood/{media}"),
                    "additionalTags": [0, 1, 6],
                    "username": "PRIVATE_U",
                    "password": "PRIVATE_P"
                }),
            ),
            (
                "RTorrent",
                "RTorrentSettings",
                json!({
                    (cat): media,
                    (recent): 0,
                    (older): 1,
                    "username": "PRIVATE_U",
                    "password": "PRIVATE_P"
                }),
            ),
            (
                "TorrentBlackhole",
                "TorrentBlackholeSettings",
                json!({
                    "torrentFolder": format!("/fictional/in/{media}"),
                    "watchFolder": format!("/fictional/out/{media}"),
                    "readOnly": false,
                    "saveMagnetFiles": true,
                    "magnetFileExtension": ".mgn"
                }),
            ),
            (
                "TorrentDownloadStation",
                "DownloadStationSettings",
                json!({
                    (cat): media,
                    (dir): format!("share/{media}"),
                    "username": "PRIVATE_U",
                    "password": "PRIVATE_P"
                }),
            ),
            (
                "Vuze",
                "TransmissionSettings",
                json!({
                    (cat): media,
                    (imp): format!("{media}-done"),
                    "username": "PRIVATE_U",
                    "password": "PRIVATE_P"
                }),
            ),
        ];
        let path = scratch.0.join(format!("p900-{media}.db"));
        let bytes = torrent_archive(&path, app, rows).await?;
        let report =
            snapshots::import_with_providers(&db, app, bytes.clone(), false, Some(&key)).await?;
        assert!(
            report.applied && report.provider_conflicts.is_empty(),
            "{report:?}"
        );
        let replay = snapshots::import_with_providers(&db, app, bytes, false, Some(&key)).await?;
        assert!(replay.applied && replay.mapped == 0 && replay.provider_conflicts.is_empty());

        let resp = api
            .call(
                Request::get(format!("/api/v1/providers?media_type={media}")).body(Body::empty())?,
            )
            .await
            .unwrap();
        let page: Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1 << 20).await?)?;
        let items = page["items"].as_array().unwrap();
        let find = |kind: &str| {
            items
                .iter()
                .find(|p| p["settings"]["implementation"] == kind)
                .unwrap()
        };
        let flood = &find("flood")["settings"][media];
        assert_eq!(flood["category"], media);
        assert_eq!(flood["extra_tags"], json!(["hd"]));
        assert_eq!(flood["imported_category"], "done");
        assert_eq!(flood["extra_imported_tags"], json!(["archived"]));
        assert_eq!(flood["directory"], format!("/flood/{media}"));
        assert_eq!(flood["additional_tags"], json!([0, 1, 6]));

        let rt = &find("rtorrent")["settings"][media];
        assert_eq!(rt["recent_priority"], "very_low");
        assert_eq!(rt["older_priority"], "low");

        let bh = &find("torrentblackhole")["settings"];
        assert_eq!(bh["read_only"], false);
        assert_eq!(bh["magnet_file_extension"], ".mgn");

        let dsm = &find("downloadstation")["settings"][media];
        assert_eq!(dsm["category"], media);
        assert_eq!(dsm["directory"], format!("share/{media}"));

        let vuze = &find("vuze")["settings"][media];
        assert_eq!(vuze["imported_category"], format!("{media}-done"));
    }
    Ok(())
}

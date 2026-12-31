use super::*;
use hrrdarr::{notifications::store::Store, providers::CredentialKey};
use std::sync::Arc;

#[tokio::test]
async fn pinned_notifications_are_private_scoped_and_replay_safe() -> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let files = Sandbox::new();
    let store = Store {
        db: Arc::new(Database::open_local(files.0.join("library.db")).await?),
        key: Some(Arc::new(CredentialKey::from_hex(&"ab".repeat(32)).unwrap())),
    };
    let c = store.db.connect().await?;
    for (app, base, version, implementation, settings, secret) in [
        (
            Application::Sonarr,
            TV,
            241,
            "Telegram",
            r#"{"botToken":"TOKEN_PRIVATE","chatId":"123","sendSilently":true,"metadataLinks":[0,2],"linkPreview":2,"futureOption":"VALUE_PRIVATE"}"#,
            "bot_token",
        ),
        (
            Application::Radarr,
            MOVIES,
            243,
            "Webhook",
            r#"{"url":"https://example.org/hook","method":2,"username":"user","password":"TOKEN_PRIVATE","headers":[{"key":"X-Test","value":"HEADER_PRIVATE"}]}"#,
            "password",
        ),
    ] {
        let sql = format!("{base} UPDATE VersionInfo SET Version={version}; DROP TABLE IF EXISTS DownloadClients;
            CREATE TABLE Tags(Id INTEGER,Label TEXT); INSERT INTO Tags VALUES(4,'watch');
            CREATE TABLE Notifications(Id INTEGER,Name TEXT,Implementation TEXT,Settings TEXT,OnGrab INTEGER,OnDownload INTEGER,Tags TEXT);
            INSERT INTO Notifications VALUES(7,'Alerts','{implementation}','{settings}',1,1,'[4]'),(9,'Missing tag','{implementation}','{settings}',1,1,'[100]'),(8,'Other','Unknown','{{}}',1,0,NULL);");
        let bytes = fixture(&files, &format!("{version}.db"), &sql).await;
        let before = count(&c, "SELECT count(*) FROM notifications").await;
        assert!(
            snapshots::import_with_providers(&store.db, app, bytes.clone(), false, None)
                .await
                .is_err()
        );
        assert_eq!(
            count(&c, "SELECT count(*) FROM notifications").await,
            before
        );
        for dry in [true, false, false] {
            let report = snapshots::import_with_providers(
                &store.db,
                app,
                bytes.clone(),
                dry,
                store.key.as_deref(),
            )
            .await
            .unwrap();
            assert_eq!(report.applied, !dry, "{report:?}");
            assert!(!format!("{report:?}").contains("PRIVATE"));
            assert!(report.unsupported.iter().any(|u| u.table == "Notifications"
                && u.columns.iter().any(|s| s.contains("Implementation"))));
            if version == 241 {
                assert!(report.unsupported.iter().any(|u| {
                    u.table == "Notifications"
                        && u.columns
                            .iter()
                            .any(|s| s == "Settings (unsupported fields)")
                }));
            }
            assert_eq!(
                count(&c, "SELECT count(*) FROM notifications").await,
                before + i64::from(!dry)
            );
        }
        let n = store
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|n| n.implementation == implementation.to_lowercase())
            .unwrap();
        assert!(!n.enabled);
        let tags =
            n.tv.as_ref()
                .map(|s| &s.tag_ids)
                .or_else(|| n.movies.as_ref().map(|s| &s.tag_ids))
                .unwrap();
        let media = if version == 241 { "tv" } else { "movies" };
        assert_eq!(
            tags,
            &[count(
                &c,
                &format!("SELECT id FROM tags WHERE label='watch' AND media_type='{media}'")
            )
            .await]
        );
        assert_eq!(n.revision, 1);
        assert!(!format!("{n:?}").contains("PRIVATE"));
        if version == 241 {
            assert!(n.tv.as_ref().unwrap().triggers.on_import && n.movies.is_none());
            assert_eq!(serde_json::json!(n.settings["send_silently"]), true);
        } else {
            assert!(n.movies.as_ref().unwrap().triggers.on_grab && n.tv.is_none());
            assert_eq!(serde_json::json!(n.settings["method"]), "PUT");
        }
        let runtime = store.runtime(&c, &n.id.to_string()).await.unwrap().unwrap();
        assert_eq!(runtime.secrets[secret], "TOKEN_PRIVATE");
        if version == 243 {
            assert_eq!(runtime.secrets["headers"], "X-Test: HEADER_PRIVATE");
        } else {
            assert_eq!(serde_json::json!(n.settings["preview_link"]), "tvmaze");
        }
    }
    assert_eq!(count(&c, "SELECT count(*) FROM notifications WHERE credentials IS NOT NULL AND instr(credentials,'TOKEN_PRIVATE')=0").await, 2);
    Ok(())
}

use hrrdarr::providers::{ProviderSettings, blackhole};
use serde_json::json;
use std::os::unix::fs::{PermissionsExt, symlink};

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn isolated_directories_only_and_no_destructive_probe() {
    let root =
        Scratch(std::env::temp_dir().join(format!("blackhole-test-{}", uuid::Uuid::new_v4())));
    for parent in ["in", "out"] {
        for category in ["tv", "film"] {
            let dir = root.0.join(parent).join(category);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    symlink(root.0.join("out"), root.0.join("alias")).unwrap();
    let foreign = root.0.join("out/tv/foreign.mkv");
    std::fs::write(&foreign, b"must stay").unwrap();
    for kind in ["torrentblackhole", "usenetblackhole", "pneumatic"] {
        let mut settings = json!({"implementation":kind,"handoff_folder":root.0.join("in"),"watch_folder":root.0.join("out"),"tv":{"category":"tv"},"movies":{"category":"film"}});
        if kind == "torrentblackhole" {
            settings["save_magnet_files"] = json!(true);
        }
        let parsed: ProviderSettings = serde_json::from_value(settings.clone()).unwrap();
        let probe = blackhole::test(&parsed).await.unwrap();
        // The Kodi folder receives STRM files, unlike watch-only Blackhole folders.
        assert_eq!(probe.read_only, kind != "pneumatic");
        assert_eq!(probe.domains.len(), 2);
        for path in ["in", "out/tv", "alias", "out/../out", "missing"] {
            let mut bad = settings.clone();
            bad["watch_folder"] = json!(root.0.join(path));
            assert!(
                blackhole::test(&serde_json::from_value(bad).unwrap())
                    .await
                    .is_err(),
                "{path}"
            );
        }
        for category in ["tv", "TV", "../escape", ".", ""] {
            let mut bad = settings.clone();
            bad["movies"]["category"] = json!(category);
            assert!(
                blackhole::test(&serde_json::from_value(bad).unwrap())
                    .await
                    .is_err(),
                "{category}"
            );
        }
    }
    assert_eq!(std::fs::read(&foreign).unwrap(), b"must stay");
    assert_eq!(std::fs::read_dir(root.0.join("in/tv")).unwrap().count(), 0);
}

#[tokio::test]
async fn blackhole_query_enforces_pagination_and_domain_isolation_for_usenet_and_pneumatic() {
    use hrrdarr::{api::MediaDomain, providers::qbittorrent::DownloadQuery};
    let root =
        Scratch(std::env::temp_dir().join(format!("blackhole-query-{}", uuid::Uuid::new_v4())));
    for parent in ["in", "out"] {
        for category in ["tv", "film"] {
            let dir = root.0.join(parent).join(category);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let provider = uuid::Uuid::new_v4();
    for kind in ["usenetblackhole", "pneumatic"] {
        let settings: ProviderSettings = serde_json::from_value(json!({
            "implementation": kind,
            "handoff_folder": root.0.join("in"),
            "watch_folder": root.0.join("out"),
            "tv": {"category": "tv"},
            "movies": {"category": "film"}
        }))
        .unwrap();
        for domain in [MediaDomain::Tv, MediaDomain::Movies] {
            let page = blackhole::query(
                provider,
                &settings,
                &DownloadQuery {
                    domain,
                    offset: 0,
                    limit: 50,
                    imported: false,
                },
            )
            .await
            .unwrap();
            assert_eq!(page.domain, domain);
            assert!(page.items.is_empty());
            assert_eq!(page.next_offset, None);
            // Invalid limits and `imported: true` are rejected cleanly without touching disk.
            for bad in [
                DownloadQuery {
                    domain,
                    offset: 0,
                    limit: 0,
                    imported: false,
                },
                DownloadQuery {
                    domain,
                    offset: 0,
                    limit: 501,
                    imported: false,
                },
                DownloadQuery {
                    domain,
                    offset: 0,
                    limit: 10,
                    imported: true,
                },
            ] {
                assert!(blackhole::query(provider, &settings, &bad).await.is_err());
            }
        }
    }
}

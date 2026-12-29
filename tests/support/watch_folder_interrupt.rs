//! Runs as a child of the library tests to exercise the private handoff at a
//! deterministic short write. A per-process file-size limit never affects peers.
use super::*;
use rustix::process::{Resource, Rlimit, setrlimit};
use std::{
    fs as disk,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::PathBuf,
};

const CHILD: &str = "HRRDARR_OWNED_WATCH_FOLDER_INTERRUPT";
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = disk::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn killed_mid_write_leaves_only_a_complete_claim_and_never_republishes() {
    let child = std::env::var(CHILD)
        .ok()
        .map(|s| Uuid::parse_str(&s).unwrap());
    let job = child.unwrap_or_else(Uuid::new_v4);
    let root = std::env::temp_dir().join(format!("watch-interrupt-{job}"));
    let _scratch = child.is_none().then(|| {
        disk::create_dir(&root).unwrap();
        let guard = Scratch(root.clone());
        for name in ["requests/tv", "watch/tv"] {
            let category = root.join(name);
            disk::create_dir_all(&category).unwrap();
            disk::set_permissions(category, disk::Permissions::from_mode(0o700)).unwrap();
        }
        guard
    });
    let settings = serde_json::from_value(serde_json::json!({
        "implementation":"torrentblackhole", "handoff_folder":root.join("requests"),
        "watch_folder":root.join("watch"), "tv":{"category":"tv"}, "movies":null,
        "save_magnet_files":true
    }))
    .unwrap();
    let provider = Uuid::from_u128(42);
    let http = super::super::http::HttpClient::new().unwrap();
    let operation = http.operation(provider).unwrap();
    let prepared = prepare_source(
        provider,
        &operation,
        &settings,
        MediaTarget::Episode(1),
        ReleaseSource::Torrent {
            source: AddSource::Magnet(format!(
                "magnet:?xt=urn:btih:{}&dn={}",
                "b".repeat(40),
                "x".repeat(8192)
            )),
            options: Default::default(),
            title: "Harbor.S01E01.1080p.WEB-DL".into(),
        },
    )
    .await
    .unwrap();
    if child.is_some() {
        // Writing the claim (<2 KiB) succeeds. The payload crosses the limit
        // mid-write; Linux delivers SIGXFSZ before any Rust cleanup can run.
        for (resource, bytes) in [(Resource::Core, 0), (Resource::Fsize, 2048)] {
            setrlimit(
                resource,
                Rlimit {
                    current: Some(bytes),
                    maximum: Some(bytes),
                },
            )
            .unwrap();
        }
        let result = submit(provider, &settings, prepared).await;
        // Some test launchers inherit an ignored SIGXFSZ; the second write
        // then returns EFBIG. Exit without running any destructors in that case.
        assert!(matches!(
            result,
            Err(SubmissionError {
                error: Error::Unstable,
                ..
            })
        ));
        std::process::exit(89);
    }
    // A mount lost after preparation is not an invitation to create a new
    // folder or publish via a stale descriptor.
    for path in ["requests/tv", "watch/tv"] {
        let mount = root.join(path);
        let offline = root.join("offline");
        let retry = prepare_source(
            provider,
            &operation,
            &settings,
            MediaTarget::Episode(2),
            ReleaseSource::Torrent {
                source: AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "1".repeat(40))),
                options: Default::default(),
                title: "Harbor.S01E02.1080p.WEB-DL".into(),
            },
        )
        .await
        .unwrap();
        disk::rename(&mount, &offline).unwrap();
        let error = submit(provider, &settings, retry).await.unwrap_err();
        assert!(matches!(error.error, Error::Folder(_)), "{:?}", error.error);
        assert!(!mount.exists());
        disk::rename(&offline, &mount).unwrap();
        assert_eq!(disk::read_dir(root.join("requests/tv")).unwrap().count(), 0);
    }
    let name = module_path!().split_once("::").unwrap().1;
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(format!(
            "{name}::killed_mid_write_leaves_only_a_complete_claim_and_never_republishes"
        ))
        .stdout(std::process::Stdio::null())
        .env(CHILD, job.to_string())
        .status()
        .unwrap();
    assert!(
        status.signal() == Some(25) || status.code() == Some(89),
        "{status}"
    );
    let id = token(&prepared.identity).unwrap();
    let handoff = root.join("requests/tv");
    let claim = handoff.join(format!(".hrrdarr-{id}.claim"));
    assert!(claim.is_file());
    assert_eq!(disk::read_dir(&handoff).unwrap().count(), 1);
    assert_eq!(
        reconcile(provider, &settings, &prepared.identity)
            .await
            .unwrap(),
        Reconciliation::NotObserved
    );
    assert!(
        refresh(provider, &settings, MediaDomain::Tv)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(submit(provider, &settings, prepared).await.is_err());
    assert_eq!(disk::read_dir(handoff).unwrap().count(), 1);
    assert!(claim.is_file());
}

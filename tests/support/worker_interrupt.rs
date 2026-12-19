//! A real second process, with its own async runtime and local DB ownership.
//! The parent supplies a disposable DB and a loopback fixture origin.
use hrrdarr::{commands, db::Database, metadata::MetadataClient, providers};
use std::{path::Path, sync::Arc, time::Duration};

const DB: &str = "HRRDARR_OWNED_INTERRUPTION_DB";
const ORIGIN: &str = "HRRDARR_OWNED_INTERRUPTION_ORIGIN";
const SAB: &str = "HRRDARR_OWNED_INTERRUPTION_SAB";

#[tokio::test]
async fn owned_worker_child() {
    let Some(database) = std::env::var_os(DB) else {
        return; // Only the parent process sets the scratch DB and fixture origin.
    };
    let origin = std::env::var(ORIGIN).unwrap();
    assert!(origin.starts_with("http://127.0.0.1:"));
    let metadata = Arc::new(MetadataClient::with_origins(&origin, &origin).unwrap());
    let db = Arc::new(Database::open_local(&database).await.unwrap());
    let publication = std::env::var_os(SAB).is_some();
    let fixture = if publication { "22" } else { "11" };
    let key = Arc::new(providers::CredentialKey::from_hex(&fixture.repeat(32)).unwrap());
    let (_, client) = providers::router_with_refresh(db.clone(), Some(key));
    if publication {
        // Stop driving work at the first durable post-publication failure in both domains.
        let driver = commands::start_driven_with_metadata(db.clone(), client, metadata)
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        loop {
            if !driver.step().await.unwrap() {
                // File operations finish outside the worker iteration. A short
                // idle interval is expected before their journal is polled.
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            let published = c
                .query(
                    "SELECT count(*) FROM download_processing d
                     JOIN rss_candidate_imports i ON i.candidate_id=d.candidate_id
                     JOIN import_journal j ON j.operation_id=i.operation_id
                     WHERE j.phase='published' AND d.error_code='import_failed'",
                    (),
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap();
            if published == 2 {
                let path = Path::new(&database);
                std::fs::write(path.with_extension("published"), "both").unwrap();
                return std::future::pending::<()>().await;
            }
        }
    }
    let _worker = commands::start_with_metadata(db, client, metadata)
        .await
        .unwrap();
    std::future::pending::<()>().await;
}

pub(super) fn start(path: &Path, origin: &str, sab: bool) -> tokio::process::Child {
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    // The same child runs inside two consolidated suites. libtest omits the crate name.
    let (_, module) = module_path!().split_once("::").unwrap();
    command
        .arg("--exact")
        .arg(format!("{module}::owned_worker_child"))
        .arg("--nocapture")
        .stdout(std::process::Stdio::null())
        .env(DB, path)
        .env(ORIGIN, format!("{origin}/"))
        .env_remove(SAB)
        .kill_on_drop(true);
    if sab {
        command.env(SAB, "1");
    }
    command.spawn().unwrap()
}

pub(super) async fn kill_owner(mut child: tokio::process::Child, path: &Path) {
    assert!(
        child.try_wait().unwrap().is_none(),
        "worker exited before interruption"
    );
    let Err(error) = Database::open_local(path).await else {
        panic!("a competing worker opened the active database")
    };
    assert!(
        error
            .to_string()
            .contains("already owned or cannot be locked"),
        "{error}"
    );
    tokio::time::timeout(Duration::from_secs(10), child.kill())
        .await
        .unwrap()
        .unwrap();
    assert!(!child.wait().await.unwrap().success());
}

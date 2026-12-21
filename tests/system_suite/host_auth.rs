//! Host authentication: the operator boundary around application keys, session lifetime,
//! sign-in limits and cookie scope. Shares the real installed-identity fixture with
//! `application_credentials`.
use super::application_credentials::{Fixture, Scratch, value};
use hrrdarr::backup;
use reqwest::{
    Method, StatusCode,
    header::{COOKIE, ORIGIN},
};
use serde_json::json;

fn scratch(name: &str) -> (Scratch, std::path::PathBuf) {
    let root =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-{name}-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("library.db");
    (root, path)
}

/// A backup holds the administrator's password hash. Downloading one and staging a restore
/// would let a native key install its own administrator, so both need the signed-in operator.
#[tokio::test]
async fn a_native_key_alone_never_reads_or_replaces_backups() {
    let (_root, path) = scratch("key-backup");
    let server = Fixture::start(&path).await;
    let admin = server.admin(Some(&path)).await;
    let key = server.issue(&admin, "native", 0).await;
    let backup = backup::create_backup(
        &server.db,
        backup::BackupType::Manual,
        backup::BackupLimits::command(),
    )
    .await
    .unwrap();
    let id = &backup.backup.id;
    let keyed = |method: Method, path: String| {
        server
            .client
            .request(method, format!("{}{path}", server.origin))
            .header(ORIGIN, &server.origin)
            .header("x-api-key", &key)
            .header("content-type", "application/json")
    };
    let refused = [
        (
            Method::GET,
            format!("/api/v1/system/backups/{id}/download"),
            String::new(),
        ),
        (
            Method::POST,
            format!("/api/v1/system/backups/{id}/restore"),
            "{}".into(),
        ),
        (
            Method::DELETE,
            format!("/api/v1/system/backups/{id}"),
            String::new(),
        ),
        (
            Method::POST,
            "/api/v1/system/restore/upload".into(),
            "not an archive".into(),
        ),
        (
            Method::DELETE,
            "/api/v1/system/restore".into(),
            String::new(),
        ),
        (
            Method::PUT,
            "/api/v1/system/backup-settings".into(),
            json!({"revision":1,"folder":null,"interval_days":7,"retention_days":28}).to_string(),
        ),
    ];
    for (method, path, body) in &refused {
        let response = keyed(method.clone(), path.clone())
            .body(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(value_of(response).await["error"]["code"], "request_refused");
    }
    // Nothing was staged, removed or changed by the refused requests.
    let pending = value(
        keyed(Method::GET, "/api/v1/system/restore".into())
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(pending["pending"], serde_json::Value::Null);
    // Listing stays available to automation (names, not contents) and still has the archive.
    let listed = value(
        keyed(Method::GET, "/api/v1/system/backups".into())
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(listed.to_string().contains(id.as_str()));
    // The same key alongside the signed-in operator downloads the archive.
    let download = keyed(Method::GET, format!("/api/v1/system/backups/{id}/download"))
        .header(COOKIE, &admin.cookie)
        .header("x-csrf-token", &admin.csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), StatusCode::OK);
    assert!(!download.bytes().await.unwrap().is_empty());
    // A session on its own downloads it too.
    let session = server
        .get(&format!("/api/v1/system/backups/{id}/download"))
        .header(COOKIE, &admin.cookie)
        .header("x-csrf-token", &admin.csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(session.status(), StatusCode::OK);
}

async fn value_of(response: reqwest::Response) -> serde_json::Value {
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

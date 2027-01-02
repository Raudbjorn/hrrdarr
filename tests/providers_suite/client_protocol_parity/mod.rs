//! Loopback protocol and persistence regressions for issue #900:
//! Tribler full support, 7 partial torrent clients, and per-torrent daemon seed limits.
use axum::{Router, body::Body, http::Request};
use hrrdarr::{commands, db::Database};
use serde_json::Value;
use std::path::PathBuf;
use tower_service::Service;
use uuid::Uuid;

mod clients;
mod daemons;
#[path = "../../support/paired_rss_seed.rs"]
pub(super) mod paired_rss_seed;
mod seed_limits;

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-p900-{tag}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn sample_torrent() -> (String, Vec<u8>) {
    let info =
        b"d6:lengthi8e4:name10:Harbor.mkv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae";
    let hash: String = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, info)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let bytes = [
        b"d8:announce17:http://t.invalid/4:info".as_slice(),
        info,
        b"e",
    ]
    .concat();
    (hash, bytes)
}

pub(super) async fn api_call(
    api: &Router,
    method: &str,
    path: &str,
    body: &Value,
    expect: u16,
) -> Value {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = api.clone().call(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(status, expect, "{method} {path}: {parsed}");
    parsed
}

pub(super) async fn push_and_submit(
    api: &Router,
    db: &Database,
    driver: &commands::Driver,
    push: &Value,
) {
    let accepted = api_call(api, "POST", "/api/v1/release-push", push, 202).await;
    let id = accepted["id"].as_str().unwrap();
    let conn = db.connect().await.unwrap();
    for _ in 0..12 {
        let _ = driver.step().await.unwrap();
        let mut rows = conn
            .query("SELECT status FROM rss_candidates WHERE id=?", [id])
            .await
            .unwrap();
        let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
        if status == "observed" {
            return;
        }
        assert!(
            matches!(status.as_str(), "pending" | "prepared"),
            "unexpected candidate status {status}"
        );
    }
    panic!("release push {id} did not reach grabbed");
}

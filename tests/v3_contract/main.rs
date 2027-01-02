//! Pinned operation inventories and application-specific HTTP contract tests.
mod activity;
mod api_only_auth;
mod autobrr_push;
mod catalog;
mod clients;
mod companion_activity;
mod companion_roundtrips;
mod headless_admin;
mod library;
mod providers;
mod signalr;
mod system;
use std::collections::BTreeSet;

fn manifest_operations(domain: &str) -> BTreeSet<String> {
    // The public controller table is the versioned operation manifest. Compare it to a
    // digest computed independently from the pinned OpenAPI methods, even in offline CI.
    let ledger = include_str!("../../docs/parity-ledger.md")
        .split_once("## December client contract crosswalk\n")
        .unwrap()
        .1
        .split_once("## December domain crosswalks\n")
        .unwrap()
        .0;
    let mut keys = BTreeSet::new();
    for row in ledger.lines().filter(|line| line.starts_with("| api.")) {
        let fields: Vec<_> = row.split('|').map(str::trim).collect();
        if fields[2] != domain {
            continue;
        }
        for entry in fields[8].split("; ") {
            let (methods, path) = entry.trim_matches('`').split_once(' ').unwrap();
            for method in methods.split(',') {
                assert!(
                    keys.insert(format!("{method} /api/v3/{path}")),
                    "duplicate {domain} {method} {path}"
                );
            }
        }
    }
    keys
}

fn check_inventory(domain: &str, variable: &str, expected_count: usize, expected_hash: &str) {
    let keys = manifest_operations(domain);
    assert_eq!(keys.len(), expected_count);
    if let Some(file) = std::env::var_os(variable) {
        let spec: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let mut actual = BTreeSet::new();
        for (path, item) in spec["paths"].as_object().unwrap() {
            if !path.starts_with("/api/v3/") {
                continue;
            }
            for method in item.as_object().unwrap().keys() {
                if matches!(
                    method.as_str(),
                    "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "trace"
                ) {
                    actual.insert(format!("{} {path}", method.to_ascii_uppercase()));
                }
            }
        }
        assert_eq!(keys, actual, "{variable} operation drift");
    }
    let mut hasher = ring::digest::Context::new(&ring::digest::SHA256);
    for key in keys {
        hasher.update(key.as_bytes());
        hasher.update(b"\n");
    }
    let hex: String = hasher
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(hex, expected_hash, "changed {domain} method/path set");
}

#[test]
fn sonarr_operation_inventory() {
    check_inventory(
        "TV",
        "SONARR_V3_OPENAPI",
        226,
        "75aab47f79dfb94980df908dbf2433645bf1671b196be591626e3ebeeb438b12",
    );
}

#[test]
fn radarr_operation_inventory() {
    check_inventory(
        "Movie",
        "RADARR_V3_OPENAPI",
        228,
        "a4d94ff7a2a0a51c31cce6ec38430c949984f23780ee3e305952fcedd58046f4",
    );
}

use std::{collections::HashSet, fs, path::Path};
use serde_json::Value;

fn manifest(name: &str) -> Value { serde_json::from_str(&fs::read_to_string(format!("tests/parity/{name}")).unwrap()).unwrap() }
fn exists(path: &str) -> bool { Path::new(path).is_file() }

#[test]
fn inventory_mappings_are_sound() {
    assert!(std::process::Command::new("python").args(["tests/parity/generate_inventory.py", "--check"]).status().unwrap().success());
    let inventory = manifest("sonarr-inventory.json"); let mappings = manifest("ultrasonic-mapping.json");
    let ids: HashSet<_> = inventory["items"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap()).collect();
    let mapped: Vec<_> = mappings["mappings"].as_array().unwrap().iter().map(|v| { assert!(!v["owner"].as_str().unwrap().is_empty()); assert!(v["ultrasonic_symbol"].as_str().unwrap().starts_with("Ultrasonic::")); assert!(v["evidence"]["source"].is_string()); assert!(exists(v["fixture"].as_str().unwrap())); assert!(!v["test"].as_str().unwrap().is_empty()); v["inventory_id"].as_str().unwrap() }).collect();
    assert_eq!(mapped.len(), ids.len()); assert_eq!(mapped.iter().collect::<HashSet<_>>().len(), mapped.len()); assert_eq!(mapped.into_iter().collect::<HashSet<_>>(), ids);
}
#[test]
fn provider_contracts_are_sound() {
    let contracts = manifest("provider-contracts.json"); let rows = contracts["providers"].as_array().unwrap(); let mut ids=HashSet::new();
    for row in rows { assert!(ids.insert(row["id"].as_str().unwrap())); assert!(exists(row["fixture"].as_str().unwrap())); assert!(!row["source"].as_str().unwrap().is_empty()); assert!(!row["test"].as_str().unwrap().is_empty()); }
    for batch in contracts["batches"].as_array().unwrap() { assert!(batch["members"].as_array().unwrap().len() <= 5); }
}

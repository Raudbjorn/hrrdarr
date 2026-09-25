use std::{collections::HashSet, fs, path::Path};
use serde_json::Value;

fn manifest(name: &str) -> Value { serde_json::from_str(&fs::read_to_string(format!("tests/parity/{name}")).unwrap()).unwrap() }
fn exists(path: &str) -> bool { Path::new(path).is_file() }
fn source_proves(evidence: &Value) -> bool {
    let source = evidence["source"].as_str().unwrap_or_default(); let symbol = evidence["symbol"].as_str().unwrap_or_default();
    let path = Path::new("../../.do-no-commit/Sonarr").join(source);
    path.is_file() && !symbol.is_empty() && fs::read_to_string(path).map(|text| text.contains(symbol)).unwrap_or(false)
}

fn validate(inventory: &Value, mappings: &Value, contracts: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    let items = inventory["items"].as_array().unwrap(); let mappings = mappings["mappings"].as_array().unwrap();
    let ids: HashSet<_> = items.iter().filter_map(|v| v["id"].as_str()).collect();
    if ids.len() != items.len() { errors.push("duplicate inventory id".into()); }
    let mapped: HashSet<_> = mappings.iter().filter_map(|v| v["inventory_id"].as_str()).collect();
    if mapped.len() != mappings.len() { errors.push("duplicate mapping".into()); }
    if ids != mapped { errors.push("missing or stale mapping".into()); }
    let mut symbols = HashSet::new();
    for row in mappings {
        let object = row.as_object().unwrap();
        if object.len() != 7 || object.contains_key("alias") { errors.push("alias mapping".into()); }
        let item = items.iter().find(|item| item["id"] == row["inventory_id"]);
        if item.is_none() || row["evidence"] != serde_json::json!({"source": item.unwrap()["source"], "symbol": item.unwrap()["symbol"]}) { errors.push("unproven mapping".into()); }
        if !exists(row["fixture"].as_str().unwrap_or_default()) || !symbols.insert(row["ultrasonic_symbol"].as_str().unwrap_or_default()) { errors.push("missing fixture or duplicate symbol".into()); }
    }
    let providers = contracts["providers"].as_array().unwrap(); let batches = contracts["batches"].as_array().unwrap();
    let provider_ids: HashSet<_> = providers.iter().filter_map(|v| v["id"].as_str()).collect();
    if provider_ids.len() != providers.len() { errors.push("duplicate provider".into()); }
    for provider in providers {
        if !exists(provider["fixture"].as_str().unwrap_or_default()) || !source_proves(&serde_json::json!({"source": provider["source"], "symbol": provider["implementation"]})) { errors.push("stale provider fixture or source".into()); }
        for evidence in ["protocol_evidence", "auth_evidence"] {
            let valid = provider[evidence].as_array().map(|rows| !rows.is_empty() && rows.iter().all(source_proves)).unwrap_or(false);
            if !valid { errors.push(format!("unproven {evidence}")); }
        }
        let valid_capabilities = provider["capability_evidence"].as_array().map(|rows| !rows.is_empty() && rows.iter().all(|capability| capability["evidence"].as_array().map(|evidence| !evidence.is_empty() && evidence.iter().all(source_proves)).unwrap_or(false))).unwrap_or(false);
        if !valid_capabilities { errors.push("unproven capability_evidence".into()); }
    }
    let mut members = HashSet::new(); let mut batch_ids = HashSet::new();
    for batch in batches {
        if !batch_ids.insert(batch["id"].as_str().unwrap_or_default()) { errors.push("duplicate batch".into()); }
        let rows = batch["members"].as_array().unwrap();
        if rows.is_empty() || rows.len() > 5 { errors.push("invalid batch size".into()); }
        for member in rows {
            let id = member.as_str().unwrap_or_default();
            if !provider_ids.contains(id) || !members.insert(id) { errors.push("stale or duplicate batch member".into()); }
        }
        let expected_modules: Vec<_> = rows.iter().filter_map(|id| providers.iter().find(|p| p["id"] == *id).map(|p| p["module"].clone())).collect();
        let expected_fixtures: Vec<_> = rows.iter().filter_map(|id| providers.iter().find(|p| p["id"] == *id).map(|p| p["fixture"].clone())).collect();
        let expected_role = match batch["family"].as_str().unwrap_or_default() { "indexer" => "indexers", "download_client" => "download_clients", "notification" => "notifications", "import_list" => "import_lists", "metadata" => "metadata", _ => "" };
        if expected_modules.iter().any(|module| !module.as_str().unwrap_or_default().starts_with(&format!("src/providers/{expected_role}/"))) { errors.push("invalid canonical module owner".into()); }
        if batch["module_globs"].as_array().unwrap() != expected_modules.as_slice() || batch["fixture_globs"].as_array().unwrap() != expected_fixtures.as_slice() { errors.push("stale batch fixture".into()); }
    }
    if members != provider_ids { errors.push("missing batch member".into()); }
    errors
}

#[test]
fn inventory_mappings_are_sound() {
    assert!(std::process::Command::new("python").args(["tests/parity/generate_inventory.py", "--check"]).status().unwrap().success());
    let inventory = manifest("sonarr-inventory.json"); let mappings = manifest("ultrasonic-mapping.json"); let contracts = manifest("provider-contracts.json");
    assert!(validate(&inventory, &mappings, &contracts).is_empty());
}

#[test]
fn manifest_validator_rejects_mapping_alias_fixture_and_batch_corruption() {
    let inventory = manifest("sonarr-inventory.json"); let mappings = manifest("ultrasonic-mapping.json"); let contracts = manifest("provider-contracts.json");
    let mut alias = mappings.clone(); alias["mappings"][0].as_object_mut().unwrap().insert("alias".into(), Value::String("legacy".into())); assert!(!validate(&inventory, &alias, &contracts).is_empty());
    let mut fixture = contracts.clone(); fixture["providers"][0]["fixture"] = Value::String("tests/parity/fixtures/missing.json".into()); assert!(!validate(&inventory, &mappings, &fixture).is_empty());
    let mut batch = contracts.clone(); let member = batch["batches"][0]["members"][0].clone(); batch["batches"][0]["members"].as_array_mut().unwrap().push(member); assert!(!validate(&inventory, &mappings, &batch).is_empty());
}

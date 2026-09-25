use serde_json::Value;
use std::fs;
use std::path::Path;

#[test]
fn provider_contracts_are_sound() {
    let contracts: Value = serde_json::from_str(&fs::read_to_string("tests/parity/provider-contracts.json").unwrap()).unwrap();
    for provider in contracts["providers"].as_array().unwrap() {
        assert_eq!(provider["test"].as_str(), Some("provider_contracts::provider_contracts_are_sound"));
        assert!(Path::new(provider["fixture"].as_str().unwrap()).is_file());
        let fixture: Value = serde_json::from_str(&fs::read_to_string(provider["fixture"].as_str().unwrap()).unwrap()).unwrap();
        assert!(fixture["request"].is_object());
        assert!(fixture["response"].is_object());
        assert!(fixture["faults"].as_array().is_some_and(|faults| !faults.is_empty()));
        assert!(provider["capabilities"].as_array().is_some_and(|caps| !caps.is_empty()));
    }
}

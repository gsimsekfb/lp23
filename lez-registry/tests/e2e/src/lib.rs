//! Helpers shared by the standalone E2E integration tests.

/// Standalone LEZ v0.4.1 genesis configuration matching `scripts/localnet-sequencer.json`.
pub const STANDALONE_GENESIS_JSON: &str = include_str!("../../../scripts/localnet-sequencer.json");

/// Parses and returns the standalone genesis configuration JSON.
pub fn validate_standalone_genesis_json() -> serde_json::Value {
    serde_json::from_str(STANDALONE_GENESIS_JSON)
        .expect("scripts/localnet-sequencer.json must be valid JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_genesis_config_is_valid() {
        let cfg = validate_standalone_genesis_json();
        assert!(cfg["genesis"]["actions"].as_array().unwrap().len() >= 2);
        assert!(cfg["bedrock_config"]["channel_id"].as_str().is_some());
    }
}

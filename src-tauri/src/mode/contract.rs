//! Client contract: what is written into client files in proxy mode.
//!
//! The contract is determined by the routed provider and the local proxy address. On a switch
//! within proxy mode, if the new route's contract has the same digest as the current one, the
//! client files are neither read nor written and only the proxy's upstream changes; if it differs
//! (different exclusive fields, 1M marker on model aliases, display names, or a changed proxy
//! address), the client is rewritten first and then the route is published, within the same
//! operation.

use crate::live::engine::sha256_hex;
use serde_json::{json, Map, Value};

use crate::live::project::claude::ClaudeProjection;
use crate::live::project::gemini::GeminiProjection;
use crate::live::project::grok::GrokProjection;

use super::state::Contract;

pub const CONTRACT_VERSION: u32 = 1;

fn key_of(parts: &Value) -> String {
    sha256_hex(&serde_json::to_vec(parts).expect("contract parts serialize"))
}

/// Claude Code: the contract is the key fields and exclusive fields in the proxy projection.
/// Top-level key fields exist only in aggregation mode (`modelPicker`); when absent they are not
/// part of the digest, so the routing-mode contract is byte-for-byte the same as before.
pub fn claude(projection: &ClaudeProjection) -> Contract {
    let mut parts = json!({
        "app": "claude",
        "version": CONTRACT_VERSION,
        "env": sorted(&projection.env),
        "exclusive": sorted(&projection.exclusive),
    });
    if !projection.top.is_empty() {
        parts["top"] = sorted(&projection.top);
    }
    Contract {
        version: CONTRACT_VERSION,
        key: key_of(&parts),
        exclusive: projection.exclusive.clone(),
    }
}

/// Gemini CLI: proxy address, placeholder Key and the routed provider's model name (all in the
/// projection).
pub fn gemini(projection: &GeminiProjection) -> Contract {
    Contract {
        version: CONTRACT_VERSION,
        key: key_of(&json!({
            "app": "gemini",
            "version": CONTRACT_VERSION,
            "projection": projection.to_value(),
        })),
        exclusive: Map::new(),
    }
}

/// Grok Build: the routed provider's whole model table (address and Key already replaced with the
/// local proxy's). If the other keys in the model table (model name, window, reasoning summary,
/// etc.) differ, the client has to be changed too.
pub fn grok(projection: &GrokProjection) -> Contract {
    Contract {
        version: CONTRACT_VERSION,
        key: key_of(&json!({
            "app": "grokbuild",
            "version": CONTRACT_VERSION,
            "projection": projection.to_value(),
        })),
        exclusive: Map::new(),
    }
}

fn sorted(map: &Map<String, Value>) -> Value {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    Value::Array(
        entries
            .into_iter()
            .map(|(key, value)| json!([key, value]))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::project::claude::{proxy_projection, ProxyAuth};

    fn contract_for(row: Value, url: &str) -> Contract {
        claude(&proxy_projection(
            &ClaudeProjection::of(&row),
            url,
            ProxyAuth::FollowRow,
            None,
        ))
    }

    #[test]
    fn providers_with_the_same_client_view_share_a_contract() {
        let a = json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://a.example",
            "ANTHROPIC_AUTH_TOKEN": "sk-a",
            "ANTHROPIC_MODEL": "claude-sonnet-4-6"
        }});
        let b = json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://b.example",
            "ANTHROPIC_AUTH_TOKEN": "sk-b",
            "ANTHROPIC_MODEL": "claude-sonnet-4-6"
        }});
        assert_eq!(
            contract_for(a, "http://127.0.0.1:15721").key,
            contract_for(b, "http://127.0.0.1:15721").key
        );
    }

    #[test]
    fn exclusive_fields_and_the_proxy_address_change_the_contract() {
        let plain = json!({ "env": { "ANTHROPIC_AUTH_TOKEN": "sk" }});
        let artifact_off = json!({ "env": {
            "ANTHROPIC_AUTH_TOKEN": "sk",
            "CLAUDE_CODE_DISABLE_ARTIFACT": "1"
        }});
        let base = contract_for(plain.clone(), "http://127.0.0.1:15721");
        assert_ne!(
            base.key,
            contract_for(artifact_off, "http://127.0.0.1:15721").key
        );
        assert_ne!(base.key, contract_for(plain, "http://127.0.0.1:15722").key);
    }

    #[test]
    fn the_contract_ignores_map_order() {
        let first = json!({ "env": {
            "ANTHROPIC_AUTH_TOKEN": "sk",
            "CLAUDE_CODE_DISABLE_ARTIFACT": "1",
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS": "8192"
        }});
        let second = json!({ "env": {
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS": "8192",
            "CLAUDE_CODE_DISABLE_ARTIFACT": "1",
            "ANTHROPIC_AUTH_TOKEN": "sk"
        }});
        assert_eq!(
            contract_for(first, "http://127.0.0.1:15721").key,
            contract_for(second, "http://127.0.0.1:15721").key
        );
    }
}

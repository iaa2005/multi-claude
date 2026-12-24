//! Compatibility-period leftover cleanup: window values that older versions' whole-file writes
//! left in live, and that are harmful if they remain.
//!
//! Window keys are provider-exclusive fields and are normally cleared on switching away by "remove
//! only if the value is the same". Two kinds of leftovers cannot be proven to have been brought in
//! by the previous provider, so that rule cannot remove them:
//! - Default values older versions injected at write time (early Kimi and Codex OAuth rows do not
//!   have these keys);
//! - Values written as whole files by the old CLI, Lite or old GUI during the compatibility
//!   period, where the previous provider recorded by the new version is not necessarily the one
//!   they switched to.
//!
//! These values are larger than the next provider's real window, and keeping them would overflow
//! the window. What is frozen here are the (key, value) pairs MultiClaude itself has issued:
//! preset values and injected constants at the time of the refactor. Each direct-mode projection
//! removes exact matches from live, except keys the target provider writes itself (overwritten in
//! place by the target values).
//!
//! Timeouts and telemetry switches are not included: leftovers are harmless, and users quite
//! likely set them globally following vendor docs.

use serde_json::Value;

/// Leftovers in Claude Code's `env` (key, value MultiClaude has issued).
pub const CLAUDE_RESIDUE_ENV: &[(&str, &[&str])] = &[
    (
        "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
        &["262144", "372000", "983616"],
    ),
    (
        "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
        &["262144", "372000", "1000000"],
    ),
    ("CLAUDE_CODE_MAX_OUTPUT_TOKENS", &["131072"]),
];

/// The possible forms of a leftover value in JSON: presets write strings, a few old rows wrote
/// numbers.
pub fn residue_values(values: &[&str]) -> Vec<Value> {
    values
        .iter()
        .flat_map(|value| {
            let number = value.parse::<u64>().ok().map(Value::from);
            std::iter::once(Value::String((*value).to_string())).chain(number)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::floor;
    use serde_json::json;

    #[test]
    fn residue_keys_are_provider_exclusive_fields() {
        for (key, _) in CLAUDE_RESIDUE_ENV {
            assert!(floor::CLAUDE_EXCLUSIVE_ENV.contains(key), "{key}");
        }
        let pairs: usize = CLAUDE_RESIDUE_ENV
            .iter()
            .map(|(_, values)| values.len())
            .sum();
        assert_eq!(pairs, 7, "the list is frozen");
    }

    #[test]
    fn residue_matches_string_and_number_spellings() {
        assert_eq!(
            residue_values(&["131072"]),
            vec![json!("131072"), json!(131072)]
        );
    }
}

//! Claude Code's direct-mode projection: provider row -> key fields and exclusive fields of
//! `settings.json`.
//!
//! The other keys in the row (plugins and hooks backfilled by older versions, timeout settings
//! brought in by deep links, etc.) are not projected: they belong to the user and the client, and
//! the new version only reads and writes them from live.

use std::path::Path;

use serde_json::{Map, Value};

use crate::live::floor;
use crate::live::patch::json::{ClearScope, JsonPatch};
use crate::live::patch::{KeyPath, LiveWriteError};
use crate::live::residue;

/// Old Bedrock API Key presets wrote the Key at the top-level `apiKey`; Claude Code reads this
/// variable.
const BEDROCK_BEARER_ENV: &str = "AWS_BEARER_TOKEN_BEDROCK";

/// The keys a provider owns in `settings.json`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClaudeProjection {
    /// Top-level key fields (`model`, `apiKeyHelper`, etc.).
    pub top: Map<String, Value>,
    /// Key fields in `env` (address, credentials, model names, protocol selectors).
    pub env: Map<String, Value>,
    /// Provider-exclusive fields in `env` (compatibility switches, window values).
    pub exclusive: Map<String, Value>,
}

impl ClaudeProjection {
    /// Extract the key fields and exclusive fields from a provider row (or the full configuration
    /// in the editor).
    ///
    /// Existing Bedrock API Key rows are converted here: when Bedrock is selected and there is a
    /// top-level `apiKey`, it is projected as `env.AWS_BEARER_TOKEN_BEDROCK` (if `env` already has
    /// it, that one wins). The row itself is not rewritten.
    pub fn of(settings: &Value) -> Self {
        let mut projection = Self::default();
        if let Some(root) = settings.as_object() {
            for (key, value) in root {
                if floor::claude_floor_top(key) {
                    projection.top.insert(key.clone(), value.clone());
                }
            }
        }
        if let Some(env) = settings.get("env").and_then(Value::as_object) {
            for (key, value) in env {
                if floor::claude_floor_env(key) {
                    projection.env.insert(key.clone(), value.clone());
                } else if floor::claude_exclusive_env(key) {
                    projection.exclusive.insert(key.clone(), value.clone());
                }
            }
        }

        if projection
            .env
            .get("CLAUDE_CODE_USE_BEDROCK")
            .is_some_and(is_truthy)
        {
            if let Some(key) = projection.top.shift_remove("apiKey") {
                projection
                    .env
                    .entry(BEDROCK_BEARER_ENV.to_string())
                    .or_insert(key);
            }
        }
        projection
    }

    fn set_entries(&self) -> Vec<(KeyPath, Value)> {
        let env = KeyPath::new(&["env"]);
        self.top
            .iter()
            .map(|(key, value)| (KeyPath::root().child(key), value.clone()))
            .chain(
                self.env
                    .iter()
                    .chain(&self.exclusive)
                    .map(|(key, value)| (env.child(key), value.clone())),
            )
            .collect()
    }
}

/// Switch to `target` using live as the base:
/// - Key fields: always cleared, then `target`'s are written;
/// - Exclusive fields: first remove those brought in by `prev` whose values have not been changed,
///   then write `target`'s;
/// - Leftover cleanup: remove harmful window values issued by older versions, except keys that
///   `target` writes itself.
///
/// `prev` is the provider that live currently corresponds to (the one the direct-mode pointer
/// points to); if there is none, only leftover cleanup is done.
pub fn direct_patch(prev: Option<&ClaudeProjection>, target: &ClaudeProjection) -> JsonPatch {
    let env = KeyPath::new(&["env"]);
    let outgoing = prev
        .into_iter()
        .flat_map(|prev| &prev.exclusive)
        .map(|(key, value)| (env.child(key), vec![value.clone()]));
    let residue = residue::CLAUDE_RESIDUE_ENV
        .iter()
        .map(|(key, values)| (env.child(key), residue::residue_values(values)));

    JsonPatch {
        clear: vec![
            ClearScope {
                parent: KeyPath::root(),
                is_floor: floor::claude_floor_top,
            },
            ClearScope {
                parent: env.clone(),
                is_floor: floor::claude_floor_env,
            },
        ],
        set: target.set_entries(),
        remove_if: outgoing.chain(residue).collect(),
        ..JsonPatch::default()
    }
}

/// Compute in memory what `settings.json` would look like after "switching to `target`", without
/// writing to disk. The editor display and switching use the same patch.
pub fn project_onto(
    path: &Path,
    live: &Value,
    prev: Option<&ClaudeProjection>,
    target: &ClaudeProjection,
) -> Result<Value, LiveWriteError> {
    let mut doc = live.clone();
    direct_patch(prev, target).apply_to(path, &mut doc)?;
    Ok(doc)
}

/// Save the key fields and exclusive fields back into the provider row: these two kinds of keys in
/// the row are replaced with those of `projection`, and all other content is kept as is (after a
/// downgrade, older versions use these rows as a whole).
///
/// For existing Bedrock API Key rows (top-level `apiKey`, no `AWS_BEARER_TOKEN_BEDROCK` in `env`),
/// the Key is still saved back at the top level: the projection moved it into `env`, and the
/// editor shows the one in `env`, but the old version's proxy reads only the top level, so if it
/// were saved into `env`, proxy mode would not find the Key after a downgrade.
pub fn store_into_row(row: &Value, projection: &ClaudeProjection) -> Value {
    let legacy = legacy_bedrock_shape(row, projection);
    let projection = legacy.as_ref().unwrap_or(projection);
    let mut row = if row.is_object() {
        row.clone()
    } else {
        Value::Object(Map::new())
    };
    let env = KeyPath::new(&["env"]);
    let patch = JsonPatch {
        clear: vec![
            ClearScope {
                parent: KeyPath::root(),
                is_floor: floor::claude_floor_top,
            },
            ClearScope {
                parent: env.clone(),
                is_floor: floor::claude_floor_env,
            },
            ClearScope {
                parent: env,
                is_floor: floor::claude_exclusive_env,
            },
        ],
        set: projection.set_entries(),
        ..JsonPatch::default()
    };
    if patch
        .apply_to(Path::new("provider settings"), &mut row)
        .is_err()
    {
        // The row's `env` is not an object: replace it entirely with the projected env.
        if let Some(root) = row.as_object_mut() {
            root.insert("env".to_string(), Value::Object(Map::new()));
        }
        patch
            .apply_to(Path::new("provider settings"), &mut row)
            .expect("env is an object now");
    }
    row
}

/// When the row uses the existing Bedrock API Key form and the saved-back content is still Bedrock
/// with a Key, put the Key back at the top-level `apiKey` (the reverse of the projection
/// conversion).
fn legacy_bedrock_shape(row: &Value, projection: &ClaudeProjection) -> Option<ClaudeProjection> {
    let legacy_row = row.get("apiKey").is_some()
        && row
            .get("env")
            .and_then(|env| env.get(BEDROCK_BEARER_ENV))
            .is_none();
    let bedrock = projection
        .env
        .get("CLAUDE_CODE_USE_BEDROCK")
        .is_some_and(is_truthy);
    if !legacy_row || !bedrock || projection.top.contains_key("apiKey") {
        return None;
    }
    let mut projection = projection.clone();
    let key = projection.env.shift_remove(BEDROCK_BEARER_ENV)?;
    projection.top.insert("apiKey".to_string(), key);
    Some(projection)
}

/// The credential placeholder written into the client in proxy mode. Older versions recognize the
/// takeover state only by this literal value, so it cannot be changed.
pub const PROXY_TOKEN_PLACEHOLDER: &str = "PROXY_MANAGED";

/// The stable model aliases in the proxy contract: the client only sees these names, and the proxy
/// maps them to real models.
///
/// Claude Code looks up the alias in its own model table to decide thinking parameters:
/// `claude-haiku-4-5` is treated as an old model whose thinking can be turned off, so the haiku
/// tier sends `thinking: disabled`, which upstreams that force thinking reject outright (#8118).
/// Aliases must keep up with current models.
const PROXY_HAIKU_ALIAS: &str = "claude-haiku-5-5";
const PROXY_SONNET_ALIAS: &str = "claude-sonnet-5";
const PROXY_OPUS_ALIAS: &str = "claude-opus-5";
const PROXY_FABLE_ALIAS: &str = "claude-fable-5";
// When writing to Claude Code, keep the uppercase form used in the documentation examples;
// parsing is case-insensitive.
pub(crate) const ONE_M_MARKER_FOR_CLIENT: &str = "[1M]";

/// How credentials are written in the proxy contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyAuth {
    /// If the routed provider's row has `ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_API_KEY`, write the
    /// placeholder under the same key name; if it has neither, write `ANTHROPIC_AUTH_TOKEN`.
    FollowRow,
    /// Managed accounts (Copilot, Codex, xAI): write only one key; having both triggers Claude
    /// Code's "Both ANTHROPIC_AUTH_TOKEN and ANTHROPIC_API_KEY set" warning (#4919).
    /// - The Codex family needs `ANTHROPIC_AUTH_TOKEN`; without it a sign-in prompt pops up
    ///   (#3784);
    /// - Copilot also uses `ANTHROPIC_AUTH_TOKEN` by default: an `ANTHROPIC_API_KEY` placeholder
    ///   triggers the custom key confirmation dialog, whose default option is to reject, after
    ///   which you are not signed in; it is used only when the form explicitly selects
    ///   `ANTHROPIC_API_KEY`, to avoid conflicting with the /login key (#1049).
    Managed { auth_token: bool },
}

/// In Stack mode, the model that all four of Claude Code's tier aliases point to: the first one in
/// the default provider's list (`mode::stack::claude_route_default`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackRoleModel<'a> {
    /// The Stack id published to the client; 1M models carry `[1M]`.
    pub id: &'a str,
    /// The model's own display name (without the provider name).
    pub name: &'a str,
}

/// Proxy contract: the key fields and exclusive fields of `settings.json` in proxy mode.
///
/// - Key fields: local proxy address, placeholder credentials, models written per role; all other
///   key fields (protocol selectors, cloud credentials, the `/model` selection, etc.) are always
///   cleared, otherwise Claude Code would bypass the proxy;
///   - Routing mode (`stack_default` is `None`): stable `claude-*` aliases, with display names
///     following the routed provider; the proxy maps the real models;
///   - Stack mode: all four tiers are written with the Stack id of `stack_default`, so requests go
///     straight to this model of the default provider;
/// - Exclusive fields: those of the routed provider. They take effect when the client sends
///   requests, and the proxy cannot add them on its behalf.
pub fn proxy_projection(
    route: &ClaudeProjection,
    proxy_url: &str,
    auth: ProxyAuth,
    stack_default: Option<StackRoleModel<'_>>,
) -> ClaudeProjection {
    let mut env = Map::new();
    env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        Value::String(proxy_url.to_string()),
    );
    let fields = match stack_default {
        Some(model) => stack_model_fields(model),
        None => proxy_model_fields(&route.env),
    };
    for (key, value) in fields {
        env.insert(key.to_string(), Value::String(value));
    }
    let placeholder = Value::String(PROXY_TOKEN_PLACEHOLDER.to_string());
    match auth {
        ProxyAuth::FollowRow => {
            let mut wrote_any = false;
            for key in ["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"] {
                if route.env.contains_key(key) {
                    env.insert(key.to_string(), placeholder.clone());
                    wrote_any = true;
                }
            }
            if !wrote_any {
                env.insert("ANTHROPIC_AUTH_TOKEN".to_string(), placeholder);
            }
        }
        ProxyAuth::Managed { auth_token } => {
            let key = if auth_token {
                "ANTHROPIC_AUTH_TOKEN"
            } else {
                "ANTHROPIC_API_KEY"
            };
            env.insert(key.to_string(), placeholder);
        }
    }
    ClaudeProjection {
        top: Map::new(),
        env,
        exclusive: route.exclusive.clone(),
    }
}

/// Model aliases and display names written per role.
///
/// Fallback order: haiku uses its own, then `ANTHROPIC_SMALL_FAST_MODEL`, then `ANTHROPIC_MODEL`;
/// sonnet and opus use their own, then `ANTHROPIC_MODEL`, then `ANTHROPIC_SMALL_FAST_MODEL`; fable
/// is not written if not configured (the mapping side downgrades fable->opus, same as official).
/// When the upstream model carries the 1M marker, the alias carries it too, so that Claude Code
/// computes the window as 1M.
fn proxy_model_fields(env: &Map<String, Value>) -> Vec<(&'static str, String)> {
    let default_model = env_string(env, "ANTHROPIC_MODEL");
    let small_fast_model = env_string(env, "ANTHROPIC_SMALL_FAST_MODEL");
    let haiku = env_string(env, "ANTHROPIC_DEFAULT_HAIKU_MODEL")
        .or(small_fast_model)
        .or(default_model);
    let sonnet = env_string(env, "ANTHROPIC_DEFAULT_SONNET_MODEL")
        .or(default_model)
        .or(small_fast_model);
    let opus = env_string(env, "ANTHROPIC_DEFAULT_OPUS_MODEL")
        .or(default_model)
        .or(small_fast_model);
    let fable = env_string(env, "ANTHROPIC_DEFAULT_FABLE_MODEL");

    let mut fields = Vec::with_capacity(9);
    let roles = [
        (
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
            PROXY_HAIKU_ALIAS,
            false,
            haiku,
        ),
        (
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
            PROXY_SONNET_ALIAS,
            true,
            sonnet,
        ),
        (
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
            PROXY_OPUS_ALIAS,
            true,
            opus,
        ),
        (
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
            PROXY_FABLE_ALIAS,
            true,
            fable,
        ),
    ];
    for (model_key, name_key, alias, supports_one_m, upstream) in roles {
        let Some(upstream) = upstream else {
            continue;
        };
        let mut client_model = alias.to_string();
        if supports_one_m && has_one_m_marker(upstream) {
            client_model.push_str(ONE_M_MARKER_FOR_CLIENT);
        }
        fields.push((model_key, client_model));
        let display_name = env_string(env, name_key)
            .map(str::to_string)
            .unwrap_or_else(|| {
                crate::proxy::model_mapper::strip_one_m_suffix_for_upstream(upstream)
                    .trim()
                    .to_string()
            });
        if !display_name.is_empty() {
            fields.push((name_key, display_name));
        }
    }
    if let Some(subagent) = env_string(env, "CLAUDE_CODE_SUBAGENT_MODEL") {
        fields.push(("CLAUDE_CODE_SUBAGENT_MODEL", subagent.to_string()));
    }
    fields
}

/// The four tiers in Stack mode: all are written with the same Stack id and the same display name.
/// The haiku tier has no 1M marker (same as the routing contract, where the haiku alias is written
/// without 1M; the id without the marker resolves to the same model). `CLAUDE_CODE_SUBAGENT_MODEL`
/// is not written: subagents follow the main model, i.e. the one the user selected in `/model`.
fn stack_model_fields(model: StackRoleModel<'_>) -> Vec<(&'static str, String)> {
    let haiku = model
        .id
        .strip_suffix(ONE_M_MARKER_FOR_CLIENT)
        .unwrap_or(model.id);
    let roles = [
        (
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
            haiku,
        ),
        (
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
            model.id,
        ),
        (
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
            model.id,
        ),
        (
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
            model.id,
        ),
    ];
    let name = model.name.trim();
    let mut fields = Vec::with_capacity(roles.len() * 2);
    for (model_key, name_key, id) in roles {
        fields.push((model_key, id.to_string()));
        if !name.is_empty() {
            fields.push((name_key, name.to_string()));
        }
    }
    fields
}

pub(crate) fn env_string<'a>(env: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    env.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(crate) fn has_one_m_marker(model: &str) -> bool {
    model
        .trim_end()
        .to_ascii_lowercase()
        .ends_with(crate::claude_desktop_config::ONE_M_CONTEXT_MARKER)
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project(live: &Value, prev: Option<&Value>, target: &Value) -> Value {
        let prev = prev.map(ClaudeProjection::of);
        project_onto(
            Path::new("settings.json"),
            live,
            prev.as_ref(),
            &ClaudeProjection::of(target),
        )
        .expect("project")
    }

    fn qwen() -> Value {
        json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://qwen.example",
            "ANTHROPIC_AUTH_TOKEN": "sk-qwen",
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "983616",
            "API_TIMEOUT_MS": "300000"
        }})
    }

    fn kimi() -> Value {
        json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://kimi.example",
            "ANTHROPIC_AUTH_TOKEN": "sk-kimi",
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "262144",
            "CLAUDE_CODE_DISABLE_ARTIFACT": "1"
        }})
    }

    #[test]
    fn projection_takes_key_and_exclusive_fields_only() {
        let row = json!({
            "model": "picked",
            "hooks": { "Stop": [] },
            "env": {
                "ANTHROPIC_BASE_URL": "https://a.example",
                "CLAUDE_CODE_USE_POWERSHELL_TOOL": "1",
                "ENABLE_TOOL_SEARCH": "true",
                "API_TIMEOUT_MS": "300000"
            }
        });
        let projection = ClaudeProjection::of(&row);
        assert_eq!(
            projection.top,
            json!({ "model": "picked" }).as_object().unwrap().clone()
        );
        assert_eq!(
            Value::Object(projection.env),
            json!({ "ANTHROPIC_BASE_URL": "https://a.example" })
        );
        assert_eq!(
            Value::Object(projection.exclusive),
            json!({ "ENABLE_TOOL_SEARCH": "true" })
        );
    }

    #[test]
    fn legacy_bedrock_api_key_becomes_the_bearer_env() {
        let legacy = json!({
            "apiKey": "legacy-key",
            "env": { "CLAUDE_CODE_USE_BEDROCK": "1", "AWS_REGION": "us-west-2" }
        });
        let projection = ClaudeProjection::of(&legacy);
        assert!(projection.top.is_empty());
        assert_eq!(projection.env[BEDROCK_BEARER_ENV], json!("legacy-key"));

        let both = json!({
            "apiKey": "stale",
            "env": { "CLAUDE_CODE_USE_BEDROCK": "1", BEDROCK_BEARER_ENV: "fresh" }
        });
        assert_eq!(
            ClaudeProjection::of(&both).env[BEDROCK_BEARER_ENV],
            json!("fresh")
        );

        // When Bedrock is not selected, the top-level apiKey is projected as is.
        let plain = json!({ "apiKey": "k" });
        assert_eq!(ClaudeProjection::of(&plain).top["apiKey"], json!("k"));
    }

    #[test]
    fn switching_replaces_key_fields_and_keeps_everything_else_in_place() {
        let live = json!({
            "model": "qwen-picked",
            "env": {
                "ANTHROPIC_BASE_URL": "https://qwen.example",
                "CLAUDE_CODE_USE_POWERSHELL_TOOL": "1",
                "ANTHROPIC_AUTH_TOKEN": "sk-qwen",
                "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "983616",
                "API_TIMEOUT_MS": "300000"
            },
            "hooks": { "Stop": [] }
        });
        let out = project(&live, Some(&qwen()), &kimi());
        assert_eq!(
            serde_json::to_string(&out).unwrap(),
            serde_json::to_string(&json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://kimi.example",
                    "CLAUDE_CODE_USE_POWERSHELL_TOOL": "1",
                    "ANTHROPIC_AUTH_TOKEN": "sk-kimi",
                    "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "262144",
                    "API_TIMEOUT_MS": "300000",
                    "CLAUDE_CODE_DISABLE_ARTIFACT": "1"
                },
                "hooks": { "Stop": [] }
            }))
            .unwrap()
        );
    }

    #[test]
    fn exclusive_fields_leave_only_when_unchanged() {
        let official = json!({ "env": {} });
        let live = json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://kimi.example",
            "CLAUDE_CODE_DISABLE_ARTIFACT": "1",
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "262144"
        }});
        assert_eq!(
            project(&live, Some(&kimi()), &official),
            json!({ "env": {} })
        );

        // The user changed it to 0 in live: not written by MultiClaude, so keep it.
        let edited = json!({ "env": { "CLAUDE_CODE_DISABLE_ARTIFACT": "0" } });
        assert_eq!(
            project(&edited, Some(&kimi()), &official),
            json!({ "env": { "CLAUDE_CODE_DISABLE_ARTIFACT": "0" } })
        );
    }

    #[test]
    fn gateway_compat_switches_reach_settings_json() {
        // Regression: auto mode's server-side classifier is supported only by the official
        // endpoint, so provider rows for gateway scenarios must carry
        // `CLAUDE_CODE_AUTO_MODE_SERVER=0` (the compatibility option the official docs give for
        // proxies and gateways). It was not previously in the exclusive fields list, so even when
        // written in the row it never reached settings.json.
        let gateway = json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://gw.example",
            "ANTHROPIC_AUTH_TOKEN": "sk-gw",
            "CLAUDE_CODE_AUTO_MODE_SERVER": "0"
        }});
        let live = json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://kimi.example",
            "ANTHROPIC_AUTH_TOKEN": "sk-kimi"
        }});
        let out = project(&live, Some(&kimi()), &gateway);
        assert_eq!(out["env"]["CLAUDE_CODE_AUTO_MODE_SERVER"], json!("0"));

        // Switching back to an official endpoint that does not carry it: the value was not
        // changed, so it goes away with the previous provider.
        let live = json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://gw.example",
            "ANTHROPIC_AUTH_TOKEN": "sk-gw",
            "CLAUDE_CODE_AUTO_MODE_SERVER": "0"
        }});
        let official = json!({ "env": { "ANTHROPIC_AUTH_TOKEN": "sk-official" } });
        assert_eq!(
            project(&live, Some(&gateway), &official)["env"].get("CLAUDE_CODE_AUTO_MODE_SERVER"),
            None
        );
    }

    #[test]
    fn residue_goes_but_the_targets_own_value_stays_in_place() {
        // 262144, injected into Kimi by older versions, is not in the previous provider's row:
        // leftover cleanup catches it.
        let live = json!({ "env": {
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "262144",
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW": 262144,
            "DEBUG": "1"
        }});
        let bare_kimi = json!({ "env": { "ANTHROPIC_BASE_URL": "https://kimi.example" } });
        assert_eq!(
            project(&live, Some(&bare_kimi), &json!({})),
            json!({ "env": { "DEBUG": "1" } })
        );

        // Switching to Qwen: it writes 983616 itself, so leftover cleanup must not delete it, and
        // it is not moved either.
        let live = json!({ "env": {
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "983616",
            "DEBUG": "1"
        }});
        let out = project(&live, None, &qwen());
        assert_eq!(
            out["env"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .map(String::as_str),
            Some("CLAUDE_CODE_MAX_CONTEXT_TOKENS")
        );
        assert_eq!(
            out["env"]["CLAUDE_CODE_MAX_CONTEXT_TOKENS"],
            json!("983616")
        );
    }

    #[test]
    fn user_window_values_that_cc_switch_never_sent_are_kept() {
        let live = json!({ "env": { "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "500000" } });
        assert_eq!(project(&live, None, &json!({})), live);
    }

    #[test]
    fn storing_into_a_row_keeps_its_other_content() {
        let row = json!({
            "hooks": { "Stop": [] },
            "apiKey": "legacy",
            "env": {
                "ANTHROPIC_BASE_URL": "https://old.example",
                "API_TIMEOUT_MS": "300000",
                "CLAUDE_CODE_DISABLE_ARTIFACT": "1"
            }
        });
        let edited = ClaudeProjection::of(&json!({ "env": {
            "ANTHROPIC_BASE_URL": "https://new.example",
            "ENABLE_TOOL_SEARCH": "true"
        }}));
        assert_eq!(
            store_into_row(&row, &edited),
            json!({
                "hooks": { "Stop": [] },
                "env": {
                    "ANTHROPIC_BASE_URL": "https://new.example",
                    "API_TIMEOUT_MS": "300000",
                    "ENABLE_TOOL_SEARCH": "true"
                }
            })
        );
        assert_eq!(
            store_into_row(&json!({ "env": "oops" }), &edited)["env"],
            json!({ "ANTHROPIC_BASE_URL": "https://new.example", "ENABLE_TOOL_SEARCH": "true" })
        );
    }

    #[test]
    fn a_legacy_bedrock_row_keeps_its_key_at_the_top_level() {
        let row = json!({
            "apiKey": "old-key",
            "env": { "CLAUDE_CODE_USE_BEDROCK": "1", "AWS_REGION": "us-east-1" }
        });
        let projected = ClaudeProjection::of(&row);
        assert_eq!(projected.env[BEDROCK_BEARER_ENV], "old-key");
        assert_eq!(store_into_row(&row, &projected), row, "round trip");

        // The Key was changed in the editor: the new value is still saved back at the top level.
        let mut edited = projected.clone();
        edited
            .env
            .insert(BEDROCK_BEARER_ENV.to_string(), json!("new-key"));
        let stored = store_into_row(&row, &edited);
        assert_eq!(stored["apiKey"], "new-key");
        assert!(stored["env"].get(BEDROCK_BEARER_ENV).is_none());

        // The Key was deleted, Bedrock is no longer used, or the row was already in env form:
        // save according to the projection.
        let mut removed = projected.clone();
        removed.env.shift_remove(BEDROCK_BEARER_ENV);
        assert!(store_into_row(&row, &removed).get("apiKey").is_none());
        let mut not_bedrock = projected.clone();
        not_bedrock.env.shift_remove("CLAUDE_CODE_USE_BEDROCK");
        let stored = store_into_row(&row, &not_bedrock);
        assert!(stored.get("apiKey").is_none());
        assert_eq!(stored["env"][BEDROCK_BEARER_ENV], "old-key");
        let env_row = json!({ "env": {
            "CLAUDE_CODE_USE_BEDROCK": "1",
            BEDROCK_BEARER_ENV: "env-key"
        }});
        assert_eq!(
            store_into_row(&env_row, &ClaudeProjection::of(&env_row)),
            env_row
        );
    }

    #[test]
    fn stack_mode_points_every_alias_at_the_default_model() {
        let row = json!({ "env": {
            "ANTHROPIC_AUTH_TOKEN": "sk",
            "ANTHROPIC_MODEL": "glm-5.2[1M]",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL": "glm-4.7-air",
            "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME": "ignored",
            "CLAUDE_CODE_SUBAGENT_MODEL": "glm-4.7-air"
        }});
        let route = ClaudeProjection::of(&row);
        let stacked = proxy_projection(
            &route,
            "http://127.0.0.1:15721",
            ProxyAuth::FollowRow,
            Some(StackRoleModel {
                id: "ccs-claude-z--glm-5.2[1M]",
                name: "GLM 5.2",
            }),
        );
        let env = |key: &str| stacked.env.get(key).and_then(Value::as_str);
        for role in ["SONNET", "OPUS", "FABLE"] {
            assert_eq!(
                env(&format!("ANTHROPIC_DEFAULT_{role}_MODEL")),
                Some("ccs-claude-z--glm-5.2[1M]")
            );
        }
        assert_eq!(
            env("ANTHROPIC_DEFAULT_HAIKU_MODEL"),
            Some("ccs-claude-z--glm-5.2")
        );
        for role in ["HAIKU", "SONNET", "OPUS", "FABLE"] {
            assert_eq!(
                env(&format!("ANTHROPIC_DEFAULT_{role}_MODEL_NAME")),
                Some("GLM 5.2")
            );
        }
        assert_eq!(env("CLAUDE_CODE_SUBAGENT_MODEL"), None);
        assert_eq!(env("ANTHROPIC_AUTH_TOKEN"), Some(PROXY_TOKEN_PLACEHOLDER));

        // Routing mode still writes the `claude-*` aliases and the subagent model from the row,
        // as before.
        let routed = proxy_projection(&route, "http://127.0.0.1:15721", ProxyAuth::FollowRow, None);
        assert_eq!(
            routed.env["ANTHROPIC_DEFAULT_SONNET_MODEL"],
            "claude-sonnet-5[1M]"
        );
        assert_eq!(routed.env["CLAUDE_CODE_SUBAGENT_MODEL"], "glm-4.7-air");
    }
}

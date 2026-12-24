//! Stack mode (called Stack in both the UI and the code).
//!
//! The UI offers either Stack mode or routing mode; internally both are proxy mode, and Stack mode
//! adds a switch ([`StackState::enabled`]). In Stack mode the provider list is additive: the
//! models of every (third-party) provider added are published to the client under ids with a
//! reserved prefix, and picking one sends requests straight to that provider. Requests without the
//! prefix go to the default provider (the proxy route), with no failover. Claude Code's four tier
//! aliases (startup default, background tasks, subagent aliases) all point to the first model in
//! the default provider's list ([`claude_route_default`]); which model is used day to day is the
//! user's choice in `/model`.
//!
//! - The member list and key registry live in `live-state.json` ([`StackState`]). Adding or
//!   removing a member is committed in the same operation as the client files
//!   (`controller::set_stack_member`); the default provider is also a member and can't be removed.
//! - Once assigned, a key belongs to that provider forever ([`allocate_key`]): clients keep
//!   sending ids they once picked, and if a key changed hands, old ids would silently go to
//!   another provider.
//! - An id with the reserved prefix that can't be decoded (not in Stack mode, member removed,
//!   provider deleted, key not registered) is always an error and never falls back to the default
//!   route ([`resolve`]): a fallback would answer with another provider's money and model, unseen
//!   by the user.
//! - Stack requests neither read nor write any routing state (circuit breaker, failover, "in use",
//!   proxy statistics); see `routing_state_enabled` in `proxy::forwarder`.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::app_config::AppType;
use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::DeviceStore;
use crate::live::project::claude::{env_string, has_one_m_marker, ONE_M_MARKER_FOR_CLIENT};
use crate::provider::{ClaudeStackModel, Provider, ONE_M_WINDOW};
use crate::proxy::model_mapper::strip_one_m_suffix_for_upstream;
use crate::services::provider::codex_client_catalog::StaleClients;

use super::state::{self, StackState};

/// Claude Code's Stack model id: `ccs-claude-<key>--<model>`. The id must contain `claude` to
/// appear in the `/model` picker, and must not start with `claude-` for the MAX window to apply.
const CLAUDE_PREFIX: &str = "ccs-claude-";
const CLAUDE_SEPARATOR: &str = "--";
/// Codex's Stack model id: `ccs-<key>/<model>`.
const CODEX_PREFIX: &str = "ccs-";
const CODEX_SEPARATOR: char = '/';
/// Claude Desktop's Stack model id: `claude-<role>-<key>--<model>`.
///
/// Deliberately different from Claude Code's `ccs-claude-*`: Desktop ids must pass
/// `claude_desktop_config::is_claude_safe_model_id`. The fail-all validator in Claude Desktop
/// 1.12603.1+ checks a role allowlist, and a single id that fails gets the **whole set** of models
/// rejected. So the role comes first, followed by the provider key and the model name.
const DESKTOP_PREFIX: &str = "claude-";
/// Role segments allowed in Desktop ids (including the trailing `-`), in fallback order. Must
/// match the fail-all validator's allowlist `["sonnet","opus","haiku","fable","mythos"]`; mythos
/// is not publicly released, so it is not exposed.
const DESKTOP_ROLES: [&str; 4] = ["sonnet-", "opus-", "haiku-", "fable-"];
/// The default role when none is configured.
pub const DESKTOP_DEFAULT_ROLE: &str = "sonnet";
/// The role used for every model published by aggregation.
///
/// Desktop offers an effort choice only for models it recognises: a table of official models
/// looked up by full id, plus the prefix rule `^(claude-)?(fable|mythos)(-|$)` (`L0t` / `R0t` in
/// app.asar). Aggregated ids carry hashes and can't be in that table, so only `claude-fable-…`
/// matches the prefix rule and gets low…max effort; with sonnet/opus/haiku the picker shows no
/// effort at all. The tier itself only affects Desktop's grouping and default description:
/// requests are routed by hash, not role.
pub const DESKTOP_AGGREGATED_ROLE: &str = "fable";

/// Maximum key length, only to keep model ids reasonably short.
const KEY_MAX_LEN: usize = 24;

/// The window assumed for Claude Code when `CLAUDE_CODE_MAX_CONTEXT_TOKENS` is not set.
pub const CLAUDE_DEFAULT_WINDOW: u64 = 200_000;

/// Apps that support Stack models.
pub fn supports_stack(app: &AppType) -> bool {
    matches!(
        app,
        AppType::Claude | AppType::Codex | AppType::ClaudeDesktop | AppType::ClaudeScience
    )
}

/// Claude Desktop and Claude Science share Desktop's model id format and publishing: both read
/// models from the same route table and fetch `/v1/models` through the `/claude-desktop` and
/// `/claude-science` gateways.
pub fn uses_desktop_ids(app: &AppType) -> bool {
    matches!(app, AppType::ClaudeDesktop | AppType::ClaudeScience)
}

/// Gives `provider` a key: a registered one is reused (after removing and re-adding a provider,
/// ids in old sessions stay valid); otherwise a new one is generated from the icon or name and
/// registered.
///
/// A new key is checked against every key in the registry, not just current members: keys of
/// removed and deleted providers stay reserved, so old ids are never sent to a newcomer.
pub fn allocate_key(stack: &mut StackState, provider: &Provider) -> String {
    if let Some(key) = stack.key_of(&provider.id) {
        return key.to_string();
    }
    // Custom icons are long base64 strings and make no sense as keys, so only built-in icon names
    // are used
    let icon = provider
        .icon
        .as_deref()
        .filter(|icon| !crate::services::provider::icon::is_custom_icon(icon));
    let base = [icon, Some(provider.name.as_str())]
        .into_iter()
        .flatten()
        .map(slug)
        .find(|candidate| !candidate.is_empty())
        .unwrap_or_else(|| {
            let id: String = slug(&provider.id)
                .chars()
                .filter(|c| *c != '-')
                .take(6)
                .collect();
            format!("p{id}")
        });
    let mut key = base.clone();
    let mut suffix = 2;
    while stack.keys.contains_key(&key) {
        key = format!("{base}-{suffix}");
        suffix += 1;
    }
    stack.keys.insert(key.clone(), provider.id.clone());
    key
}

/// Lowercase ASCII. Keeps only `[a-z0-9-]`, replaces everything else with `-`, collapses repeated
/// `-` and trims them from both ends. The result never contains `--` (the separator in Claude ids)
/// or `/` (the separator in Codex ids).
fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= KEY_MAX_LEN {
            break;
        }
    }
    out.trim_end_matches('-').to_string()
}

/// A Stack model id. For Claude it ends in `[1M]` when the upstream has a 1M window, which is what
/// makes Claude Code count it as 1M.
pub fn encode(app: &AppType, key: &str, model: &str, one_m: bool) -> String {
    match app {
        AppType::Codex => format!("{CODEX_PREFIX}{key}{CODEX_SEPARATOR}{model}"),
        AppType::ClaudeDesktop | AppType::ClaudeScience => {
            encode_desktop(key, DESKTOP_DEFAULT_ROLE, model)
        }
        _ => {
            let marker = if one_m { ONE_M_MARKER_FOR_CLIENT } else { "" };
            format!("{CLAUDE_PREFIX}{key}{CLAUDE_SEPARATOR}{model}{marker}")
        }
    }
}

/// Claude Desktop's Stack model id: `claude-<role>-k<6 digits>m<8 digits>`.
///
/// The digits are stable hashes of the provider key and the upstream model name. Real names must
/// **not** appear in the id: Desktop's gateway model check (`So` in app.asar) first matches ids
///  against a blocklist of third-party model names (deepseek, mimo, glm, qwen, kimi, gpt…) and
///  drops a match from the picker without an error, leaving only `picker = 0` in the log. That is
///  also why only digits are used: even hex could spell `abab`, which is on the blocklist. The
///  real name goes in `display_name` (Desktop's `labelOverride`), which is not checked.
///
/// A `role` outside the allowlist falls back to [`DESKTOP_DEFAULT_ROLE`]. 1M is not part of the
/// id; the `supports_1m` field of `/v1/models` expresses it.
pub fn encode_desktop(key: &str, role: &str, model: &str) -> String {
    format!(
        "{DESKTOP_PREFIX}{}-{DESKTOP_KEY_MARK}{:06}{DESKTOP_MODEL_MARK}{}",
        normalize_desktop_role(role),
        desktop_hash(key) % 1_000_000,
        desktop_model_digits(model),
    )
}

const DESKTOP_KEY_MARK: char = 'k';
const DESKTOP_MODEL_MARK: char = 'm';

/// FNV-1a: stable across processes and versions (`DefaultHasher` doesn't guarantee that), so ids
/// in old sessions still decode after a restart.
fn desktop_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The model name's hash segment (the same one [`encode_desktop`] writes into the id).
fn desktop_model_digits(model: &str) -> String {
    format!(
        "{:08}",
        desktop_hash(&model.trim().to_ascii_lowercase()) % 100_000_000
    )
}

/// The key's hash segment (the same one [`encode_desktop`] writes into the id).
fn desktop_key_digits(key: &str) -> String {
    format!("{:06}", desktop_hash(key) % 1_000_000)
}

/// Returns the matching role name from the allowlist (without the trailing `-`), or the default
/// role if there is none.
pub fn normalize_desktop_role(role: &str) -> &'static str {
    let wanted = role.trim().trim_end_matches('-').to_ascii_lowercase();
    DESKTOP_ROLES
        .iter()
        .map(|entry| entry.trim_end_matches('-'))
        .find(|bare| *bare == wanted)
        .unwrap_or(DESKTOP_DEFAULT_ROLE)
}

/// Strips a prefix case-insensitively and returns the byte offset where the rest starts, or `None`
/// if the prefix doesn't match.
fn strip_prefix_offset(haystack: &str, prefix: &str) -> Option<usize> {
    let head = haystack.as_bytes().get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix.as_bytes())
        .then_some(prefix.len())
}

/// Extracts the role segment (`sonnet`/`opus`/`haiku`/`fable`) from an aggregated Desktop id.
///
/// The role decides which tier the model fills in Claude Desktop (`anthropicFamilyTier`) and
/// whether the id passes the fail-all validator. An id that doesn't start with a role segment (a
/// misspelled name) falls back to the default role.
pub fn desktop_role(id: &str) -> &'static str {
    let Some(rest_start) = strip_prefix_offset(id, DESKTOP_PREFIX) else {
        return DESKTOP_DEFAULT_ROLE;
    };
    let rest = &id[rest_start..];
    DESKTOP_ROLES
        .iter()
        .find_map(|role| {
            strip_prefix_offset(rest, role).map(|_| normalize_desktop_role(&role[..role.len() - 1]))
        })
        .unwrap_or(DESKTOP_DEFAULT_ROLE)
}

/// The result of decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoded<'a> {
    /// No reserved prefix: a plain model name that takes the proxy route as before.
    Plain,
    /// Has the reserved prefix, but can't be split into a key and a model.
    Malformed,
    /// Has the reserved prefix. `model` may contain `/` and `--`: keys contain neither separator,
    /// so the id is split at the first one.
    Stack {
        key: &'a str,
        model: &'a str,
        /// The Claude id ends with the 1M marker.
        one_m: bool,
    },
}

/// Decodes a model id in the client's format. Claude: starts with `ccs-claude-`. Codex: starts
/// with `ccs-` and contains `/`.
pub fn decode<'a>(app: &AppType, id: &'a str) -> Decoded<'a> {
    let (rest, separator, one_m) = match app {
        AppType::ClaudeDesktop | AppType::ClaudeScience => return decode_desktop(id),
        AppType::Claude => {
            let Some(rest) = id.strip_prefix(CLAUDE_PREFIX) else {
                return Decoded::Plain;
            };
            let stripped = strip_one_m_suffix_for_upstream(rest);
            (stripped, CLAUDE_SEPARATOR, stripped.len() != rest.len())
        }
        AppType::Codex => {
            let Some(rest) = id.strip_prefix(CODEX_PREFIX) else {
                return Decoded::Plain;
            };
            if !rest.contains(CODEX_SEPARATOR) {
                return Decoded::Plain;
            }
            (rest, "/", false)
        }
        _ => return Decoded::Plain,
    };
    match rest.split_once(separator) {
        Some((key, model)) if !key.is_empty() && !model.is_empty() => {
            Decoded::Stack { key, model, one_m }
        }
        _ => Decoded::Malformed,
    }
}

/// Decodes an aggregated Claude Desktop id: `claude-<role>-<key>--<model>`.
///
/// Official model names (`claude-sonnet-5`, `claude-haiku-4-5`) also start with `claude-` and a
/// role but have no `--`, so they take the default route as plain names ([`Decoded::Plain`]). They
/// must not be treated as Malformed, or every official model would be rejected. A key never
/// contains `--` (guaranteed by [`slug`]), so the id is split at the **first** `--` and the model
/// name may contain more.
fn decode_desktop(id: &str) -> Decoded<'_> {
    let Some(rest_start) = strip_prefix_offset(id, DESKTOP_PREFIX) else {
        return Decoded::Plain;
    };
    let rest = &id[rest_start..];
    let Some(tail_start) = DESKTOP_ROLES
        .iter()
        .find_map(|role| strip_prefix_offset(rest, role))
    else {
        return Decoded::Plain;
    };
    let tail = &rest[tail_start..];
    let bytes = tail.as_bytes();
    // k + 6 digits + m + 8 digits. Official names (`claude-sonnet-5`,
    // `claude-haiku-4-5-20251001`) don't have this shape and are still treated as plain model
    // names.
    let shaped = bytes.len() == 16
        && bytes[0].eq_ignore_ascii_case(&(DESKTOP_KEY_MARK as u8))
        && bytes[7].eq_ignore_ascii_case(&(DESKTOP_MODEL_MARK as u8))
        && bytes[1..7].iter().all(u8::is_ascii_digit)
        && bytes[8..].iter().all(u8::is_ascii_digit);
    if !shaped {
        return Decoded::Plain;
    }
    // Desktop ids carry no 1M marker; the `supports_1m` field expresses it. The key and model are
    // both hash segments, which [`resolve`] matches against the member list.
    Decoded::Stack {
        key: &tail[1..7],
        model: &tail[8..],
        one_m: false,
    }
}

/// A model that a Claude Stack provider publishes to the client (Codex models are described by
/// catalog entries, see `codex_config::plan_codex_stack_catalog`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackModel {
    /// The id published to the client (with the reserved prefix).
    pub id: String,
    /// The model name sent upstream: the value configured in the row (it may carry `[1M]`, which
    /// is handled on forwarding just like in routed requests).
    pub upstream: String,
    /// The model's own display name (from the row, or the model name if unset), without the
    /// provider name.
    pub name: String,
    /// The name shown in the picker: `<display name>（<provider name>）`.
    pub display_name: String,
    /// The description shown in the picker.
    pub description: String,
    /// The upstream has a window of at least 1M (the id carries `[1M]`).
    pub one_m: bool,
    /// The upstream's window. The model's own value wins. Without one, a 1M model is 1M (or the
    /// row's `CLAUDE_CODE_MAX_CONTEXT_TOKENS` if that is larger); any other model takes the row's
    /// value, or 200K if there is none. For Desktop and Science an unset window is `0` (unknown).
    pub window: u64,
    /// `window` was entered by the user (on the model or in the row) rather than assumed by
    /// default.
    pub declared: bool,
}

/// The models a Claude row publishes: the Stack model list (`meta.stackModels`) if configured, and
/// nothing if that list was emptied. Without a list, the model mapping is used, that is
/// `ANTHROPIC_MODEL` and each `ANTHROPIC_DEFAULT_*_MODEL`, with the display name from the tier's
/// `*_MODEL_NAME`. Names are deduplicated after removing the 1M marker (one marked entry makes the
/// model 1M).
pub fn claude_models(key: &str, provider: &Provider) -> Vec<StackModel> {
    let listed = provider
        .meta
        .as_ref()
        .and_then(|meta| meta.stack_models.as_deref());
    let found = match listed {
        Some(list) => listed_models(list),
        None => claude_env(provider).map(mapped_models).unwrap_or_default(),
    };
    stack_models(key, provider, found)
}

/// The models a Claude Desktop row publishes: taken from its model routes
/// (`meta.claude_desktop_model_routes`), with ids from [`encode_desktop`]. `upstream` is the
/// route's upstream model name: Desktop ids carry no 1M marker, and `supports_1m` expresses it
/// separately.
///
/// The role is always [`DESKTOP_AGGREGATED_ROLE`], which is what makes Desktop offer an effort
/// choice. When several roles point to the same upstream model (all three MiMo tiers are
/// `mimo-v2.6-pro`), it is published once; otherwise the ids would collide or the picker would
/// show duplicates. Routes are sorted by id, so which tier is kept is deterministic.
pub fn desktop_models(key: &str, provider: &Provider) -> Vec<StackModel> {
    let Ok(routes) = crate::claude_desktop_config::proxy_model_routes(provider) else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    routes
        .into_iter()
        .filter_map(|route| {
            let upstream = strip_one_m_suffix_for_upstream(&route.upstream_model)
                .trim()
                .to_string();
            if !seen.insert(upstream.to_ascii_lowercase()) {
                return None;
            }
            let name = route
                .label_override
                .filter(|label| !label.trim().is_empty())
                .unwrap_or_else(|| upstream.clone());
            Some(StackModel {
                id: encode_desktop(key, DESKTOP_AGGREGATED_ROLE, &upstream),
                // In Desktop's picker the name line holds only the model; the provider goes on
                // the grey line below it (description).
                display_name: name.clone(),
                name,
                description: provider.name.clone(),
                upstream,
                one_m: route.supports_1m,
                window: route.context_window.unwrap_or(0),
                declared: route.context_window.is_some(),
            })
        })
        .collect()
}

/// A model to publish from a row (before the prefix is added).
struct Found {
    /// The model name without the 1M marker.
    model: String,
    /// The original value sent upstream (with the marker for 1M models).
    upstream: String,
    name: Option<String>,
    one_m: bool,
    /// The window entered on the model.
    window: Option<u64>,
}

/// Adds to `found`, deduplicated by the name without the 1M marker. One marked entry makes the
/// model 1M, and the marked spelling is then sent upstream; the first display name present is
/// used.
fn push_found(found: &mut Vec<Found>, upstream: &str, name: Option<String>, window: Option<u64>) {
    let model = strip_one_m_suffix_for_upstream(upstream).trim().to_string();
    if model.is_empty() {
        return;
    }
    let one_m = has_one_m_marker(upstream);
    match found.iter_mut().find(|entry| entry.model == model) {
        Some(entry) => {
            if one_m && !entry.one_m {
                entry.upstream = upstream.to_string();
                entry.one_m = true;
            }
            if entry.name.is_none() {
                entry.name = name;
            }
            entry.window = entry.window.or(window);
        }
        None => found.push(Found {
            model,
            upstream: upstream.to_string(),
            name,
            one_m,
            window,
        }),
    }
}

fn claude_env(provider: &Provider) -> Option<&Map<String, Value>> {
    provider
        .settings_config
        .get("env")
        .and_then(Value::as_object)
}

/// The models in the Stack model list (`meta.stackModels`).
fn listed_models(list: &[ClaudeStackModel]) -> Vec<Found> {
    let mut found = Vec::new();
    for entry in list {
        let raw = entry.model.trim();
        let model = strip_one_m_suffix_for_upstream(raw).trim();
        let upstream = if entry.one_m || has_one_m_marker(raw) {
            format!("{model}{ONE_M_MARKER_FOR_CLIENT}")
        } else {
            model.to_string()
        };
        let name = entry
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        let window = entry.context_window.filter(|window| *window > 0);
        push_found(&mut found, &upstream, name, window);
    }
    found
}

/// The models in the model mapping: `ANTHROPIC_MODEL` and each `ANTHROPIC_DEFAULT_*_MODEL`.
fn mapped_models(env: &Map<String, Value>) -> Vec<Found> {
    const ROLES: [(&str, Option<&str>); 5] = [
        ("ANTHROPIC_MODEL", None),
        (
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            Some("ANTHROPIC_DEFAULT_OPUS_MODEL_NAME"),
        ),
        (
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            Some("ANTHROPIC_DEFAULT_SONNET_MODEL_NAME"),
        ),
        (
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            Some("ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME"),
        ),
        (
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            Some("ANTHROPIC_DEFAULT_FABLE_MODEL_NAME"),
        ),
    ];
    let mut found = Vec::new();
    for (model_key, name_key) in ROLES {
        let Some(upstream) = env_string(env, model_key) else {
            continue;
        };
        let name = name_key.and_then(|name_key| env_string(env, name_key).map(str::to_string));
        push_found(&mut found, upstream, name, None);
    }
    found
}

/// Adds the prefix, display name and window to the models found (rules in [`StackModel::window`]).
/// A window entered on the model also decides the 1M marker: only 1M or more gets it.
fn stack_models(key: &str, provider: &Provider, found: Vec<Found>) -> Vec<StackModel> {
    let row_window = claude_env(provider)
        .and_then(|env| env.get("CLAUDE_CODE_MAX_CONTEXT_TOKENS"))
        .and_then(|value| match value {
            Value::Number(number) => number.as_u64(),
            Value::String(text) => text.trim().parse().ok(),
            _ => None,
        })
        .filter(|window| *window > 0);
    found
        .into_iter()
        .map(|found| {
            let name = found.name.unwrap_or_else(|| found.model.clone());
            let one_m = found
                .window
                .map_or(found.one_m, |window| window >= ONE_M_WINDOW);
            // A smaller row window doesn't affect the 1M marker: Claude Code still counts such a
            // model as 1M.
            let declared = found
                .window
                .or(row_window.filter(|window| !one_m || *window >= ONE_M_WINDOW));
            let window = declared.unwrap_or(if one_m {
                ONE_M_WINDOW
            } else {
                CLAUDE_DEFAULT_WINDOW
            });
            let upstream = match (found.window, one_m) {
                (None, _) => found.upstream,
                (Some(_), true) => format!("{}{ONE_M_MARKER_FOR_CLIENT}", found.model),
                (Some(_), false) => found.model.clone(),
            };
            StackModel {
                id: encode(&AppType::Claude, key, &found.model, one_m),
                display_name: display_name(&name, &provider.name),
                name,
                description: model_description(&found.model, window),
                upstream,
                one_m,
                window,
                declared: declared.is_some(),
            }
        })
        .collect()
}

/// The model ids a Codex row publishes: its model catalog, or just the row's `model` when no
/// catalog is configured. Display names and windows come from the catalog entries
/// (`codex_config::plan_codex_stack_catalog`).
pub fn codex_model_ids(key: &str, provider: &Provider) -> Vec<String> {
    let config = provider
        .settings_config
        .get("config")
        .and_then(Value::as_str)
        .unwrap_or("");
    crate::codex_config::codex_published_models(&provider.settings_config, config)
        .into_iter()
        .map(|model| encode(&AppType::Codex, key, &model, false))
        .collect()
}

/// A Stack model's display name in the picker: `<model display name>（<provider name>）`.
pub fn display_name(model: &str, provider_name: &str) -> String {
    format!("{model}（{provider_name}）")
}

/// A Stack model's description in the picker: `<upstream model name> · <window>`. The display name
/// may be the user's own and the id carries a prefix, so this is the only place that shows the
/// real upstream name. The provider is already in the display name and is not repeated. With an
/// unknown window (`0`) only the model name is written.
pub fn model_description(model: &str, window: u64) -> String {
    match window_label(window) {
        Some(window) => format!("{model} · {window}"),
        None => model.to_string(),
    }
}

/// Short form of a window: whole millions as `1M`, thousands as `256K`, and anything under a
/// thousand as is.
fn window_label(window: u64) -> Option<String> {
    match window {
        0 => None,
        w if w % 1_000_000 == 0 => Some(format!("{}M", w / 1_000_000)),
        w if w % 1_048_576 == 0 => Some(format!("{}M", w / 1_048_576)),
        w if w >= 1_000 => Some(format!("{}K", (w + 500) / 1_000)),
        w => Some(w.to_string()),
    }
}

/// The model ids a Stack provider publishes to the client. The catalog of the provider that is
/// Codex's route already forms the default route's catalog rows and isn't published again with a
/// prefix. The list of the provider that is Claude's route is published as usual (its first model
/// also fills the four tier aliases, see [`claude_route_default`]).
fn model_ids_of(app: &AppType, key: &str, provider: &Provider, route: bool) -> Vec<String> {
    match app {
        AppType::Claude => claude_models(key, provider)
            .into_iter()
            .map(|model| model.id)
            .collect(),
        AppType::ClaudeDesktop | AppType::ClaudeScience => desktop_models(key, provider)
            .into_iter()
            .map(|model| model.id)
            .collect(),
        AppType::Codex if !route => codex_model_ids(key, provider),
        _ => Vec::new(),
    }
}

/// A provider in the member list.
#[derive(Debug, Clone)]
pub struct Member {
    pub provider: Provider,
    pub key: String,
    /// This provider is the route (the default), see [`is_published`].
    pub route: bool,
    /// The model ids published to the client.
    pub model_ids: Vec<String>,
}

/// The members still present in the database, in the order they were added. Missing ones are
/// skipped (deleting a provider first removes it from the list, so one is left only if the
/// deletion then failed). `route` is the routed provider in proxy mode, or `None` outside it.
pub fn members(
    db: &Database,
    app: &AppType,
    stack: &StackState,
    route: Option<&str>,
) -> Result<Vec<Member>, AppError> {
    let mut members = Vec::with_capacity(stack.members.len());
    for id in &stack.members {
        let Some(key) = stack.key_of(id) else {
            log::warn!("{} 的 Stack 模型成员 {id} 没有登记 key，跳过", app.as_str());
            continue;
        };
        let Some(provider) = db.get_provider_by_id(id, app.as_str())? else {
            continue;
        };
        let route = route == Some(id.as_str());
        let model_ids = model_ids_of(app, key, &provider, route);
        members.push(Member {
            key: key.to_string(),
            provider,
            route,
            model_ids,
        });
    }
    Ok(members)
}

/// Whether this member publishes Stack models. Codex's route provider doesn't (its models are
/// already the default route's catalog rows); Claude's does. Both stay in the member list. The
/// contract, the Codex catalog, Claude Code's model discovery and the list sent to the frontend
/// all follow this rule.
pub fn is_published(member: &Member) -> bool {
    !member.route || !member.model_ids.is_empty()
}

/// The members that publish Stack models, in list order (see [`is_published`]). There are none
/// while Stack mode is off (routing mode): the list is kept and restored the next time Stack mode
/// is entered.
pub fn published_members(
    db: &Database,
    app: &AppType,
    stack: &StackState,
    route: Option<&str>,
) -> Result<Vec<Member>, AppError> {
    if !stack.enabled || stack.members.is_empty() || !supports_stack(app) {
        return Ok(Vec::new());
    }
    let mut members = members(db, app, stack, route)?;
    members.retain(is_published);
    Ok(members)
}

/// The models these Claude members publish to the client, in list order.
pub fn claude_published(members: &[Member]) -> Vec<StackModel> {
    members
        .iter()
        .flat_map(|member| claude_models(&member.key, &member.provider))
        .collect()
}

/// The models these members of any app publish to the client, in list order. Desktop and Claude
/// Code use different id formats, see [`encode_desktop`].
///
/// Desktop also needs deduplication across members: when two providers offer the same upstream
/// model (say, two relays that both have `deepseek-v4-pro`), only the one earlier in the list
/// publishes it, so the picker never shows two identical models. To use the other provider, change
/// the list order.
pub fn published_models(app: &AppType, members: &[Member]) -> Vec<StackModel> {
    published_by_member(app, members)
        .into_iter()
        .flatten()
        .collect()
}

/// Like [`published_models`], but grouped by member (in the same order as `members`), for the
/// frontend list.
fn published_by_member(app: &AppType, members: &[Member]) -> Vec<Vec<StackModel>> {
    let mut seen = std::collections::HashSet::new();
    members
        .iter()
        .map(|member| match app {
            AppType::ClaudeDesktop | AppType::ClaudeScience => {
                desktop_models(&member.key, &member.provider)
                    .into_iter()
                    .filter(|model| seen.insert(model.upstream.to_ascii_lowercase()))
                    .collect()
            }
            _ => claude_models(&member.key, &member.provider),
        })
        .collect()
}

/// The Stack models any app publishes right now: computed from the settled member list and route
/// in proxy mode, and none outside it.
pub fn published_now(db: &Database, app: AppType) -> Result<Vec<StackModel>, AppError> {
    let store = DeviceStore::for_device();
    let mode = state::mode_state(&store, app.as_str())?;
    if !mode.is_proxy() {
        return Ok(Vec::new());
    }
    let stack = state::stack(&store, app.as_str())?;
    Ok(published_models(
        &app,
        &published_members(db, &app, &stack, mode.proxy_route.as_deref())?,
    ))
}

/// The first model in the default (route) provider's list: in Stack mode Claude Code's four tier
/// aliases (startup default, background tasks, subagent aliases) all point to it. The list follows
/// the model mapping's order (`ANTHROPIC_MODEL` first), so a row without a list uses its main
/// model. `None` when the route provider is not among the publishing members (Stack mode is off,
/// or it has no models).
pub fn claude_route_default(members: &[Member]) -> Option<StackModel> {
    let route = members.iter().find(|member| member.route)?;
    claude_models(&route.key, &route.provider)
        .into_iter()
        .next()
}

/// Whether this app is in Stack mode (proxy mode with Stack on). An unreadable state counts as
/// not.
pub fn stack_mode_now(app: &AppType) -> bool {
    if !supports_stack(app) {
        return false;
    }
    state::stack_mode(&DeviceStore::for_device(), app.as_str()).unwrap_or_else(|error| {
        log::warn!(
            "读取 {} 的 Stack 模式失败，按不在处理: {error}",
            app.as_str()
        );
        false
    })
}

/// Whether the provider is in the Stack member list, in any mode.
pub fn is_member(app: &AppType, provider_id: &str) -> Result<bool, AppError> {
    if !supports_stack(app) {
        return Ok(false);
    }
    Ok(state::stack(&DeviceStore::for_device(), app.as_str())?.is_member(provider_id))
}

/// The Stack models Claude Code publishes right now: computed from the settled member list and
/// route in proxy mode, and none outside it.
pub fn claude_published_now(db: &Database) -> Result<Vec<StackModel>, AppError> {
    published_now(db, AppType::Claude)
}

/// The provider that a request for a chosen Stack model goes to.
#[derive(Debug, Clone)]
pub struct StackTarget {
    pub provider: Provider,
    /// The model name sent upstream.
    pub upstream_model: String,
    /// The prefixed id sent by the client (used only in logs).
    pub original_model: String,
}

/// Why an id with the reserved prefix can't be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StackMiss {
    /// The app is not in Stack mode (in routing mode the member list is kept, but nothing is
    /// published or forwarded).
    StackOff,
    /// The key isn't registered, or the id can't be split into a key and a model.
    Unknown,
    /// The provider was removed from the Stack member list.
    Removed,
    /// The provider was deleted from MultiClaude.
    Deleted,
}

impl StackMiss {
    /// The error message returned to the client.
    pub fn message(&self, model: &str) -> String {
        match self {
            Self::StackOff => format!(
                "聚合的模型 {model} 只能在聚合模式下使用，当前没有开启聚合模式，请在模型列表里重新选择 (Aggregated model {model} only works in Stack mode, which is off; pick a model from the model list again)"
            ),
            Self::Unknown => format!(
                "聚合的模型 {model} 在 MultiClaude 里不存在，请在模型列表里重新选择 (Aggregated model {model} is unknown to MultiClaude; pick a model from the model list again)"
            ),
            Self::Removed => format!(
                "聚合的模型 {model} 已从 MultiClaude 移除，请在模型列表里重新选择 (Aggregated model {model} was removed from MultiClaude; pick a model from the model list again)"
            ),
            Self::Deleted => format!(
                "聚合的模型 {model} 对应的供应商已删除，请在模型列表里重新选择 (The provider of aggregated model {model} was deleted; pick a model from the model list again)"
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Resolved {
    /// A plain model name that takes the proxy route as before.
    Plain,
    Hit(Box<StackTarget>),
    /// Has the reserved prefix but can't be resolved: an error, never a fallback to the default
    /// route. The same applies when the member list is empty.
    Miss(StackMiss),
}

/// Resolves the model id in a request. Without the reserved prefix no state is read and the routed
/// path is unchanged. Prefixed ids resolve only in Stack mode: routing mode keeps the member list,
/// but an old Stack id held by a client must not be forwarded to a provider in it.
pub fn resolve(
    db: &Database,
    store: &DeviceStore,
    app: &AppType,
    model: &str,
) -> Result<Resolved, AppError> {
    let (key, model_part, one_m) = match decode(app, model) {
        Decoded::Plain => return Ok(Resolved::Plain),
        Decoded::Malformed => return Ok(Resolved::Miss(StackMiss::Unknown)),
        Decoded::Stack { key, model, one_m } => (key, model, one_m),
    };
    if !state::stack_mode(store, app.as_str())? {
        return Ok(Resolved::Miss(StackMiss::StackOff));
    }
    let stack = state::stack(store, app.as_str())?;
    // In Desktop ids the key is a hash segment, matched against the registered keys.
    let desktop_key = uses_desktop_ids(app)
        .then(|| {
            stack
                .keys
                .keys()
                .find(|known| desktop_key_digits(known) == key)
                .cloned()
        })
        .flatten();
    let key = desktop_key.as_deref().unwrap_or(key);
    let Some(provider_id) = stack.keys.get(key) else {
        return Ok(Resolved::Miss(StackMiss::Unknown));
    };
    let provider = db.get_provider_by_id(provider_id, app.as_str())?;
    let Some(provider) = provider else {
        return Ok(Resolved::Miss(StackMiss::Deleted));
    };
    if !stack.is_member(provider_id) {
        return Ok(Resolved::Miss(StackMiss::Removed));
    }
    // Claude sends upstream the value configured in the row (it may carry the 1M marker), just as
    // mapped routed requests do. If the row no longer has the model, the name is sent as is and
    // the upstream decides whether to accept it. For Codex the id is the model name from the row.
    let upstream_model = match app {
        AppType::Claude => claude_models(key, &provider)
            .into_iter()
            .find(|published| {
                strip_one_m_suffix_for_upstream(&published.upstream).trim() == model_part
            })
            .map(|published| published.upstream),
        // In Desktop ids the model name is a hash too: it is looked up among the models this
        // provider publishes, ignoring the role segment, which is only a display tier in Desktop;
        // ids from old sessions must keep working after a tier change. If nothing matches (the
        // row no longer has the model) it is an error, since a hash can't be sent upstream as a
        // model name.
        AppType::ClaudeDesktop | AppType::ClaudeScience => {
            let Some(published) = desktop_models(key, &provider)
                .into_iter()
                .find(|published| desktop_model_digits(&published.upstream) == model_part)
            else {
                return Ok(Resolved::Miss(StackMiss::Unknown));
            };
            Some(published.upstream)
        }
        _ => None,
    }
    .unwrap_or_else(|| {
        if one_m {
            format!("{model_part}{ONE_M_MARKER_FOR_CLIENT}")
        } else {
            model_part.to_string()
        }
    });
    Ok(Resolved::Hit(Box::new(StackTarget {
        provider,
        upstream_model,
        original_model: model.to_string(),
    })))
}

/// For the frontend: a model published by a Stack provider.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StackModelView {
    /// The id published to the client (with the reserved prefix).
    pub id: String,
    /// The name shown in the picker: `<display name>（<provider name>）`.
    pub display_name: String,
    /// The model name sent upstream.
    pub upstream: String,
    /// 1M context capability (Desktop uses the `supports1m` field; the id carries no marker).
    pub supports_1m: bool,
    /// The window entered by the user, in tokens; `None` if unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// The tier this model fills (`anthropicFamilyTier`). Only Claude Desktop's aggregated ids
    /// carry a role; Claude Code ids have no tiers, so it is `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<&'static str>,
}

/// For the frontend: a provider in the member list.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StackMemberView {
    pub provider_id: String,
    /// The model ids published to the client.
    pub model_ids: Vec<String>,
    /// Details of the published models (display name, upstream name). Empty for Codex, whose
    /// models are described by catalog entries.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<StackModelView>,
    /// This provider is the default one (the proxy route). Claude's publishes as usual, and its
    /// first model also fills the four tier aliases. Codex's models are the default route's
    /// catalog rows, so `model_ids` is empty until another provider becomes the default and they
    /// are published with a prefix.
    pub route: bool,
}

/// For the frontend: Stack mode's state, member list and notices.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StackView {
    /// In Stack mode (proxy mode with Stack on).
    pub active: bool,
    pub members: Vec<StackMemberView>,
    /// Why the client can't see some or all Codex Stack models. `routeOwnsCatalog`: the route
    /// provider manages its own model catalog file, so Stack models aren't published. When the
    /// official provider is the route and the official model list hasn't been fetched yet,
    /// `officialModelsBundled`: Codex's bundled list is used for now (account-specific models may
    /// be missing); `officialModelsUnavailable`: Stack models are unavailable for now.
    /// `officialModelsOutdated`: the local Codex is too old and the fetched official list has no
    /// model it can select.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<&'static str>,
    /// When `notice` is `officialModelsBundled` or `officialModelsUnavailable`, the reason codes
    /// for the missing list: first for the official list (`noLogin`, `loginStale`,
    /// `loginIncomplete`, `noVersion`, `fetchFailed`, `invalidList`), then, when unavailable, for
    /// the bundled list (`noCli`, `cliFailed`, `nothingUsable`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notice_reasons: Vec<&'static str>,
    /// The Codex client still uses an old model list (the catalog it read at startup) and can't
    /// see the Stack models until it restarts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_clients: Option<StaleClients>,
    /// The catalog and login that `stale_clients` refers to (see
    /// `codex_client_catalog::revision`). If the catalog changes again under the same provider
    /// after the user dismisses the notice, this value changes and the frontend shows it again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_revision: Option<String>,
}

/// For the frontend: what each member publishes. `models` is filled only for Claude and Claude
/// Desktop; Codex models are described by catalog entries
/// (`codex_config::plan_codex_stack_catalog`) and aren't published here.
pub fn member_views(app: &AppType, members: &[Member]) -> Vec<StackMemberView> {
    let mut published = published_by_member(app, members).into_iter();
    members
        .iter()
        .map(|member| {
            let own = published.next().unwrap_or_default();
            let models = match app {
                AppType::Claude | AppType::ClaudeDesktop | AppType::ClaudeScience => own
                    .into_iter()
                    .map(|model| {
                        let tier = uses_desktop_ids(app).then(|| desktop_role(&model.id));
                        StackModelView {
                            id: model.id,
                            display_name: model.display_name,
                            upstream: model.upstream,
                            supports_1m: model.one_m,
                            context_window: model.declared.then_some(model.window),
                            tier,
                        }
                    })
                    .collect(),
                _ => Vec::new(),
            };
            // Desktop deduplicates across members, so the ids in the list must match what is
            // actually published.
            let model_ids = if uses_desktop_ids(app) {
                models.iter().map(|model| model.id.clone()).collect()
            } else {
                member.model_ids.clone()
            };
            StackMemberView {
                provider_id: member.provider.id.clone(),
                model_ids,
                models,
                route: member.route,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn provider(id: &str, name: &str, icon: Option<&str>, env: Value) -> Provider {
        let mut provider = Provider::with_id(
            id.to_string(),
            name.to_string(),
            json!({ "env": env }),
            None,
        );
        provider.icon = icon.map(str::to_string);
        provider
    }

    #[test]
    fn keys_come_from_the_icon_then_the_name() {
        let mut stack = StackState::default();
        let kimi = provider("a", "Kimi For Coding", Some("kimi"), json!({}));
        let named = provider("b", "My Relay 2.0!", None, json!({}));
        let chinese = provider("c1b2c3d4-e5f6", "智谱", None, json!({}));
        let blank_icon = provider("d", "DeepSeek", Some("  "), json!({}));
        let custom_icon = provider(
            "e",
            "Acme",
            Some("data:image/png;base64,iVBORw0KGgo="),
            json!({}),
        );

        assert_eq!(allocate_key(&mut stack, &kimi), "kimi");
        assert_eq!(allocate_key(&mut stack, &named), "my-relay-2-0");
        assert_eq!(allocate_key(&mut stack, &chinese), "pc1b2c3");
        assert_eq!(allocate_key(&mut stack, &blank_icon), "deepseek");
        assert_eq!(allocate_key(&mut stack, &custom_icon), "acme");
    }

    // =====================================================================
    // Claude Desktop aggregated ids
    // =====================================================================

    /// Generated ids must pass Claude Desktop's fail-all validator, or the whole set of models is
    /// rejected.
    #[test]
    fn desktop_ids_pass_the_fail_all_validator() {
        let cases = [
            encode_desktop("deepseek", DESKTOP_DEFAULT_ROLE, "deepseek-v4-flash"),
            encode_desktop("mimo", "opus", "mimo-v2.6-pro"),
            encode_desktop("anthropic", "haiku", "claude-haiku-4-5"),
            encode_desktop("a", "fable", "claude-fable-5"),
            // A role outside the allowlist falls back, and the generated id must still be valid.
            encode_desktop("a", "mythos", "whatever"),
            encode_desktop("a", "", "whatever"),
        ];
        for id in cases {
            assert!(
                crate::claude_desktop_config::is_claude_safe_model_id(&id),
                "id rejected by the fail-all validator: {id}"
            );
        }
    }

    /// Official model names also start with `claude-` and a role but have no `--`, so they must be
    /// treated as plain model names. Calling them Malformed would reject every official model.
    #[test]
    fn official_model_names_stay_plain_on_desktop() {
        for id in [
            "claude-sonnet-5",
            "claude-opus-5",
            "claude-haiku-4-5",
            "claude-fable-5",
            "claude-opus-4-8",
            "anthropic/claude-sonnet-5",
        ] {
            assert_eq!(
                decode(&AppType::ClaudeDesktop, id),
                Decoded::Plain,
                "official id was not treated as a plain model name: {id}"
            );
        }
    }

    /// Claude Desktop's gateway model check (`So` in app.asar, version 2.31226): an id containing
    /// a third-party model name is dropped entirely, leaving nothing in the picker. The blocklist
    /// and the pass conditions are copied here verbatim.
    fn passes_desktop_gateway_check(id: &str) -> bool {
        let blocked = regex::Regex::new(
            r"ark-code|astron|command-r|deepseek|doubao|gemini|gemma|glm|gpt|grok|hermes|hy3|kimi|lfm|\bling\b|llama|longcat|mimo|minimax|mistral|mixtral|moonshot|nemotron|openai|phi-|qianfan|qwen|tc-code|\bunic\b|yi-|stepfun|step-3|seed-|bytedance|hunyuan|granite|amazon\.nova|nova-|devstral|ministral|ernie|codex|arcee|trinity|abab|phi\d|\bk2\.|\bm2\.|jamba|arctic|solar|mercury|zamba|kat-coder|\bds-|dpsk",
        )
        .unwrap();
        let id = id.to_ascii_lowercase();
        !blocked.is_match(&id)
            && [
                "claude",
                "sonnet",
                "opus",
                "haiku",
                "fable",
                "mythos",
                "anthropic",
            ]
            .iter()
            .any(|word| id.contains(word))
    }

    /// Ids of third-party models must not contain real names, or Desktop's picker is empty
    /// (`picker = 0`).
    #[test]
    fn desktop_ids_pass_the_gateway_model_check() {
        for (key, model) in [
            ("deepseek", "deepseek-v4-pro"),
            ("xiaomimimo", "mimo-v2.6-pro"),
            ("zhipu", "glm-5"),
            ("qwen", "qwen3-coder-plus"),
            ("kimi", "kimi-k2.5"),
            ("openai", "gpt-5.5"),
        ] {
            for role in DESKTOP_ROLES {
                let id = encode_desktop(key, role, model);
                assert!(
                    passes_desktop_gateway_check(&id),
                    "dropped by Desktop: {id}"
                );
            }
        }
    }

    #[test]
    fn desktop_ids_round_trip() {
        let id = encode_desktop("deepseek", "opus", "deepseek-v4-flash");
        assert!(id.starts_with("claude-opus-k"), "{id}");
        assert_eq!(id.len(), "claude-opus-".len() + 16, "{id}");
        assert_eq!(
            decode(&AppType::ClaudeDesktop, &id),
            Decoded::Stack {
                key: &desktop_key_digits("deepseek"),
                model: &id[id.len() - 8..],
                one_m: false,
            }
        );
        // Stable: the same model from the same provider always gets the same id, so old sessions
        // work after a restart.
        assert_eq!(
            id,
            encode_desktop("deepseek", "opus", "  DeepSeek-V4-Flash ")
        );
    }

    /// Upper or lower case in the prefix and role doesn't affect decoding.
    #[test]
    fn desktop_decode_is_case_insensitive() {
        let id = encode_desktop("acme", "sonnet", "m1").to_ascii_uppercase();
        assert!(matches!(
            decode(&AppType::ClaudeDesktop, &id),
            Decoded::Stack { .. }
        ));
    }

    /// Ids of the wrong shape (the old `--` form, too few digits) are not ours and are treated as
    /// plain names.
    #[test]
    fn desktop_misshaped_ids_stay_plain() {
        for id in [
            "claude-sonnet-deepseek--deepseek-v4-pro",
            "claude-sonnet-k12345m12345678",
            "claude-sonnet-k123456m1234567x",
            "claude-sonnet-k123456m123456789",
        ] {
            assert_eq!(decode(&AppType::ClaudeDesktop, id), Decoded::Plain, "{id}");
        }
    }

    #[test]
    fn desktop_roles_normalize_to_the_whitelist() {
        assert_eq!(normalize_desktop_role("opus"), "opus");
        assert_eq!(normalize_desktop_role("opus-"), "opus");
        assert_eq!(normalize_desktop_role("  HAIKU "), "haiku");
        // mythos is in the validator's allowlist, but we don't publish it.
        assert_eq!(normalize_desktop_role("mythos"), DESKTOP_DEFAULT_ROLE);
        assert_eq!(normalize_desktop_role(""), DESKTOP_DEFAULT_ROLE);
    }

    /// The role segment is `anthropicFamilyTier`; reading it wrong shifts the whole tier.
    #[test]
    fn desktop_role_comes_from_the_id() {
        for role in DESKTOP_ROLES {
            let expected = normalize_desktop_role(role);
            let id = encode_desktop("acme", expected, "m");
            assert_eq!(desktop_role(&id), expected, "id: {id}");
        }
        // Official model names carry a role segment too, and it reads as their own tier.
        assert_eq!(desktop_role("claude-opus-5"), "opus");
        assert_eq!(desktop_role("claude-fable-5"), "fable");
        // Without a leading role segment (a misspelled name) the default tier is used.
        assert_eq!(desktop_role("claude-bogus-thing"), DESKTOP_DEFAULT_ROLE);
        assert_eq!(desktop_role("not-a-claude-id"), DESKTOP_DEFAULT_ROLE);
    }

    fn desktop_provider(id: &str, name: &str, routes: &[(&str, &str)]) -> Provider {
        let mut provider = provider(id, name, None, json!({}));
        let meta = provider.meta.get_or_insert_with(Default::default);
        for (route_id, model) in routes {
            meta.claude_desktop_model_routes.insert(
                route_id.to_string(),
                crate::provider::ClaudeDesktopModelRoute {
                    model: model.to_string(),
                    label_override: None,
                    supports_1m: None,
                    context_window: None,
                },
            );
        }
        provider
    }

    #[test]
    fn science_route_lists_each_upstream_model_once_under_the_provider() {
        let deepseek = desktop_provider(
            "ds",
            "DeepSeek",
            &[
                ("claude-fable-5", "deepseek-v4-pro"),
                ("claude-opus-5", "deepseek-v4-pro"),
                ("claude-sonnet-5", "deepseek-v4-pro"),
                ("claude-haiku-4-5", "deepseek-flash"),
            ],
        );
        let models = crate::claude_desktop_config::science_route_models(&deepseek).unwrap();
        let upstream: Vec<&str> = models.iter().map(|m| m.upstream.as_str()).collect();
        assert_eq!(upstream.len(), 2, "{upstream:?}");
        assert!(upstream.contains(&"deepseek-v4-pro") && upstream.contains(&"deepseek-flash"));
        for model in &models {
            assert!(model.id.starts_with("claude-"), "{}", model.id);
            assert_eq!(model.description, "DeepSeek");
        }
    }

    #[test]
    fn science_shares_desktop_ids() {
        assert!(supports_stack(&AppType::ClaudeScience));
        let id = encode(
            &AppType::ClaudeScience,
            "deepseek",
            "deepseek-v4-pro",
            false,
        );
        assert_eq!(
            id,
            encode(
                &AppType::ClaudeDesktop,
                "deepseek",
                "deepseek-v4-pro",
                false
            )
        );
        assert!(!matches!(
            decode(&AppType::ClaudeScience, &id),
            Decoded::Plain
        ));
    }

    fn desktop_member(key: &str, provider: Provider) -> Member {
        Member {
            model_ids: desktop_models(key, &provider)
                .into_iter()
                .map(|model| model.id)
                .collect(),
            key: key.to_string(),
            provider,
            route: false,
        }
    }

    /// End to end: Anthropic (API key) + DeepSeek + MiMo aggregated together.
    ///
    /// Claude and third-party models must appear side by side in Desktop's model list, and every
    /// id must pass app.asar's blocklist (`passes_desktop_gateway_check`), or the picker ends up
    /// with no models at all.
    #[test]
    fn desktop_aggregation_merges_anthropic_with_third_party() {
        let anthropic = desktop_provider(
            "anthropic-api",
            "Anthropic API",
            &[
                ("claude-opus-5", "claude-opus-5-5"),
                ("claude-sonnet-5", "claude-sonnet-5-5"),
                ("claude-haiku-4-5", "claude-haiku-5-5"),
            ],
        );
        let deepseek = desktop_provider(
            "deepseek",
            "DeepSeek",
            &[
                ("claude-opus-5", "deepseek-v4-pro"),
                ("claude-haiku-4-5", "deepseek-flash"),
            ],
        );
        let mimo = desktop_provider("mimo", "Xiaomi MiMo", &[("claude-opus-5", "mimo-v2.6-pro")]);

        let members = [
            desktop_member("anthropic", anthropic),
            desktop_member("deepseek", deepseek),
            desktop_member("mimo", mimo),
        ];
        let models = published_models(&AppType::ClaudeDesktop, &members);
        let labels: Vec<&str> = models.iter().map(|model| model.name.as_str()).collect();

        // 3 + 2 + 1: all three providers are published
        assert_eq!(models.len(), 6, "{labels:?}");
        // One list holds both Claude and third-party models
        for want in [
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "deepseek-v4-pro",
            "deepseek-flash",
            "mimo-v2.6-pro",
        ] {
            assert!(labels.contains(&want), "{want} missing from {labels:?}");
        }
        for model in &models {
            // Passes app.asar's blocklist: anything that fails never appears in the picker
            assert!(
                passes_desktop_gateway_check(&model.id),
                "Desktop would drop it: {}",
                model.id
            );
            // Real names must not appear in ids, since names are exactly what the blocklist
            // matches
            for word in ["deepseek", "mimo", "claude-opus-5-5"] {
                assert!(!model.id.contains(word), "id leaks {word}: {}", model.id);
            }
        }
    }

    /// Each provider's models resolve back to it by id, the hash segments don't distort the
    /// upstream names, and official model names aren't swallowed by aggregation.
    #[test]
    fn desktop_aggregation_routes_each_model_to_its_own_provider() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::at(dir.path());
        let db = Database::memory().unwrap();

        let anthropic = desktop_provider(
            "anthropic-api",
            "Anthropic API",
            &[
                ("claude-opus-5", "claude-opus-5-5"),
                ("claude-haiku-4-5", "claude-haiku-5-5"),
            ],
        );
        let deepseek = desktop_provider(
            "deepseek",
            "DeepSeek",
            &[
                ("claude-opus-5", "deepseek-v4-pro"),
                ("claude-haiku-4-5", "deepseek-flash"),
            ],
        );
        let mimo = desktop_provider("mimo", "Xiaomi MiMo", &[("claude-opus-5", "mimo-v2.6-pro")]);
        for row in [&anthropic, &deepseek, &mimo] {
            db.save_provider("claude-desktop", row).unwrap();
        }
        state::update(&store, |live| {
            let desktop = live.apps.entry("claude-desktop".to_string()).or_default();
            desktop.mode = Some(state::Mode::Proxy);
            let stack = &mut desktop.stack;
            stack.enabled = true;
            stack.members = ["anthropic-api", "deepseek", "mimo"]
                .map(str::to_string)
                .to_vec();
            for (key, provider_id) in [
                ("anthropic", "anthropic-api"),
                ("deepseek", "deepseek"),
                ("mimo", "mimo"),
            ] {
                stack.keys.insert(key.to_string(), provider_id.to_string());
            }
        })
        .unwrap();
        let fx = Fixture {
            _dir: dir,
            store,
            db,
        };

        for (key, provider_id, routes) in [
            (
                "anthropic",
                "anthropic-api",
                vec![
                    ("claude-opus-5", "claude-opus-5-5"),
                    ("claude-haiku-4-5", "claude-haiku-5-5"),
                ],
            ),
            (
                "deepseek",
                "deepseek",
                vec![
                    ("claude-opus-5", "deepseek-v4-pro"),
                    ("claude-haiku-4-5", "deepseek-flash"),
                ],
            ),
            ("mimo", "mimo", vec![("claude-opus-5", "mimo-v2.6-pro")]),
        ] {
            for (route_id, upstream) in routes {
                let id = encode_desktop(key, desktop_role(route_id), upstream);
                let (got_provider, got_upstream, original) =
                    hit(resolve_in(&fx, AppType::ClaudeDesktop, &id));
                assert_eq!(got_provider, provider_id, "{id}");
                assert_eq!(got_upstream, upstream, "{id}");
                assert_eq!(original, id);
            }
        }

        // Official model names still take the default route and aren't taken over by aggregation
        assert!(matches!(
            resolve_in(&fx, AppType::ClaudeDesktop, "claude-sonnet-5"),
            Resolved::Plain
        ));
    }

    /// Aggregated models are always published as the fable tier: Desktop offers effort for unknown
    /// ids only when they start with `claude-fable-…` (`R0t` in app.asar); other tiers get no
    /// effort in the picker.
    #[test]
    fn desktop_models_are_published_under_the_effort_capable_role() {
        let deepseek = desktop_provider(
            "ds",
            "DeepSeek",
            &[
                ("claude-opus-5", "deepseek-v4-pro"),
                ("claude-haiku-4-5", "deepseek-flash"),
            ],
        );
        let effort_capable = regex::Regex::new(r"^(?:claude-)?(?:fable|mythos)(?:-|$)").unwrap();
        let ids: Vec<String> = desktop_models("deepseek", &deepseek)
            .into_iter()
            .map(|model| model.id)
            .collect();
        assert_eq!(
            ids,
            vec![
                encode_desktop("deepseek", "fable", "deepseek-flash"),
                encode_desktop("deepseek", "fable", "deepseek-v4-pro"),
            ]
        );
        for id in &ids {
            assert!(effort_capable.is_match(id), "no effort picker for {id}");
        }
    }

    /// Several tiers pointing to one upstream model (all three MiMo tiers are the same) are
    /// published once.
    #[test]
    fn desktop_models_collapse_roles_sharing_an_upstream() {
        let mimo = desktop_provider(
            "mimo",
            "Xiaomi MiMo",
            &[
                ("claude-sonnet-5", "mimo-v2.6-pro"),
                ("claude-opus-5", "mimo-v2.6-pro"),
                ("claude-haiku-4-5", "MiMo-V2.6-Pro"),
            ],
        );
        let models = desktop_models("mimo", &mimo);
        assert_eq!(models.len(), 1, "{models:?}");
        assert_eq!(models[0].upstream, "MiMo-V2.6-Pro");
    }

    /// When two providers offer the same model, only the one earlier in the list publishes it, and
    /// the frontend list matches `/v1/models`.
    #[test]
    fn desktop_stack_does_not_publish_a_model_twice() {
        let members = vec![
            desktop_member(
                "claude",
                desktop_provider(
                    "1p",
                    "Claude 1P",
                    &[
                        ("claude-sonnet-5", "claude-sonnet-5"),
                        ("claude-opus-5", "claude-opus-5"),
                    ],
                ),
            ),
            desktop_member(
                "relay",
                desktop_provider(
                    "relay",
                    "Relay",
                    &[
                        ("claude-sonnet-5", "claude-sonnet-5"),
                        ("claude-haiku-4-5", "glm-5"),
                    ],
                ),
            ),
            desktop_member(
                "deepseek",
                desktop_provider("ds", "DeepSeek", &[("claude-opus-5", "deepseek-v4-pro")]),
            ),
        ];

        let published: Vec<String> = published_models(&AppType::ClaudeDesktop, &members)
            .into_iter()
            .map(|model| model.id)
            .collect();
        assert_eq!(
            published,
            vec![
                encode_desktop("claude", "fable", "claude-opus-5"),
                encode_desktop("claude", "fable", "claude-sonnet-5"),
                encode_desktop("relay", "fable", "glm-5"),
                encode_desktop("deepseek", "fable", "deepseek-v4-pro"),
            ]
        );

        let views = member_views(&AppType::ClaudeDesktop, &members);
        let from_views: Vec<String> = views
            .iter()
            .flat_map(|view| view.model_ids.iter().cloned())
            .collect();
        assert_eq!(from_views, published);
        assert_eq!(
            views[1].models.len(),
            1,
            "relay's duplicate sonnet is hidden"
        );
    }

    #[test]
    fn keys_never_contain_the_separators_and_stay_short() {
        for text in ["a--b", "a/b", "--edge--", "UPPER__lower", &"x".repeat(80)] {
            let key = slug(text);
            assert!(!key.contains("--") && !key.contains('/'), "{text} → {key}");
            assert!(
                !key.starts_with('-') && !key.ends_with('-'),
                "{text} → {key}"
            );
            assert!(key.len() <= KEY_MAX_LEN, "{text} → {key}");
        }
        assert_eq!(slug("UPPER__lower"), "upper-lower");
    }

    #[test]
    fn a_key_stays_with_its_provider_forever() {
        let mut stack = StackState::default();
        let a = provider("a", "Kimi", Some("kimi"), json!({}));
        let b = provider("b", "Kimi Coding Plan", Some("kimi"), json!({}));

        assert_eq!(allocate_key(&mut stack, &a), "kimi");
        stack.members.push("a".to_string());
        // After A is removed (its registry entry stays), B with the same icon doesn't get A's
        // key.
        stack.members.clear();
        assert_eq!(allocate_key(&mut stack, &b), "kimi-2");
        // A is added again and gets its original key back.
        assert_eq!(allocate_key(&mut stack, &a), "kimi");
        assert_eq!(stack.keys.len(), 2);
    }

    #[test]
    fn claude_ids_round_trip() {
        let claude = AppType::Claude;
        for (model, one_m) in [
            ("kimi-k3", false),
            ("glm-5.2", true),
            ("vendor/model", false),
            ("model--with--dashes", true),
        ] {
            let id = encode(&claude, "kimi", model, one_m);
            assert_eq!(
                decode(&claude, &id),
                Decoded::Stack {
                    key: "kimi",
                    model,
                    one_m
                },
                "{id}"
            );
        }
        // The marker is case-insensitive.
        assert_eq!(
            decode(&claude, "ccs-claude-k--m[1m]"),
            Decoded::Stack {
                key: "k",
                model: "m",
                one_m: true
            }
        );
    }

    #[test]
    fn codex_ids_round_trip() {
        let codex = AppType::Codex;
        let id = encode(&codex, "deepseek", "deepseek/deepseek-v4-pro", false);
        assert_eq!(id, "ccs-deepseek/deepseek/deepseek-v4-pro");
        assert_eq!(
            decode(&codex, &id),
            Decoded::Stack {
                key: "deepseek",
                model: "deepseek/deepseek-v4-pro",
                one_m: false
            }
        );
    }

    #[test]
    fn plain_ids_and_other_apps_are_not_decoded() {
        let (claude, codex) = (AppType::Claude, AppType::Codex);
        assert_eq!(decode(&claude, "claude-sonnet-5"), Decoded::Plain);
        assert_eq!(decode(&claude, "kimi-k3"), Decoded::Plain);
        // The route provider's own `deepseek/…` isn't captured by a Stack key of the same name.
        assert_eq!(decode(&codex, "deepseek/deepseek-v4-pro"), Decoded::Plain);
        assert_eq!(decode(&codex, "ccs-without-separator"), Decoded::Plain);
        assert_eq!(
            decode(&AppType::ClaudeDesktop, "ccs-claude-k--m"),
            Decoded::Plain
        );
        assert_eq!(decode(&AppType::GrokBuild, "ccs-k/m"), Decoded::Plain);
    }

    #[test]
    fn reserved_ids_that_do_not_split_are_malformed() {
        let (claude, codex) = (AppType::Claude, AppType::Codex);
        assert_eq!(decode(&claude, "ccs-claude-kimi"), Decoded::Malformed);
        assert_eq!(decode(&claude, "ccs-claude---m"), Decoded::Malformed);
        assert_eq!(decode(&claude, "ccs-claude-k--"), Decoded::Malformed);
        assert_eq!(decode(&codex, "ccs-/m"), Decoded::Malformed);
        assert_eq!(decode(&codex, "ccs-k/"), Decoded::Malformed);
    }

    #[test]
    fn claude_rows_publish_each_model_once() {
        let row = provider(
            "p",
            "Zhipu",
            None,
            json!({
                "ANTHROPIC_MODEL": "glm-5.2",
                "ANTHROPIC_DEFAULT_OPUS_MODEL": "glm-5.2[1M]",
                "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME": "GLM 5.2",
                "ANTHROPIC_DEFAULT_SONNET_MODEL": "glm-5.2",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL": "glm-4.7-air",
                "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "128000"
            }),
        );
        let models = claude_models("zhipu", &row);
        assert_eq!(
            models,
            vec![
                StackModel {
                    id: "ccs-claude-zhipu--glm-5.2[1M]".to_string(),
                    upstream: "glm-5.2[1M]".to_string(),
                    name: "GLM 5.2".to_string(),
                    display_name: "GLM 5.2（Zhipu）".to_string(),
                    description: "glm-5.2 · 1M".to_string(),
                    one_m: true,
                    window: 1_000_000,
                    declared: false,
                },
                StackModel {
                    id: "ccs-claude-zhipu--glm-4.7-air".to_string(),
                    upstream: "glm-4.7-air".to_string(),
                    name: "glm-4.7-air".to_string(),
                    display_name: "glm-4.7-air（Zhipu）".to_string(),
                    description: "glm-4.7-air · 128K".to_string(),
                    one_m: false,
                    window: 128_000,
                    declared: true,
                },
            ]
        );
        let bare = provider("q", "Bare", None, json!({ "ANTHROPIC_AUTH_TOKEN": "sk" }));
        assert!(claude_models("bare", &bare).is_empty());
        let default_window = provider("r", "R", None, json!({ "ANTHROPIC_MODEL": "m" }));
        assert_eq!(
            claude_models("r", &default_window)[0].window,
            CLAUDE_DEFAULT_WINDOW
        );
    }

    #[test]
    fn the_description_names_the_upstream_model_and_its_window() {
        assert_eq!(model_description("kimi-k3", 256_000), "kimi-k3 · 256K");
        assert_eq!(model_description("kimi-k3", 262_144), "kimi-k3 · 262K");
        assert_eq!(model_description("glm-5.2", 1_000_000), "glm-5.2 · 1M");
        assert_eq!(model_description("glm-5.2", 1_050_000), "glm-5.2 · 1050K");
        assert_eq!(
            model_description("subq-savant", 4_000_000),
            "subq-savant · 4M"
        );
        assert_eq!(model_description("m", 1_048_576), "m · 1M");
        assert_eq!(model_description("m", 0), "m");
    }

    #[test]
    fn a_declared_window_decides_the_marker_and_the_description() {
        let row = with_stack_models(
            provider("p", "SubQ", None, json!({ "ANTHROPIC_MODEL": "x" })),
            json!([
                { "model": "subq-savant", "contextWindow": 4_000_000 },
                { "model": "small[1M]", "oneM": true, "contextWindow": 400_000 },
                { "model": "plain", "oneM": true, "contextWindow": 0 }
            ]),
        );
        let models = claude_models("subq", &row);
        let summary: Vec<_> = models
            .iter()
            .map(|m| {
                (
                    m.id.as_str(),
                    m.upstream.as_str(),
                    m.description.as_str(),
                    m.window,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "ccs-claude-subq--subq-savant[1M]",
                    "subq-savant[1M]",
                    "subq-savant · 4M",
                    4_000_000
                ),
                ("ccs-claude-subq--small", "small", "small · 400K", 400_000),
                (
                    "ccs-claude-subq--plain[1M]",
                    "plain[1M]",
                    "plain · 1M",
                    1_000_000
                ),
            ]
        );
        assert_eq!(
            models.iter().map(|m| m.declared).collect::<Vec<_>>(),
            vec![true, true, false]
        );
    }

    #[test]
    fn a_row_window_above_1m_lifts_its_1m_models() {
        let row = provider(
            "p",
            "SubQ",
            None,
            json!({
                "ANTHROPIC_MODEL": "subq-savant[1M]",
                "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "4000000"
            }),
        );
        assert_eq!(claude_models("subq", &row)[0].window, 4_000_000);
    }

    fn with_stack_models(mut provider: Provider, models: Value) -> Provider {
        provider.meta = Some(crate::provider::ProviderMeta {
            stack_models: serde_json::from_value(models).unwrap(),
            ..Default::default()
        });
        provider
    }

    #[test]
    fn an_emptied_list_publishes_nothing_and_an_unset_one_follows_the_mapping() {
        let mapped = provider("p", "Kimi", None, json!({ "ANTHROPIC_MODEL": "kimi-k3" }));
        let emptied = with_stack_models(mapped.clone(), json!([]));
        assert!(claude_models("kimi", &emptied).is_empty());
        assert_eq!(
            serde_json::to_value(emptied.meta.as_ref().unwrap()).unwrap()["stackModels"],
            json!([])
        );

        let unset = with_stack_models(mapped, Value::Null);
        assert_eq!(unset.meta.as_ref().unwrap().stack_models, None);
        let ids: Vec<String> = claude_models("kimi", &unset)
            .into_iter()
            .map(|model| model.id)
            .collect();
        assert_eq!(ids, vec!["ccs-claude-kimi--kimi-k3"]);
        let meta = serde_json::to_value(unset.meta.as_ref().unwrap()).unwrap();
        assert!(meta.get("stackModels").is_none());
    }

    #[test]
    fn a_stack_model_list_replaces_the_mapping() {
        let row = with_stack_models(
            provider(
                "p",
                "Kimi",
                None,
                json!({
                    "ANTHROPIC_MODEL": "kimi-k3",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "kimi-k3-turbo",
                    "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "256000"
                }),
            ),
            json!([
                { "model": " kimi-k3 ", "displayName": "Kimi K3" },
                { "model": "kimi-k3-thinking", "displayName": " ", "oneM": true },
                { "model": "  " },
                { "model": "kimi-k3[1m]", "displayName": "ignored" }
            ]),
        );
        let summary: Vec<(String, String, String, bool, u64)> = claude_models("kimi", &row)
            .into_iter()
            .map(|model| {
                (
                    model.id,
                    model.upstream,
                    model.display_name,
                    model.one_m,
                    model.window,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "ccs-claude-kimi--kimi-k3[1M]".to_string(),
                    "kimi-k3[1M]".to_string(),
                    "Kimi K3（Kimi）".to_string(),
                    true,
                    1_000_000,
                ),
                (
                    "ccs-claude-kimi--kimi-k3-thinking[1M]".to_string(),
                    "kimi-k3-thinking[1M]".to_string(),
                    "kimi-k3-thinking（Kimi）".to_string(),
                    true,
                    1_000_000,
                ),
            ]
        );
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        store: DeviceStore,
        db: Database,
    }

    /// Claude Code and Codex are both in Stack mode. Claude's kimi and zhipu are members; gone was
    /// registered but has been removed; deleted is still a member but its row is gone. Codex's
    /// member list is empty.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::at(dir.path());
        let db = Database::memory().unwrap();
        for row in [
            provider(
                "kimi",
                "Kimi",
                Some("kimi"),
                json!({ "ANTHROPIC_MODEL": "kimi-k3" }),
            ),
            provider(
                "zhipu",
                "Zhipu",
                None,
                json!({ "ANTHROPIC_MODEL": "glm-5.2[1M]" }),
            ),
            provider("gone", "Gone", None, json!({ "ANTHROPIC_MODEL": "g-1" })),
        ] {
            db.save_provider("claude", &row).unwrap();
        }
        state::update(&store, |live| {
            let claude = live.apps.entry("claude".to_string()).or_default();
            claude.mode = Some(state::Mode::Proxy);
            let stack = &mut claude.stack;
            stack.enabled = true;
            stack.members = ["kimi", "zhipu", "deleted"].map(str::to_string).to_vec();
            for id in ["kimi", "zhipu", "gone", "deleted"] {
                stack.keys.insert(id.to_string(), id.to_string());
            }
            let codex = live.apps.entry("codex".to_string()).or_default();
            codex.mode = Some(state::Mode::Proxy);
            codex.stack.enabled = true;
        })
        .unwrap();
        Fixture {
            _dir: dir,
            store,
            db,
        }
    }

    fn resolve_in(fx: &Fixture, app: AppType, model: &str) -> Resolved {
        resolve(&fx.db, &fx.store, &app, model).unwrap()
    }

    fn hit(resolved: Resolved) -> (String, String, String) {
        match resolved {
            Resolved::Hit(target) => (
                target.provider.id,
                target.upstream_model,
                target.original_model,
            ),
            other => panic!("expected a hit, got {other:?}"),
        }
    }

    fn miss(resolved: Resolved) -> StackMiss {
        match resolved {
            Resolved::Miss(miss) => miss,
            other => panic!("expected a miss, got {other:?}"),
        }
    }

    #[test]
    fn a_claude_route_publishes_its_whole_list_and_leads_with_its_default() {
        let fx = fixture();
        let stack = state::stack(&fx.store, "claude").unwrap();
        let members = |route| published_members(&fx.db, &AppType::Claude, &stack, route).unwrap();
        let ids = |route| {
            claude_published(&members(route))
                .into_iter()
                .map(|model| model.id)
                .collect::<Vec<_>>()
        };
        // The route provider publishes as usual, with the same result as outside proxy mode.
        let all = ids(None);
        assert!(all.contains(&"ccs-claude-kimi--kimi-k3".to_string()));
        assert_eq!(ids(Some("kimi")), all);
        assert_eq!(claude_route_default(&members(None)), None);
        let default = claude_route_default(&members(Some("zhipu"))).unwrap();
        assert_eq!(
            (default.id.as_str(), default.name.as_str()),
            ("ccs-claude-zhipu--glm-5.2[1M]", "glm-5.2")
        );

        // The UI marks the route provider, and its model ids are listed as usual.
        let views = member_views(
            &AppType::Claude,
            &super::members(&fx.db, &AppType::Claude, &stack, Some("kimi")).unwrap(),
        );
        let route_flags: Vec<(&str, bool, usize)> = views
            .iter()
            .map(|view| (view.provider_id.as_str(), view.route, view.model_ids.len()))
            .collect();
        assert_eq!(route_flags, vec![("kimi", true, 1), ("zhipu", false, 1)]);
    }

    #[test]
    fn the_default_is_the_first_model_of_the_routes_list() {
        let fx = fixture();
        let kimi = with_stack_models(
            provider(
                "kimi",
                "Kimi",
                Some("kimi"),
                json!({ "ANTHROPIC_MODEL": "kimi-k3" }),
            ),
            json!([
                { "model": "kimi-k3-mini", "displayName": "K3 Mini" },
                { "model": "kimi-k3" }
            ]),
        );
        fx.db.save_provider("claude", &kimi).unwrap();
        let stack = state::stack(&fx.store, "claude").unwrap();
        let published = published_members(&fx.db, &AppType::Claude, &stack, Some("kimi")).unwrap();
        let default = claude_route_default(&published).unwrap();
        assert_eq!(
            (default.id.as_str(), default.name.as_str()),
            ("ccs-claude-kimi--kimi-k3-mini", "K3 Mini")
        );
        let ids: Vec<String> = claude_published(&published)
            .into_iter()
            .map(|model| model.id)
            .collect();
        assert_eq!(
            ids,
            vec![
                "ccs-claude-kimi--kimi-k3-mini".to_string(),
                "ccs-claude-kimi--kimi-k3".to_string(),
                "ccs-claude-zhipu--glm-5.2[1M]".to_string(),
            ]
        );
    }

    #[test]
    fn stacked_ids_resolve_to_their_provider_and_upstream_model() {
        let fx = fixture();
        assert_eq!(
            hit(resolve_in(&fx, AppType::Claude, "ccs-claude-kimi--kimi-k3")),
            (
                "kimi".to_string(),
                "kimi-k3".to_string(),
                "ccs-claude-kimi--kimi-k3".to_string()
            )
        );
        // A model with the 1M marker in the row: the upstream always gets the row's value,
        // whether or not the client's id carries the marker.
        for id in ["ccs-claude-zhipu--glm-5.2", "ccs-claude-zhipu--glm-5.2[1m]"] {
            assert_eq!(
                hit(resolve_in(&fx, AppType::Claude, id)).1,
                "glm-5.2[1M]",
                "{id}"
            );
        }
        // A model no longer in the row is sent as is.
        assert_eq!(
            hit(resolve_in(&fx, AppType::Claude, "ccs-claude-kimi--kimi-k9")).1,
            "kimi-k9"
        );
    }

    #[test]
    fn stacked_ids_that_cannot_be_resolved_never_fall_back_to_the_route() {
        let fx = fixture();
        let claude = |id| miss(resolve_in(&fx, AppType::Claude, id));
        assert_eq!(claude("ccs-claude-gone--g-1"), StackMiss::Removed);
        assert_eq!(claude("ccs-claude-deleted--d-1"), StackMiss::Deleted);
        assert_eq!(claude("ccs-claude-nobody--m"), StackMiss::Unknown);
        assert_eq!(claude("ccs-claude-kimi"), StackMiss::Unknown);
        // An empty member list (this app never added a Stack model) is an error as well.
        assert_eq!(
            miss(resolve_in(&fx, AppType::Codex, "ccs-kimi/kimi-k3")),
            StackMiss::Unknown
        );
        let message = StackMiss::Removed.message("ccs-claude-gone--g-1");
        assert!(message.contains("ccs-claude-gone--g-1"), "{message}");
    }

    #[test]
    fn stacked_ids_are_rejected_outside_stack_mode() {
        let fx = fixture();
        let id = "ccs-claude-kimi--kimi-k3";
        assert!(matches!(
            resolve_in(&fx, AppType::Claude, id),
            Resolved::Hit(_)
        ));

        // Routing mode: the member list and keys are kept, but old ids held by a client must not
        // be forwarded to a provider in the list.
        state::update(&fx.store, |live| {
            live.apps.get_mut("claude").unwrap().stack.enabled = false;
        })
        .unwrap();
        assert_eq!(
            miss(resolve_in(&fx, AppType::Claude, id)),
            StackMiss::StackOff
        );

        // Returning to direct mode leaves the extra flag unchanged, and ids still don't resolve.
        state::update(&fx.store, |live| {
            let claude = live.apps.get_mut("claude").unwrap();
            claude.stack.enabled = true;
            claude.mode = Some(state::Mode::Direct);
        })
        .unwrap();
        assert_eq!(
            miss(resolve_in(&fx, AppType::Claude, id)),
            StackMiss::StackOff
        );
        let message = StackMiss::StackOff.message(id);
        assert!(message.contains(id), "{message}");
    }

    #[test]
    fn codex_ids_resolve_to_the_catalog_model_and_leave_the_routes_names_alone() {
        let fx = fixture();
        let mut deepseek = provider("ds", "DeepSeek", Some("deepseek"), json!({}));
        deepseek.settings_config = json!({
            "auth": {},
            "config": "model = \"deepseek-v4-flash\"\n",
            "modelCatalog": { "models": [{ "model": "deepseek-v4-pro" }] },
        });
        fx.db.save_provider("codex", &deepseek).unwrap();
        state::update(&fx.store, |live| {
            let stack = &mut live.apps.entry("codex".to_string()).or_default().stack;
            stack.members = vec!["ds".to_string()];
            stack.keys.insert("deepseek".to_string(), "ds".to_string());
        })
        .unwrap();

        assert_eq!(
            codex_model_ids("deepseek", &deepseek),
            vec!["ccs-deepseek/deepseek-v4-pro"]
        );
        assert_eq!(
            hit(resolve_in(
                &fx,
                AppType::Codex,
                "ccs-deepseek/deepseek-v4-pro"
            )),
            (
                "ds".to_string(),
                "deepseek-v4-pro".to_string(),
                "ccs-deepseek/deepseek-v4-pro".to_string()
            )
        );
        // The route provider's own `deepseek/...` (OpenRouter style) has no reserved prefix and
        // still takes the default route.
        assert!(matches!(
            resolve_in(&fx, AppType::Codex, "deepseek/deepseek-v4-pro"),
            Resolved::Plain
        ));
    }

    #[test]
    fn plain_models_do_not_read_any_state() {
        let fx = fixture();
        // A corrupt state file doesn't affect plain requests: without the reserved prefix it is
        // never read.
        std::fs::write(fx.store.state_path(), "{ not json").unwrap();
        for (app, model) in [
            (AppType::Claude, "claude-sonnet-5"),
            (AppType::Claude, "kimi-k3"),
            (AppType::Codex, "deepseek/deepseek-v4-pro"),
            (AppType::ClaudeDesktop, "ccs-claude-kimi--kimi-k3"),
        ] {
            assert!(
                matches!(resolve_in(&fx, app, model), Resolved::Plain),
                "{model}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(fx.store.state_path()).unwrap(),
            "{ not json"
        );
    }
}

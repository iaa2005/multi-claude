//! Reading the live config, first import, and writes dispatched by mode.
//!
//! The client files of switching apps (Claude Code, Codex, Gemini CLI, Grok Build) are written
//! only through the write engine (`*_direct.rs`); this module only dispatches. Claude Desktop and
//! additive apps are still written here.

use std::sync::Arc;

use serde_json::{json, Value};
use toml_edit::{DocumentMut, Item, TableLike};

use crate::app_config::AppType;
use crate::config::{get_claude_settings_path, read_json_file};
use crate::error::AppError;
use crate::provider::Provider;
use crate::proxy::providers::codex_oauth_auth::{CodexLiveAuthSwitchGuard, CodexOAuthManager};
use crate::services::mcp::McpService;
use crate::store::AppState;

use super::normalize_claude_models_in_value;

pub(crate) fn provider_exists_in_live_config(
    app_type: &AppType,
    provider_id: &str,
) -> Result<bool, AppError> {
    match app_type {
        AppType::OpenCode => crate::opencode_config::get_providers()
            .map(|providers| providers.contains_key(provider_id)),
        AppType::OpenClaw => crate::openclaw_config::get_providers()
            .map(|providers| providers.contains_key(provider_id)),
        AppType::Hermes => crate::hermes_config::get_providers()
            .map(|providers| providers.contains_key(provider_id)),
        AppType::Pi => crate::pi_config::pi_provider_exists(provider_id),
        AppType::Mcode => crate::mcode_config::get_providers()
            .map(|providers| providers.contains_key(provider_id)),
        _ => Ok(false),
    }
}

fn json_is_subset(target: &Value, source: &Value) -> bool {
    match source {
        Value::Object(source_map) => {
            let Some(target_map) = target.as_object() else {
                return false;
            };
            source_map.iter().all(|(key, source_value)| {
                target_map
                    .get(key)
                    .is_some_and(|target_value| json_is_subset(target_value, source_value))
            })
        }
        Value::Array(source_arr) => {
            let Some(target_arr) = target.as_array() else {
                return false;
            };
            json_array_contains_subset(target_arr, source_arr)
        }
        _ => target == source,
    }
}

fn json_array_contains_subset(target_arr: &[Value], source_arr: &[Value]) -> bool {
    let mut matched = vec![false; target_arr.len()];

    source_arr.iter().all(|source_item| {
        if let Some((index, _)) = target_arr.iter().enumerate().find(|(index, target_item)| {
            !matched[*index] && json_is_subset(target_item, source_item)
        }) {
            matched[index] = true;
            true
        } else {
            false
        }
    })
}

fn json_remove_array_items(target_arr: &mut Vec<Value>, source_arr: &[Value]) {
    for source_item in source_arr {
        if let Some(index) = target_arr
            .iter()
            .position(|target_item| json_is_subset(target_item, source_item))
        {
            target_arr.remove(index);
        }
    }
}

fn json_deep_remove(target: &mut Value, source: &Value) {
    let (Some(target_map), Some(source_map)) = (target.as_object_mut(), source.as_object()) else {
        return;
    };

    for (key, source_value) in source_map {
        let mut remove_key = false;

        if let Some(target_value) = target_map.get_mut(key) {
            if source_value.is_object() && target_value.is_object() {
                json_deep_remove(target_value, source_value);
                remove_key = target_value.as_object().is_some_and(|obj| obj.is_empty());
            } else if let (Some(target_arr), Some(source_arr)) =
                (target_value.as_array_mut(), source_value.as_array())
            {
                json_remove_array_items(target_arr, source_arr);
                remove_key = target_arr.is_empty();
            } else if json_is_subset(target_value, source_value) {
                remove_key = true;
            }
        }

        if remove_key {
            target_map.remove(key);
        }
    }
}

fn toml_value_is_subset(target: &toml_edit::Value, source: &toml_edit::Value) -> bool {
    match (target, source) {
        (toml_edit::Value::String(target), toml_edit::Value::String(source)) => {
            target.value() == source.value()
        }
        (toml_edit::Value::Integer(target), toml_edit::Value::Integer(source)) => {
            target.value() == source.value()
        }
        (toml_edit::Value::Float(target), toml_edit::Value::Float(source)) => {
            target.value() == source.value()
        }
        (toml_edit::Value::Boolean(target), toml_edit::Value::Boolean(source)) => {
            target.value() == source.value()
        }
        (toml_edit::Value::Datetime(target), toml_edit::Value::Datetime(source)) => {
            target.value() == source.value()
        }
        (toml_edit::Value::Array(target), toml_edit::Value::Array(source)) => {
            toml_array_contains_subset(target, source)
        }
        (toml_edit::Value::InlineTable(target), toml_edit::Value::InlineTable(source)) => {
            source.iter().all(|(key, source_item)| {
                target
                    .get(key)
                    .is_some_and(|target_item| toml_value_is_subset(target_item, source_item))
            })
        }
        _ => false,
    }
}

fn toml_array_contains_subset(target: &toml_edit::Array, source: &toml_edit::Array) -> bool {
    let mut matched = vec![false; target.len()];
    let target_items: Vec<&toml_edit::Value> = target.iter().collect();

    source.iter().all(|source_item| {
        if let Some((index, _)) = target_items
            .iter()
            .enumerate()
            .find(|(index, target_item)| {
                !matched[*index] && toml_value_is_subset(target_item, source_item)
            })
        {
            matched[index] = true;
            true
        } else {
            false
        }
    })
}

fn toml_remove_array_items(target: &mut toml_edit::Array, source: &toml_edit::Array) {
    for source_item in source.iter() {
        let index = {
            let target_items: Vec<&toml_edit::Value> = target.iter().collect();
            target_items
                .iter()
                .enumerate()
                .find(|(_, target_item)| toml_value_is_subset(target_item, source_item))
                .map(|(index, _)| index)
        };

        if let Some(index) = index {
            target.remove(index);
        }
    }
}

fn toml_item_is_subset(target: &Item, source: &Item) -> bool {
    if let Some(source_table) = source.as_table_like() {
        let Some(target_table) = target.as_table_like() else {
            return false;
        };
        return source_table.iter().all(|(key, source_item)| {
            target_table
                .get(key)
                .is_some_and(|target_item| toml_item_is_subset(target_item, source_item))
        });
    }

    match (target.as_value(), source.as_value()) {
        (Some(target_value), Some(source_value)) => {
            toml_value_is_subset(target_value, source_value)
        }
        _ => false,
    }
}

fn remove_toml_item(target: &mut Item, source: &Item) {
    if let Some(source_table) = source.as_table_like() {
        if let Some(target_table) = target.as_table_like_mut() {
            remove_toml_table_like(target_table, source_table);
            if target_table.is_empty() {
                *target = Item::None;
            }
            return;
        }
    }

    if let Some(source_value) = source.as_value() {
        let mut remove_item = false;

        if let Some(target_value) = target.as_value_mut() {
            match (target_value, source_value) {
                (toml_edit::Value::Array(target_arr), toml_edit::Value::Array(source_arr)) => {
                    toml_remove_array_items(target_arr, source_arr);
                    remove_item = target_arr.is_empty();
                }
                (target_value, source_value)
                    if toml_value_is_subset(target_value, source_value) =>
                {
                    remove_item = true;
                }
                _ => {}
            }
        }

        if remove_item {
            *target = Item::None;
        }
    }
}

fn remove_toml_table_like(target: &mut dyn TableLike, source: &dyn TableLike) {
    let keys: Vec<String> = source.iter().map(|(key, _)| key.to_string()).collect();

    for key in keys {
        let mut remove_key = false;
        if let (Some(target_item), Some(source_item)) = (target.get_mut(&key), source.get(&key)) {
            remove_toml_item(target_item, source_item);
            remove_key = target_item.is_none()
                || target_item
                    .as_table_like()
                    .is_some_and(|table_like| table_like.is_empty());
        }

        if remove_key {
            target.remove(&key);
        }
    }
}

fn settings_contain_common_config(app_type: &AppType, settings: &Value, snippet: &str) -> bool {
    let trimmed = snippet.trim();
    if trimmed.is_empty() {
        return false;
    }

    match app_type {
        AppType::Claude => match serde_json::from_str::<Value>(trimmed) {
            Ok(source) if source.is_object() => json_is_subset(settings, &source),
            _ => false,
        },
        AppType::Codex => {
            let config_toml = settings.get("config").and_then(Value::as_str).unwrap_or("");
            if config_toml.trim().is_empty() {
                return false;
            }

            let target_doc = match config_toml.parse::<DocumentMut>() {
                Ok(doc) => doc,
                Err(_) => return false,
            };
            let source_doc = match trimmed.parse::<DocumentMut>() {
                Ok(doc) => doc,
                Err(_) => return false,
            };

            toml_item_is_subset(target_doc.as_item(), source_doc.as_item())
        }
        AppType::Gemini => match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Object(source_map)) => {
                let Some(target_map) = settings.get("env").and_then(Value::as_object) else {
                    return false;
                };
                source_map.iter().all(|(key, source_value)| {
                    target_map
                        .get(key)
                        .is_some_and(|target_value| json_is_subset(target_value, source_value))
                })
            }
            _ => false,
        },
        AppType::GrokBuild
        | AppType::OpenCode
        | AppType::OpenClaw
        | AppType::Hermes
        | AppType::Pi
        | AppType::Mcode
        | AppType::ClaudeDesktop | AppType::ClaudeScience => false,
    }
}

pub(crate) fn provider_uses_common_config(
    app_type: &AppType,
    provider: &Provider,
    snippet: Option<&str>,
) -> bool {
    match provider
        .meta
        .as_ref()
        .and_then(|meta| meta.common_config_enabled)
    {
        Some(explicit) => explicit && snippet.is_some_and(|value| !value.trim().is_empty()),
        None => snippet.is_some_and(|value| {
            settings_contain_common_config(app_type, &provider.settings_config, value)
        }),
    }
}

pub(crate) fn remove_common_config_from_settings(
    app_type: &AppType,
    settings: &Value,
    snippet: &str,
) -> Result<Value, AppError> {
    let trimmed = snippet.trim();
    if trimmed.is_empty() {
        return Ok(settings.clone());
    }

    match app_type {
        AppType::Claude => {
            let source = serde_json::from_str::<Value>(trimmed)
                .map_err(|e| AppError::Message(format!("Invalid Claude common config: {e}")))?;
            let mut result = settings.clone();
            json_deep_remove(&mut result, &source);
            Ok(result)
        }
        AppType::Codex => {
            let mut result = settings.clone();
            let config_toml = settings.get("config").and_then(Value::as_str).unwrap_or("");
            let mut target_doc = if config_toml.trim().is_empty() {
                DocumentMut::new()
            } else {
                config_toml.parse::<DocumentMut>().map_err(|e| {
                    AppError::Message(format!(
                        "Invalid Codex config.toml while removing common config: {e}"
                    ))
                })?
            };
            let source_doc = trimmed.parse::<DocumentMut>().map_err(|e| {
                AppError::Message(format!("Invalid Codex common config snippet: {e}"))
            })?;

            remove_toml_table_like(target_doc.as_table_mut(), source_doc.as_table());
            if let Some(obj) = result.as_object_mut() {
                obj.insert("config".to_string(), Value::String(target_doc.to_string()));
            }
            Ok(result)
        }
        AppType::Gemini => {
            let source = serde_json::from_str::<Value>(trimmed)
                .map_err(|e| AppError::Message(format!("Invalid Gemini common config: {e}")))?;
            let mut result = settings.clone();
            if let Some(env) = result.get_mut("env") {
                json_deep_remove(env, &source);
            }
            Ok(result)
        }
        AppType::GrokBuild
        | AppType::OpenCode
        | AppType::OpenClaw
        | AppType::Hermes
        | AppType::Pi
        | AppType::Mcode
        | AppType::ClaudeDesktop | AppType::ClaudeScience => Ok(settings.clone()),
    }
}

/// Write `provider` into live (it is the one live currently corresponds to: sync, write-back on
/// leaving the proxy). Switching apps only replace the key fields; the common config snippet is
/// frozen in the database for old versions to read and is no longer merged here.
pub(crate) fn write_live_for_state(
    state: &AppState,
    app_type: &AppType,
    provider: &Provider,
) -> Result<(), AppError> {
    let db = state.db.as_ref();
    if matches!(app_type, AppType::Claude) {
        // Claude is no longer written as a whole, nor are snippets merged: only key fields and
        // exclusive fields are replaced. Live currently corresponds to this provider (sync,
        // write-back on leaving the proxy), and the exclusive fields it brought in are compared
        // against the same row.
        super::claude_direct::reapply(db, Some(provider), provider)?;
        return Ok(());
    }
    if matches!(app_type, AppType::Codex) {
        // Codex likewise: only replace key fields and exclusive fields, without merging snippets
        // or restoring MCP.
        super::codex_direct::write_direct(
            db,
            &state.codex_oauth_manager,
            crate::mode::state::op::APPLY,
            super::codex_direct::Owner::Provider(provider),
            Some(provider),
            crate::mode::state::PendingTarget::default(),
        )?;
        return Ok(());
    }
    if matches!(app_type, AppType::Gemini) {
        // Gemini and Grok Build likewise: only replace key fields, without merging snippets or
        // restoring MCP.
        super::gemini_direct::reapply(db, provider)?;
        return Ok(());
    }
    if matches!(app_type, AppType::GrokBuild) {
        super::grok_direct::reapply(db, Some(provider), provider)?;
        return Ok(());
    }

    if matches!(app_type, AppType::ClaudeScience) {
        // The daemon is the live config. Only the official card runs without
        // the gateway, and it has nothing to rewrite: leave the daemon alone.
        return Ok(());
    }
    if matches!(app_type, AppType::ClaudeDesktop) {
        crate::claude_desktop_config::reapply_current(db, provider)?;
        log::info!(
            "Claude Desktop 3P profile '{}' written for provider '{}'",
            crate::claude_desktop_config::PROFILE_ID,
            provider.id
        );
        return Ok(());
    }

    write_live_snapshot(app_type, provider)
}

/// Build the complete refreshable auth (including refresh_token + last_refresh) written into the
/// managed Codex `auth.json`.
///
/// Steps:
/// 1. **Read back**: if the Codex CLI has refreshed by itself and rotated the refresh_token, adopt
///    the latest value on disk first, to avoid overwriting the CLI's valid login with a stale
///    refresh_token (repeated switching scenario).
/// 2. Get a valid token bundle (refreshing the access_token if necessary).
/// 3. Generate the complete auth in the shape of a native browser login.
///
/// No outer lock is held any more: the manager locks per account internally when refreshing, so
/// network blocking doesn't affect other account operations or token reads.
pub(crate) fn get_codex_managed_oauth_live_auth_value(
    manager: Arc<CodexOAuthManager>,
    account_id: String,
) -> Result<Value, AppError> {
    std::thread::spawn(move || {
        tauri::async_runtime::block_on(async move {
            manager
                .ensure_account_exists(&account_id)
                .await
                .map_err(|error| error.to_string())?;
            let bundle = manager
                .get_valid_token_bundle_for_account(&account_id)
                .await
                .map_err(|err| {
                    format!(
                        "Codex OAuth 账号 {account_id} 认证失败，请重新登录 ChatGPT 账号: {err}"
                    )
                })?;
            let id_token = bundle
                .id_token
                .as_deref()
                .filter(|token| !token.trim().is_empty())
                .ok_or_else(|| {
                    format!(
                        "Codex OAuth 账号 {account_id} 缺少 id_token，请在认证中心重新登录后再保存"
                    )
                })?;

            Ok::<Value, String>(codex_managed_oauth_live_auth(
                &bundle.chatgpt_account_id,
                &bundle.access_token,
                Some(id_token),
                &bundle.refresh_token,
                &bundle.last_refresh,
            ))
        })
    })
    .join()
    .map_err(|_| AppError::Message("Codex OAuth token 获取线程异常退出".to_string()))?
    .map_err(AppError::Message)
}

/// Before replacing an outgoing managed account's live auth, adopt any Codex
/// CLI-rotated refresh generation and return the exact disk refresh token for
/// a compare-before-write check.
pub(crate) fn prepare_codex_managed_oauth_live_auth_switch_away(
    manager: Arc<CodexOAuthManager>,
    account_id: String,
) -> Result<CodexLiveAuthSwitchGuard, AppError> {
    std::thread::spawn(move || {
        tauri::async_runtime::block_on(async move {
            manager
                .prepare_live_auth_for_account_switch_away(&account_id)
                .await
                .map_err(|error| error.to_string())
        })
    })
    .join()
    .map_err(|_| AppError::Message("Codex OAuth live 凭据采纳线程异常退出".to_string()))?
    .map_err(AppError::Message)
}

pub(crate) fn codex_managed_oauth_live_auth(
    chatgpt_account_id: &str,
    access_token: &str,
    id_token: Option<&str>,
    refresh_token: &str,
    last_refresh: &str,
) -> Value {
    // Matches the shape of a native Codex browser login: the tokens field order is id_token,
    // access_token, refresh_token, account_id, with a top-level last_refresh. It **must** contain
    // refresh_token, otherwise the Codex CLI can't self-refresh after the access_token expires
    // ("running bare codex" would silently stop working).
    crate::codex_config::codex_managed_oauth_auth_value(
        chatgpt_account_id,
        access_token,
        id_token,
        refresh_token,
        last_refresh,
    )
}

/// Write live configuration snapshot for a provider
pub(crate) fn write_live_snapshot(app_type: &AppType, provider: &Provider) -> Result<(), AppError> {
    match app_type {
        AppType::Claude => {
            return Err(AppError::localized(
                "claude.live.requires_engine",
                "Claude Code 配置只能经关键字段写入流程写入",
                "Claude Code configuration must be written through the key-field write flow",
            ));
        }
        AppType::ClaudeDesktop => {
            return Err(AppError::localized(
                "claude_desktop.live.requires_db_context",
                "Claude Desktop 配置写入需要通过供应商切换流程执行",
                "Claude Desktop configuration must be written through the provider switch flow",
            ));
        }
        AppType::ClaudeScience => {
            return Err(AppError::localized(
                "claude_science.live.requires_process",
                "Claude Science 的端点写在守护进程环境里，只能经供应商切换流程重启写入",
                "Claude Science keeps its endpoint in the daemon environment; write it through the provider switch flow",
            ));
        }
        AppType::Codex => {
            return Err(AppError::localized(
                "codex.live.requires_engine",
                "Codex 配置只能经关键字段写入流程写入",
                "Codex configuration must be written through the key-field write flow",
            ));
        }
        AppType::Gemini => {
            return Err(AppError::localized(
                "gemini.live.requires_engine",
                "Gemini CLI 配置只能经关键字段写入流程写入",
                "Gemini CLI configuration must be written through the key-field write flow",
            ));
        }
        AppType::GrokBuild => {
            return Err(AppError::localized(
                "grokbuild.live.requires_engine",
                "Grok Build 配置只能经关键字段写入流程写入",
                "Grok Build configuration must be written through the key-field write flow",
            ));
        }
        AppType::OpenCode => {
            // OpenCode uses additive mode - write provider to config
            use crate::opencode_config;
            use crate::provider::{OpenCodeConfigFormat, OpenCodeProviderConfig};
            use serde::Deserialize;

            // Native declarations may rely on a built-in definition without a package:
            // a stored override must stay re-addable after removal from live. The UI
            // still requires a definition for a new or renamed ID, as it does for V1.
            let (config_to_write, format) = opencode_config::provider_fragment(
                &provider.id,
                &provider.settings_config,
                provider.opencode_config_format(),
            )?;
            if format == OpenCodeConfigFormat::V2 {
                return opencode_config::set_provider_with_format(
                    &provider.id,
                    config_to_write.clone(),
                    format,
                );
            }

            // A new ID cannot inherit an existing provider's built-in definition.
            // Check at the write boundary as well as in the UI, including old copies.
            let has_npm = config_to_write
                .get("npm")
                .and_then(Value::as_str)
                .is_some_and(|npm| !npm.trim().is_empty());
            let has_models = config_to_write
                .get("models")
                .and_then(Value::as_object)
                .is_some_and(|models| !models.is_empty());
            if (!has_npm || !has_models)
                && !opencode_config::get_providers()?.contains_key(&provider.id)
            {
                return Err(AppError::localized(
                    "provider.opencode.custom_definition_required",
                    "新的 OpenCode 供应商标识需要填写 npm 包和至少一个模型；只有配置中已有的同名供应商可以沿用默认定义",
                    "A new OpenCode provider ID requires an npm package and at least one model; only an existing ID in the live config may inherit defaults",
                ));
            }

            // Validate with the existing type, but persist the original fragment:
            // the type does not describe every OpenCode provider/model field.
            let opencode_config_result = OpenCodeProviderConfig::deserialize(config_to_write);

            match opencode_config_result {
                Ok(_) => {
                    opencode_config::set_provider_with_format(
                        &provider.id,
                        config_to_write.clone(),
                        format,
                    )?;
                    log::info!("OpenCode provider '{}' written to live config", provider.id);
                }
                Err(e) => {
                    log::warn!(
                        "Failed to parse OpenCode provider config for '{}': {}",
                        provider.id,
                        e
                    );
                    // Only write if config looks like a valid provider fragment
                    if config_to_write.get("npm").is_some()
                        || config_to_write.get("options").is_some()
                    {
                        opencode_config::set_provider_with_format(
                            &provider.id,
                            config_to_write.clone(),
                            format,
                        )?;
                        log::info!(
                            "OpenCode provider '{}' written as raw JSON to live config",
                            provider.id
                        );
                    } else {
                        return Err(AppError::Message(format!(
                            "OpenCode provider '{}' has invalid config structure for live config (must contain 'npm' or 'options')",
                            provider.id
                        )));
                    }
                }
            }
        }
        AppType::OpenClaw => {
            // OpenClaw uses additive mode - write provider to config
            use crate::openclaw_config;
            use crate::openclaw_config::OpenClawProviderConfig;

            // Convert settings_config to OpenClawProviderConfig
            let openclaw_config_result =
                serde_json::from_value::<OpenClawProviderConfig>(provider.settings_config.clone());

            match openclaw_config_result {
                Ok(config) => {
                    openclaw_config::set_typed_provider(&provider.id, &config)?;
                    log::info!("OpenClaw provider '{}' written to live config", provider.id);
                }
                Err(e) => {
                    log::warn!(
                        "Failed to parse OpenClaw provider config for '{}': {}",
                        provider.id,
                        e
                    );
                    // Try to write as raw JSON if it looks valid
                    if provider.settings_config.get("baseUrl").is_some()
                        || provider.settings_config.get("api").is_some()
                        || provider.settings_config.get("models").is_some()
                    {
                        openclaw_config::set_provider(
                            &provider.id,
                            provider.settings_config.clone(),
                        )?;
                        log::info!(
                            "OpenClaw provider '{}' written as raw JSON to live config",
                            provider.id
                        );
                    } else {
                        return Err(AppError::Message(format!(
                            "OpenClaw provider '{}' has invalid config structure for live config (must contain 'baseUrl', 'api', or 'models')",
                            provider.id
                        )));
                    }
                }
            }
        }
        AppType::Hermes => {
            crate::hermes_config::set_provider(&provider.id, provider.settings_config.clone())?;
            log::debug!("Hermes provider '{}' written to live config", provider.id);
        }
        AppType::Mcode => {
            crate::mcode_config::set_provider(&provider.id, provider.settings_config.clone())?
        }
        AppType::Pi => {
            return Err(AppError::InvalidInput(
                "Pi providers use the Pi provider service".to_string(),
            ));
        }
    }
    Ok(())
}

/// Sync all providers to live configuration (for additive mode apps)
///
/// Writes all providers from the database to the live configuration file.
/// Used for OpenCode and other additive mode applications.
fn sync_all_providers_to_live(state: &AppState, app_type: &AppType) -> Result<(), AppError> {
    let providers = state.db.get_all_providers(app_type.as_str())?;
    let mut synced_count = 0usize;

    for provider in providers.values() {
        if provider
            .meta
            .as_ref()
            .and_then(|meta| meta.live_config_managed)
            == Some(false)
        {
            continue;
        }

        if let Err(e) = write_live_for_state(state, app_type, provider) {
            log::warn!(
                "Failed to sync {:?} provider '{}' to live: {e}",
                app_type,
                provider.id
            );
            continue;
        }
        synced_count += 1;
    }

    log::info!("Synced {synced_count} {app_type:?} providers to live config");
    Ok(())
}

/// Sync all providers of additive apps to live, then reproject their MCP.
pub(crate) fn sync_additive_app_to_live(
    state: &AppState,
    app_type: &AppType,
) -> Result<(), AppError> {
    sync_all_providers_to_live(state, app_type)?;

    // The semantics of this function are "sync this app to live", and MCP reprojection is also
    // only for this app; a full sync_all_enabled would drag in live corruption of unrelated apps.
    // Projection failures are propagated (not downgraded): there is no already changed DB state
    // to protect here, the caller can just retry.
    McpService::sync_enabled_for_app(state, app_type)?;

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveSyncOutcome {
    /// Live was written according to the direct projection.
    WroteLive,
    /// The app is in proxy mode: live is the proxy contract and was not written as direct.
    ProxyMode,
}

/// Sync `provider` to live, handled according to the app's mode:
/// - Direct mode: write live using the direct projection;
/// - Proxy mode: live is the proxy contract. It is rewritten with the new contract when `provider`
///   is the one the proxy routes to, or is in the Stack member list (untouched if the contract
///   didn't change); other providers (including the one at the direct pointer) are only written
///   back on leaving the proxy, and live isn't touched here.
///
/// `prev` is the version of the provider row that live currently corresponds to (the row before
/// editing), and Claude uses it to delete the exclusive fields brought in by the previous version;
/// `None` means live corresponds to `provider` itself. The caller holds this app's proxy switch
/// lock (`controller::lock_settled_blocking`) and reads who the current provider is only after
/// taking the lock: without it, entering the proxy between reading the mode and finishing the live
/// write would let the direct key fields overwrite the proxy contract just written.
pub(crate) fn sync_live_for_provider_respecting_mode(
    state: &AppState,
    app_type: &AppType,
    provider: &Provider,
    prev: Option<&Provider>,
) -> Result<LiveSyncOutcome, AppError> {
    if crate::mode::current::is_proxy(app_type) {
        futures::executor::block_on(crate::mode::controller::resync_saved_row_locked(
            state, app_type, provider,
        ))
        .map_err(AppError::Message)?;
        return Ok(LiveSyncOutcome::ProxyMode);
    }
    if matches!(app_type, AppType::Claude) {
        super::claude_direct::reapply(state.db.as_ref(), prev.or(Some(provider)), provider)?;
    } else if matches!(app_type, AppType::GrokBuild) {
        // The row before editing is used to infer the tables written by old versions (when there
        // is no write record yet), so the old table can be deleted even if the table name
        // changed.
        super::grok_direct::reapply(state.db.as_ref(), prev.or(Some(provider)), provider)?;
    } else {
        write_live_for_state(state, app_type, provider)?;
    }
    Ok(LiveSyncOutcome::WroteLive)
}

/// Sync the provider in use (the proxy route in proxy mode) to live; return `None` when there is
/// none in use.
/// The switch lock has been released on return.
pub(crate) fn sync_current_provider_for_app_respecting_mode(
    state: &AppState,
    app_type: &AppType,
) -> Result<Option<LiveSyncOutcome>, AppError> {
    let _switch_guard = crate::mode::controller::lock_settled_blocking(state, app_type)?;
    let current_id = match crate::mode::current::provider_for(
        &state.db,
        app_type,
        crate::mode::current::Purpose::InUse,
    )? {
        Some(id) => id,
        None => return Ok(None),
    };

    let providers = state.db.get_all_providers(app_type.as_str())?;
    let Some(provider) = providers.get(&current_id) else {
        return Ok(None);
    };

    sync_live_for_provider_respecting_mode(state, app_type, provider, None).map(Some)
}

/// Sync current provider to live configuration
///
/// Uses the effective current provider ID (existence verified).
/// Reads from local settings first and, after verification, falls back to the database is_current
/// field.
/// This ensures that an invalid ID after a config import falls back to the database automatically.
///
/// For additive mode apps (OpenCode), all providers are synced instead of just the current one.
pub fn sync_current_to_live(state: &AppState) -> Result<(), AppError> {
    let mut failures = Vec::new();

    // Sync providers based on mode
    for app_type in AppType::all() {
        if matches!(app_type, AppType::Pi | AppType::Mcode) {
            continue;
        }
        let result = if app_type.is_additive_mode() {
            // Additive mode: sync ALL providers
            sync_all_providers_to_live(state, &app_type)
        } else {
            // Switch mode: sync only current provider. During proxy takeover,
            // update the restore backup instead of rewriting the taken-over
            // live file.
            sync_current_provider_for_app_respecting_mode(state, &app_type).map(|_| ())
        };

        if let Err(error) = result {
            log::warn!("同步 Provider 到 {app_type:?} 失败: {error}");
            failures.push(format!("provider/{}: {error}", app_type.as_str()));
        }
    }

    // MCP sync is already best-effort per application. Preserve its aggregate
    // error while continuing with Skills.
    if let Err(error) = McpService::sync_all_enabled(state) {
        failures.push(format!("mcp: {error}"));
    }

    // Skill sync
    for app_type in AppType::all() {
        if let Err(e) = crate::services::skill::SkillService::sync_to_app(&state.db, &app_type) {
            log::warn!("同步 Skill 到 {app_type:?} 失败: {e}");
            failures.push(format!("skill/{}: {e}", app_type.as_str()));
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(AppError::Message(format!(
            "部分 live 配置同步失败: {}",
            failures.join("; ")
        )))
    }
}

/// Read current live settings for an app type
pub fn read_live_settings(app_type: AppType) -> Result<Value, AppError> {
    match app_type {
        AppType::Codex => {
            let mut result = crate::codex_config::read_codex_live_settings()?;
            // `modelCatalog` is a cc-switch private field that lives only in
            // the DB SSOT plus the `cc-switch-model-catalog.json` projection
            // file — it is never inlined into `auth.json` or `config.toml`.
            // Reverse-parse the projection so the edit form for the active
            // Codex provider doesn't see an empty mapping table.
            if let Ok(Some(model_catalog)) =
                crate::codex_config::read_codex_model_catalog_simplified_from_live()
            {
                if let Some(obj) = result.as_object_mut() {
                    obj.insert("modelCatalog".to_string(), model_catalog);
                }
            }
            Ok(result)
        }
        AppType::Claude => {
            let path = get_claude_settings_path();
            if !path.exists() {
                return Err(AppError::localized(
                    "claude.live.missing",
                    "Claude Code 配置文件不存在",
                    "Claude settings file is missing",
                ));
            }
            read_json_file(&path)
        }
        AppType::ClaudeDesktop => Err(AppError::localized(
            "claude_desktop.live.read_unsupported",
            "Claude Desktop 3P 配置不支持作为通用 live 配置导入，请使用“从 Claude 导入兼容供应商”。",
            "Claude Desktop 3P configuration cannot be imported as a generic live config. Use 'Import compatible providers from Claude' instead.",
        )),
        AppType::ClaudeScience => Err(AppError::localized(
            "claude_science.live.read_unsupported",
            "Claude Science 没有可读的 live 配置文件：端点来自守护进程环境",
            "Claude Science has no live config file to read: its endpoint comes from the daemon environment",
        )),
        AppType::Gemini => {
            use crate::gemini_config::{
                env_to_json, get_gemini_env_path, get_gemini_settings_path, read_gemini_env,
            };

            // Read .env file (environment variables)
            let env_path = get_gemini_env_path();
            if !env_path.exists() {
                return Err(AppError::localized(
                    "gemini.env.missing",
                    "Gemini .env 文件不存在",
                    "Gemini .env file not found",
                ));
            }

            let env_map = read_gemini_env()?;
            let env_json = env_to_json(&env_map);
            let env_obj = env_json.get("env").cloned().unwrap_or_else(|| json!({}));

            // Read settings.json file (MCP config etc.)
            let settings_path = get_gemini_settings_path();
            let config_obj = if settings_path.exists() {
                read_json_file(&settings_path)?
            } else {
                json!({})
            };

            // Return complete structure: { "env": {...}, "config": {...} }
            Ok(json!({
                "env": env_obj,
                "config": config_obj
            }))
        }
        AppType::OpenCode => {
            use crate::opencode_config::{get_opencode_config_path, read_opencode_config_from_path};

            let config_path = get_opencode_config_path()?;
            if !config_path.try_exists().map_err(|e| AppError::io(&config_path, e))? {
                return Err(AppError::localized(
                    "opencode.config.missing",
                    "OpenCode 配置文件不存在",
                    "OpenCode configuration file not found",
                ));
            }

            let config = read_opencode_config_from_path(&config_path)?;
            Ok(config)
        }
        AppType::GrokBuild => crate::grok_config::read_grok_live_settings(),
        AppType::OpenClaw => {
            use crate::openclaw_config::{get_openclaw_config_path, read_openclaw_config};

            let config_path = get_openclaw_config_path();
            if !config_path.exists() {
                return Err(AppError::localized(
                    "openclaw.config.missing",
                    "OpenClaw 配置文件不存在",
                    "OpenClaw configuration file not found",
                ));
            }

            let config = read_openclaw_config()?;
            Ok(config)
        }
        AppType::Hermes => {
            let config_path = crate::hermes_config::get_hermes_config_path();
            if !config_path.exists() {
                return Err(AppError::localized(
                    "hermes.config.missing",
                    "Hermes 配置文件不存在",
                    "Hermes configuration file not found",
                ));
            }
            let yaml_config = crate::hermes_config::read_hermes_config()?;
            let config = crate::hermes_config::yaml_to_json(&yaml_config)?;
            Ok(config)
        }
        AppType::Mcode => Ok(json!(crate::mcode_config::get_providers()?)),
        AppType::Pi => Err(AppError::InvalidInput(
            "Pi providers are read from Pi's native models file".to_string(),
        )),
    }
}

/// Import default configuration from live files
///
/// Returns `Ok(true)` if a provider was actually imported,
/// `Ok(false)` if skipped (providers already exist for this app).
pub fn import_default_config(state: &AppState, app_type: AppType) -> Result<bool, AppError> {
    // Additive mode apps (OpenCode, OpenClaw) should use their dedicated
    // import_xxx_providers_from_live functions, not this generic default config import
    if app_type.is_additive_mode() {
        return Ok(false);
    }

    // Allow continuing to import live when there are "only official seed presets":
    // - The startup order is import first, then seed, so providers is empty when a new user
    //   starts and the import proceeds as usual
    // - Existing users already have non-seed providers, so the import is skipped (correct)
    // - When the user clicks the import button of ProviderEmptyState manually, it coexists with
    //   the official seed without being blocked
    if state.db.has_non_official_seed_provider(app_type.as_str())? {
        return Ok(false);
    }

    // Refuse to import "live under proxy mode" as a provider: in proxy mode live only contains
    // the PROXY_MANAGED placeholder and the local proxy address, not the user's real config. Once
    // imported it would become the direct pointer (SSOT), and on leaving the proxy the
    // placeholder would be written back to live as if it were the real config.
    // Typical trigger: changing app_config_dir while in proxy mode and restarting, with the
    // first-start import into a new database.
    if state.proxy_service.live_has_proxy_placeholder(&app_type) {
        return Err(AppError::localized(
            "provider.import.live_taken_over",
            "Live 配置当前处于代理接管状态（包含占位符），不能导入为供应商。请先关闭代理接管或恢复 Live 配置后重试。",
            "The live config is currently taken over by the proxy (contains placeholders) and cannot be imported as a provider. Disable proxy takeover or restore the live config first.",
        ));
    }

    let settings_config = match app_type {
        AppType::Codex => crate::codex_config::read_codex_live_settings()?,
        AppType::GrokBuild => {
            let mut settings = crate::grok_config::read_grok_live_settings()?;
            let config = settings
                .get("config")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // The official login state (no custom model table) must error here: this function is
            // also called by the startup auto-import, and the project-wide convention is "startup
            // auto-import only produces default, never official entries", otherwise deleted
            // official entries would come back on every restart.
            // Successful import of the official state (adding the official entry and activating
            // it) is only hooked into the manual import command layer
            // (`import_default_config_internal`).
            crate::grok_config::validate_config_toml(config)?;
            crate::grok_config::strip_grok_mcp_servers_from_settings(&mut settings)?;
            settings
        }
        AppType::Claude => {
            let settings_path = get_claude_settings_path();
            if !settings_path.exists() {
                return Err(AppError::localized(
                    "claude.live.missing",
                    "Claude Code 配置文件不存在",
                    "Claude settings file is missing",
                ));
            }
            let mut v = read_json_file::<Value>(&settings_path)?;
            let _ = normalize_claude_models_in_value(&mut v);
            v
        }
        AppType::ClaudeDesktop => {
            return Err(AppError::localized(
                "claude_desktop.import_unsupported",
                "Claude Desktop 3P 配置不能通过通用导入读取，请使用“从 Claude 导入兼容供应商”。",
                "Claude Desktop 3P config cannot be imported through the generic import flow. Use 'Import compatible providers from Claude' instead.",
            ));
        }
        AppType::ClaudeScience => {
            return Err(AppError::localized(
                "claude_science.import_unsupported",
                "Claude Science 不保存供应商配置文件，通用导入不适用。",
                "Claude Science keeps no provider file; the generic import does not apply.",
            ));
        }
        AppType::Gemini => {
            use crate::gemini_config::{
                env_to_json, get_gemini_env_path, get_gemini_settings_path, read_gemini_env,
            };

            // Read .env file (environment variables)
            let env_path = get_gemini_env_path();
            if !env_path.exists() {
                return Err(AppError::localized(
                    "gemini.live.missing",
                    "Gemini 配置文件不存在",
                    "Gemini configuration file is missing",
                ));
            }

            let env_map = read_gemini_env()?;
            let env_json = env_to_json(&env_map);
            let env_obj = env_json.get("env").cloned().unwrap_or_else(|| json!({}));

            // Read settings.json file (MCP config etc.)
            let settings_path = get_gemini_settings_path();
            let config_obj = if settings_path.exists() {
                read_json_file(&settings_path)?
            } else {
                json!({})
            };

            // Return complete structure: { "env": {...}, "config": {...} }
            json!({
                "env": env_obj,
                "config": config_obj
            })
        }
        // OpenCode, OpenClaw and Hermes use additive mode and are handled by early return above
        AppType::OpenCode | AppType::OpenClaw | AppType::Hermes | AppType::Pi | AppType::Mcode => {
            unreachable!("additive mode apps are handled by early return")
        }
    };

    let mut provider = Provider::with_id(
        "default".to_string(),
        "default".to_string(),
        settings_config,
        None,
    );
    provider.category = Some(
        if matches!(app_type, AppType::Codex) {
            let config_text = provider
                .settings_config
                .get("config")
                .and_then(Value::as_str);
            let has_provider_key = crate::codex_config::extract_codex_api_key(
                provider.settings_config.get("auth"),
                config_text,
            )
            .is_some();
            let has_login_material = provider
                .settings_config
                .get("auth")
                .is_some_and(crate::codex_config::codex_auth_has_login_material);

            if has_login_material && !has_provider_key {
                "official"
            } else {
                "custom"
            }
        } else {
            "custom"
        }
        .to_string(),
    );

    state.db.save_provider(app_type.as_str(), &provider)?;
    state
        .db
        .set_current_provider(app_type.as_str(), &provider.id)?;
    crate::settings::set_current_provider(&app_type, Some(provider.id.as_str()))?;

    // While first importing an existing config, add the official entry along the way, matching
    // the other apps' feel of "first start = import default + seed official entries". The
    // grokbuild seed was introduced after the `official_providers_seeded` flag, so the main
    // seeding won't run again for existing databases and it can only be added with the import
    // action.
    // Only runs when the import succeeds; a live that can't be imported at all (missing file /
    // syntax error / incomplete config) never gets here. Failures only warn.
    if matches!(app_type, AppType::GrokBuild) {
        if let Err(e) = state.db.ensure_official_seed_by_id(
            crate::database::GROKBUILD_OFFICIAL_PROVIDER_ID,
            AppType::GrokBuild,
        ) {
            log::warn!("Failed to ensure grokbuild-official seed after import: {e}");
        }
    }

    Ok(true) // Actually imported
}

/// Decide whether startup should auto-import the current live config as `default`.
///
/// This is intentionally stricter than the manual import path:
/// if the app already has any provider row at all (including official seeds),
/// startup must skip auto-import to avoid recreating `default` on each launch.
pub fn should_import_default_config_on_startup(
    state: &AppState,
    app_type: &AppType,
) -> Result<bool, AppError> {
    if app_type.is_additive_mode() {
        return Ok(false);
    }

    Ok(!state.db.has_any_provider_for_app(app_type.as_str())?)
}

/// Remove an OpenCode provider from the live configuration
///
/// This is specific to OpenCode's additive mode - removing a provider
/// from the opencode.json file.
pub(crate) fn remove_opencode_provider_from_live(provider_id: &str) -> Result<(), AppError> {
    use crate::opencode_config;

    // Check if OpenCode config directory exists
    if !opencode_config::get_opencode_dir().exists() {
        log::debug!("OpenCode config directory doesn't exist, skipping removal of '{provider_id}'");
        return Ok(());
    }

    opencode_config::remove_provider(provider_id)?;
    log::info!("OpenCode provider '{provider_id}' removed from live config");

    Ok(())
}

/// Import all providers from OpenCode live config to database
///
/// This imports existing providers from ~/.config/opencode/opencode.json
/// into the MultiClaude database. Each provider found will be added to the
/// database with is_current set to false.
pub fn import_opencode_providers_from_live(state: &AppState) -> Result<usize, AppError> {
    use crate::opencode_config;
    use crate::provider::{OpenCodeConfigFormat, OpenCodeProviderConfig};
    use serde::Deserialize;

    let providers = opencode_config::get_providers_with_format()?;
    if providers.is_empty() {
        return Ok(0);
    }

    let mut imported = 0;
    let mut updated = 0;
    let existing_ids = state.db.get_provider_ids("opencode")?;

    for (id, (settings_config, format)) in providers {
        // Keep validation and display-name extraction separate from persistence.
        // Serializing this partial type would discard fields such as api, env,
        // and models.<id>.limit.input before they ever reach the database.
        let name = match format {
            OpenCodeConfigFormat::V1 => {
                match OpenCodeProviderConfig::deserialize(&settings_config) {
                    Ok(config) => config.name,
                    Err(e) => {
                        log::warn!("Failed to parse provider '{id}': {e}");
                        continue;
                    }
                }
            }
            OpenCodeConfigFormat::V2 => settings_config
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        let native_format =
            (format == OpenCodeConfigFormat::V2).then_some(OpenCodeConfigFormat::V2);

        if existing_ids.contains(&id) {
            match state.db.get_provider_by_id(&id, "opencode") {
                Ok(Some(existing)) => {
                    let display_name = name.clone().unwrap_or_else(|| existing.name.clone());
                    if existing.settings_config != settings_config
                        || existing.name != display_name
                        || existing.opencode_config_format() != native_format
                    {
                        let mut provider = existing;
                        provider.name = display_name;
                        provider.settings_config = settings_config;
                        provider
                            .meta
                            .get_or_insert_with(Default::default)
                            .opencode_config_format = native_format;
                        if let Err(e) = state.db.save_provider("opencode", &provider) {
                            log::warn!(
                                "Failed to update OpenCode provider '{id}' from live config: {e}"
                            );
                        } else {
                            updated += 1;
                            log::info!("Updated OpenCode provider '{id}' from live config");
                        }
                    }
                }
                Ok(None) => {
                    log::warn!("OpenCode provider '{id}' disappeared while importing live config")
                }
                Err(e) => log::warn!("Failed to look up OpenCode provider '{id}': {e}"),
            }
            continue;
        }

        // Create provider
        let display_name = name.unwrap_or_else(|| id.clone());
        let mut provider = Provider::with_id(id.clone(), display_name, settings_config, None);
        provider.meta = Some(crate::provider::ProviderMeta {
            live_config_managed: Some(true),
            opencode_config_format: native_format,
            ..Default::default()
        });

        // Save to database
        if let Err(e) = state.db.save_provider("opencode", &provider) {
            log::warn!("Failed to import OpenCode provider '{id}': {e}");
            continue;
        }

        imported += 1;
        log::info!("Imported OpenCode provider '{id}' from live config");
    }

    Ok(imported + updated)
}

/// Import all providers from OpenClaw live config to database
///
/// This imports existing providers from ~/.openclaw/openclaw.json
/// into the MultiClaude database. Each provider found will be added to the
/// database with is_current set to false.
pub fn import_openclaw_providers_from_live(state: &AppState) -> Result<usize, AppError> {
    use crate::openclaw_config;

    let providers = openclaw_config::get_typed_providers()?;
    if providers.is_empty() {
        return Ok(0);
    }

    let mut imported = 0;
    let mut updated = 0;
    let existing_ids = state.db.get_provider_ids("openclaw")?;

    for (id, config) in providers {
        // Validate: skip entries with empty id or no models
        if id.trim().is_empty() {
            log::warn!("Skipping OpenClaw provider with empty id");
            continue;
        }
        if config.models.is_empty() {
            log::warn!("Skipping OpenClaw provider '{id}': no models defined");
            continue;
        }

        // Convert to Value for settings_config
        let settings_config = match serde_json::to_value(&config) {
            Ok(v) => v,
            Err(e) => {
                log::warn!("Failed to serialize OpenClaw provider '{id}': {e}");
                continue;
            }
        };

        if existing_ids.contains(&id) {
            match state.db.get_provider_by_id(&id, "openclaw") {
                Ok(Some(existing)) => {
                    if existing.settings_config != settings_config {
                        let mut provider = existing;
                        provider.settings_config = settings_config;
                        if let Err(e) = state.db.save_provider("openclaw", &provider) {
                            log::warn!(
                                "Failed to update OpenClaw provider '{id}' from live config: {e}"
                            );
                        } else {
                            updated += 1;
                            log::info!("Updated OpenClaw provider '{id}' from live config");
                        }
                    }
                }
                Ok(None) => {
                    log::warn!("OpenClaw provider '{id}' disappeared while importing live config")
                }
                Err(e) => log::warn!("Failed to look up OpenClaw provider '{id}': {e}"),
            }
            continue;
        }

        // Determine display name: use first model name if available, otherwise use id
        let display_name = config
            .models
            .first()
            .and_then(|m| m.name.clone())
            .unwrap_or_else(|| id.clone());

        // Create provider
        let mut provider = Provider::with_id(id.clone(), display_name, settings_config, None);
        provider.meta = Some(crate::provider::ProviderMeta {
            live_config_managed: Some(true),
            ..Default::default()
        });

        // Save to database
        if let Err(e) = state.db.save_provider("openclaw", &provider) {
            log::warn!("Failed to import OpenClaw provider '{id}': {e}");
            continue;
        }

        imported += 1;
        log::info!("Imported OpenClaw provider '{id}' from live config");
    }

    Ok(imported + updated)
}

/// Import all providers from Hermes live config to database
///
/// This imports existing providers from ~/.hermes/config.yaml
/// into the MultiClaude database. Each provider found will be added to the
/// database with is_current set to false.
pub fn import_hermes_providers_from_live(state: &AppState) -> Result<usize, AppError> {
    use crate::hermes_config;

    let providers = hermes_config::get_providers()?;
    if providers.is_empty() {
        return Ok(0);
    }

    let mut imported = 0;
    let mut updated = 0;
    let existing_ids = state.db.get_provider_ids("hermes")?;

    for (name, config) in providers {
        // Validate: skip entries with empty name
        if name.trim().is_empty() {
            log::warn!("Skipping Hermes provider with empty name");
            continue;
        }

        if existing_ids.contains(&name) {
            match state.db.get_provider_by_id(&name, "hermes") {
                Ok(Some(existing)) => {
                    if existing.settings_config != config {
                        let mut provider = existing;
                        provider.settings_config = config;
                        if let Err(e) = state.db.save_provider("hermes", &provider) {
                            log::warn!(
                                "Failed to update Hermes provider '{name}' from live config: {e}"
                            );
                        } else {
                            updated += 1;
                            log::info!("Updated Hermes provider '{name}' from live config");
                        }
                    }
                }
                Ok(None) => {
                    log::warn!("Hermes provider '{name}' disappeared while importing live config")
                }
                Err(e) => log::warn!("Failed to look up Hermes provider '{name}': {e}"),
            }
            continue;
        }

        // Create provider
        let mut provider = Provider::with_id(name.clone(), name.clone(), config, None);
        provider.meta = Some(crate::provider::ProviderMeta {
            live_config_managed: Some(true),
            ..Default::default()
        });

        // Save to database
        if let Err(e) = state.db.save_provider("hermes", &provider) {
            log::warn!("Failed to import Hermes provider '{name}': {e}");
            continue;
        }

        imported += 1;
        log::info!("Imported Hermes provider '{name}' from live config");
    }

    Ok(imported + updated)
}

/// Remove a Hermes provider from live config
///
/// This removes a specific provider from ~/.hermes/config.yaml
/// without affecting other providers in the file.
pub fn remove_hermes_provider_from_live(provider_id: &str) -> Result<(), AppError> {
    use crate::hermes_config;

    // Check if Hermes config directory exists
    if !hermes_config::get_hermes_dir().exists() {
        log::debug!("Hermes config directory doesn't exist, skipping removal of '{provider_id}'");
        return Ok(());
    }

    hermes_config::remove_provider(provider_id)?;
    log::info!("Hermes provider '{provider_id}' removed from live config");

    Ok(())
}

/// Remove an OpenClaw provider from live config
///
/// This removes a specific provider from ~/.openclaw/openclaw.json
/// without affecting other providers in the file.
pub fn remove_openclaw_provider_from_live(provider_id: &str) -> Result<(), AppError> {
    use crate::openclaw_config;

    // Check if OpenClaw config directory exists
    if !openclaw_config::get_openclaw_dir().exists() {
        log::debug!("OpenClaw config directory doesn't exist, skipping removal of '{provider_id}'");
        return Ok(());
    }

    openclaw_config::remove_provider(provider_id)?;
    log::info!("OpenClaw provider '{provider_id}' removed from live config");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_common_config_remove_strips_what_old_versions_merged() {
        let settings = json!({
            "env": {
                "ANTHROPIC_API_KEY": "sk-test"
            }
        });
        let snippet = r#"{
  "includeCoAuthoredBy": false,
  "env": {
    "CLAUDE_CODE_USE_BEDROCK": "1"
  }
}"#;

        // What the row looks like when the old version deep-merged the snippet into it on
        // switching.
        let applied = json!({
            "env": {
                "ANTHROPIC_API_KEY": "sk-test",
                "CLAUDE_CODE_USE_BEDROCK": "1"
            },
            "includeCoAuthoredBy": false
        });

        let stripped =
            remove_common_config_from_settings(&AppType::Claude, &applied, snippet).unwrap();
        assert_eq!(stripped, settings);
    }

    #[test]
    fn codex_common_config_remove_strips_what_old_versions_merged() {
        let settings = json!({
            "auth": {
                "OPENAI_API_KEY": "sk-test"
            },
            "config": "model_provider = \"openai\"\n[general]\nmodel = \"gpt-5\"\n"
        });
        let snippet = "[shared]\nreasoning = \"medium\"\n";

        // What the row looks like when the old version merged the snippet into it on switching.
        let applied = json!({
            "auth": {
                "OPENAI_API_KEY": "sk-test"
            },
            "config": "model_provider = \"openai\"\n[general]\nmodel = \"gpt-5\"\n\n[shared]\nreasoning = \"medium\"\n"
        });

        let stripped =
            remove_common_config_from_settings(&AppType::Codex, &applied, snippet).unwrap();
        assert_eq!(stripped, settings);
    }

    #[test]
    fn codex_managed_oauth_live_auth_matches_codex_cli_shape() {
        assert_eq!(
            codex_managed_oauth_live_auth(
                "acct-managed",
                "access-token",
                Some("id-token"),
                "refresh-token",
                "2026-01-02T03:04:05.000000000Z",
            ),
            json!({
                "auth_mode": "chatgpt",
                "OPENAI_API_KEY": null,
                "tokens": {
                    "id_token": "id-token",
                    "access_token": "access-token",
                    "refresh_token": "refresh-token",
                    "account_id": "acct-managed"
                },
                "last_refresh": "2026-01-02T03:04:05.000000000Z"
            }),
            "managed live auth must carry refresh_token + last_refresh so the Codex CLI can self-refresh"
        );
    }

    #[test]
    fn codex_managed_oauth_live_auth_without_id_token_omits_it() {
        assert_eq!(
            codex_managed_oauth_live_auth(
                "acct-managed",
                "access-token",
                None,
                "refresh-token",
                "2026-01-02T03:04:05.000000000Z",
            ),
            json!({
                "auth_mode": "chatgpt",
                "OPENAI_API_KEY": null,
                "tokens": {
                    "access_token": "access-token",
                    "refresh_token": "refresh-token",
                    "account_id": "acct-managed"
                },
                "last_refresh": "2026-01-02T03:04:05.000000000Z"
            }),
            "without a stored id_token the field is omitted rather than written as null"
        );
    }

    #[test]
    fn explicit_common_config_flag_overrides_legacy_subset_detection() {
        let mut provider = Provider::with_id(
            "claude-test".to_string(),
            "Claude Test".to_string(),
            json!({
                "includeCoAuthoredBy": false
            }),
            None,
        );
        provider.meta = Some(crate::provider::ProviderMeta {
            common_config_enabled: Some(false),
            ..Default::default()
        });

        assert!(
            !provider_uses_common_config(
                &AppType::Claude,
                &provider,
                Some(r#"{ "includeCoAuthoredBy": false }"#),
            ),
            "explicit false should win over legacy subset detection"
        );
    }

    #[test]
    fn claude_common_config_array_subset_detection_and_strip_preserve_extra_items() {
        let settings = json!({
            "allowedTools": ["tool1", "tool2"]
        });
        let snippet = r#"{
  "allowedTools": ["tool1"]
}"#;

        assert!(
            settings_contain_common_config(&AppType::Claude, &settings, snippet),
            "array subset should be detected for legacy providers"
        );

        let stripped =
            remove_common_config_from_settings(&AppType::Claude, &settings, snippet).unwrap();
        assert_eq!(
            stripped,
            json!({
                "allowedTools": ["tool2"]
            })
        );
    }

    #[test]
    fn codex_common_config_array_subset_detection_and_strip_preserve_extra_items() {
        let settings = json!({
            "auth": {},
            "config": "allowed_tools = [\"tool1\", \"tool2\"]\n"
        });
        let snippet = "allowed_tools = [\"tool1\"]\n";

        assert!(
            settings_contain_common_config(&AppType::Codex, &settings, snippet),
            "TOML array subset should be detected for legacy providers"
        );

        let stripped =
            remove_common_config_from_settings(&AppType::Codex, &settings, snippet).unwrap();
        assert_eq!(stripped["auth"], json!({}));
        let stripped_config = stripped["config"].as_str().unwrap_or_default();
        let parsed = stripped_config
            .parse::<DocumentMut>()
            .expect("stripped codex config should remain valid TOML");
        let allowed_tools = parsed["allowed_tools"]
            .as_array()
            .expect("allowed_tools should remain an array");
        let values: Vec<&str> = allowed_tools
            .iter()
            .map(|value| value.as_str().expect("tool id should be string"))
            .collect();
        assert_eq!(values, vec!["tool2"]);
    }
}

//! Tauri commands related to the proxy service
//!
//! Provides the API called by the frontend

use crate::error::AppError;
use crate::proxy::types::*;
use crate::proxy::{CircuitBreakerConfig, CircuitBreakerStats};
use crate::store::AppState;
use std::str::FromStr;

fn require_proxy_app(app_type: &str) -> Result<crate::app_config::AppType, String> {
    let app = crate::app_config::AppType::from_str(app_type)
        .map_err(|error| format!("无效的应用类型: {error}"))?;
    if !app.supports_local_proxy() {
        return Err(format!("{} 不支持本地路由", app.as_str()));
    }
    Ok(app)
}

/// Start the proxy server (only starts the service, without taking over the Live config)
#[tauri::command]
pub async fn start_proxy_server(
    state: tauri::State<'_, AppState>,
) -> Result<ProxyServerInfo, String> {
    state.proxy_service.start().await
}

/// Stop the proxy server (only stops the service, without restoring/cleaning the Live takeover
/// state)
#[tauri::command]
pub async fn stop_proxy_server(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let takeover = state.proxy_service.get_takeover_status().await?;
    if takeover.claude
        || takeover.codex
        || takeover.gemini
        || takeover.grokbuild
        || takeover.opencode
        || takeover.openclaw
    {
        return Err(
            "仍有应用处于代理接管状态，请先在设置中关闭对应应用接管后再停止本地路由。".to_string(),
        );
    }

    state.proxy_service.stop().await
}

/// Turn off local routing: all apps go back to direct, then stop the proxy server
#[tauri::command]
pub async fn stop_proxy_with_restore(state: tauri::State<'_, AppState>) -> Result<(), String> {
    crate::mode::controller::exit_all(state.inner()).await
}

/// Get the takeover status of each app
#[tauri::command]
pub async fn get_proxy_takeover_status(
    state: tauri::State<'_, AppState>,
) -> Result<ProxyTakeoverStatus, String> {
    state.proxy_service.get_takeover_status().await
}

/// Enter / exit proxy mode for the given app. When `stack` is true, Stack mode is entered (either
/// this or routing mode), and `route` is the routing target chosen in the confirmation dialog (in
/// Stack mode it is the default provider; if omitted, the last route is reused); neither is looked
/// at when exiting.
#[tauri::command]
pub async fn set_proxy_takeover_for_app(
    state: tauri::State<'_, AppState>,
    app_type: String,
    enabled: bool,
    stack: Option<bool>,
    route: Option<String>,
) -> Result<(), String> {
    let app = require_proxy_app(&app_type)?;
    if enabled {
        crate::mode::controller::enter_with_route(
            state.inner(),
            &app,
            stack.unwrap_or(false),
            route.as_deref(),
        )
        .await
    } else {
        crate::mode::controller::exit(state.inner(), &app).await
    }
}

/// For the mode row of the app page: the effective mode, the routing target (when direct, the
/// provider last routed to), and the direct provider.
#[tauri::command]
pub fn get_app_mode(
    state: tauri::State<'_, AppState>,
    app_type: String,
) -> Result<crate::mode::controller::AppModeView, String> {
    let app = require_proxy_app(&app_type)?;
    crate::mode::controller::app_mode_view(state.inner(), &app)
}

/// Set the routing target (the default provider in aggregation mode). In direct mode it is only
/// recorded and used the next time routing / aggregation mode is entered; if already in routing /
/// aggregation mode it takes effect immediately.
#[tauri::command]
pub async fn set_proxy_route(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    app_type: String,
    provider_id: String,
) -> Result<(), String> {
    let app = require_proxy_app(&app_type)?;
    let result = crate::mode::controller::set_route(state.inner(), &app, &provider_id).await;
    // When already in routing / aggregation mode, what changes is the provider in use, and the
    // tray follows
    crate::tray::refresh_tray_menu(&app_handle);
    result
}

/// Apps that couldn't connect to the proxy at startup and have fallen back to direct (cleared once
/// fetched).
#[tauri::command]
pub fn take_startup_attach_failures() -> Vec<crate::mode::controller::StartupAttachFailure> {
    crate::mode::controller::take_startup_attach_failures()
}

/// When switching between routing and Stack in settings: Claude Code and Codex that are in the
/// other mode (Stack mode when `stack` is true) first go back to direct. Returns the apps that
/// went back to direct.
#[tauri::command]
pub async fn exit_proxy_apps_in_mode(
    state: tauri::State<'_, AppState>,
    stack: bool,
) -> Result<Vec<String>, String> {
    crate::mode::controller::exit_apps_in_mode(state.inner(), stack).await
}

/// Direct pointer: the provider written back when exiting the proxy in proxy mode
#[tauri::command]
pub fn get_direct_provider(
    state: tauri::State<'_, AppState>,
    app_type: String,
) -> Result<Option<String>, String> {
    let app = require_proxy_app(&app_type)?;
    crate::mode::controller::direct_provider_id(state.inner(), &app).map_err(|e| e.to_string())
}

/// Stack models: each provider on the member list and the model ids it publishes, plus the Codex
/// clients still using the old model list
#[tauri::command]
pub async fn get_proxy_stack(
    state: tauri::State<'_, AppState>,
    app_type: String,
) -> Result<crate::mode::stack::StackView, String> {
    let app = require_proxy_app(&app_type)?;
    crate::mode::controller::stack_view_with_clients(state.inner(), &app).await
}

/// Restart Codex's managed daemon (the one the `codex` TUI connects to) so it rereads the model
/// catalog. This interrupts tasks running in the daemon, so call it only after the user confirms.
#[tauri::command]
pub async fn restart_codex_app_server_daemon(
) -> Result<crate::services::provider::codex_client_catalog::RestartOutcome, String> {
    crate::services::provider::codex_direct::off_runtime(
        crate::services::provider::codex_client_catalog::restart_daemon,
    )
    .await
    .map_err(|error| error.to_string())?
}

/// The user dismisses the "Codex may still be using the old one" notice (the one shown when
/// processes can't be seen): record the current model catalog and file login, and don't notify
/// again for the same ones.
#[tauri::command]
pub async fn acknowledge_codex_stale_clients() -> Result<(), String> {
    crate::services::provider::codex_direct::off_runtime(|| {
        crate::services::provider::codex_client_catalog::acknowledge(
            &crate::live::engine::DeviceStore::for_device(),
        )
    })
    .await
    .map_err(|error| error.to_string())
}

/// Stack models: add a provider to or remove it from the member list (`enabled` is the target
/// value). On success returns a notice about Stack models the client can't see or can't see
/// completely; on failure, `partial` being true means it was partially written, and the next
/// operation or a MultiClaude restart completes it.
#[tauri::command]
pub async fn set_proxy_stack_member(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    app_type: String,
    provider_id: String,
    enabled: bool,
) -> Result<Option<&'static str>, crate::mode::controller::StackWriteError> {
    let app = require_proxy_app(&app_type)
        .map_err(crate::mode::controller::StackWriteError::unchanged)?;
    let result =
        crate::mode::controller::set_stack_member(state.inner(), &app, &provider_id, enabled).await;
    // The tray's aggregation submenu lists only members; a partial write has already changed the
    // member list too, so always rebuild. Without rebuilding, the tray would still list the
    // provider just removed, and clicking it would add it back and make it the default
    crate::tray::refresh_tray_menu(&app_handle);
    result
}

/// When models aggregated for Codex are blocked by another model catalog, use the catalog
/// generated by MultiClaude instead (removing the `model_catalog_json` that points to another
/// file). Returns the notices remaining afterwards.
#[tauri::command]
pub async fn adopt_codex_stack_catalog(
    state: tauri::State<'_, AppState>,
) -> Result<Option<&'static str>, String> {
    crate::mode::controller::adopt_codex_stack_catalog(state.inner()).await
}

/// Get the proxy server status
#[tauri::command]
pub async fn get_proxy_status(state: tauri::State<'_, AppState>) -> Result<ProxyStatus, String> {
    state.proxy_service.get_status().await
}

/// Get the proxy config
#[tauri::command]
pub async fn get_proxy_config(state: tauri::State<'_, AppState>) -> Result<ProxyConfig, String> {
    state.proxy_service.get_config().await
}

/// Update the proxy config
#[tauri::command]
pub async fn update_proxy_config(
    state: tauri::State<'_, AppState>,
    config: ProxyConfig,
) -> Result<(), String> {
    if state.proxy_service.update_config(&config).await? {
        // The proxy changed address: rewrite the clients connected to the proxy with the new
        // address.
        crate::mode::controller::resync_routes(state.inner()).await?;
    }
    Ok(())
}

// ==================== Global & Per-App Config ====================

/// Get the global proxy config
///
/// Returns the unified global config fields (proxy switch, listen address, port, logging switch)
#[tauri::command]
pub async fn get_global_proxy_config(
    state: tauri::State<'_, AppState>,
) -> Result<GlobalProxyConfig, String> {
    let db = &state.db;
    db.get_global_proxy_config()
        .await
        .map_err(|e| e.to_string())
}

/// Update the global proxy config
///
/// Updates the unified global config fields, mirrored into four rows, without touching each app's
/// own retry and timeout. The button on the settings page says "保存并重启服务" (save and restart
/// service): if the address or port changed while the service is running, restart it, then rewrite
/// the routed clients with the new address (including Claude Desktop's model mapping card); the
/// logging switch takes effect immediately. Only writing to the database would leave the service
/// listening on the old port and the clients still pointing at the old port.
#[tauri::command]
pub async fn update_global_proxy_config(
    state: tauri::State<'_, AppState>,
    config: GlobalProxyConfig,
) -> Result<(), String> {
    let restarted = state.proxy_service.update_global_config(&config).await?;
    if restarted {
        resync_proxy_clients(state.inner()).await?;
    }
    Ok(())
}

/// Get the client address: the proxy host written into client configs; empty means derive it from
/// the listen address.
#[tauri::command]
pub async fn get_proxy_client_host() -> Result<String, String> {
    Ok(crate::settings::get_proxy_client_host().unwrap_or_default())
}

/// Save the client address, then rewrite the routed clients with the new address, without
/// restarting the service. It is stored in the local settings.json: this address only makes sense
/// for this machine and must not be synced to other devices with the database. Rewrite on every
/// save: if the last rewrite failed, saving again unchanged after fixing the client files is the
/// retry; when the client already has this address the rewrite doesn't touch the file.
#[tauri::command]
pub async fn set_proxy_client_host(
    state: tauri::State<'_, AppState>,
    host: String,
) -> Result<(), String> {
    save_proxy_client_host(state.inner(), &host).await
}

pub(crate) async fn save_proxy_client_host(state: &AppState, host: &str) -> Result<(), String> {
    crate::settings::set_proxy_client_host(host).map_err(|e| e.to_string())?;
    resync_proxy_clients(state).await
}

/// Rewrite the routed clients with the current proxy address, including Claude Desktop's model
/// mapping card.
async fn resync_proxy_clients(state: &AppState) -> Result<(), String> {
    let mut failures = Vec::new();
    if let Err(error) = crate::mode::controller::resync_routes(state).await {
        failures.push(error);
    }
    if let Err(error) = resync_claude_desktop_gateway(&state.db) {
        failures.push(format!("claude-desktop: {error}"));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

/// Claude Desktop's model mapping card hardcodes the local gateway address in the profile and is
/// not among the four routed apps of `resync_routes`: when the service changes address, rewrite it
/// according to the current card.
fn resync_claude_desktop_gateway(db: &crate::database::Database) -> Result<(), String> {
    // In aggregation mode the profile doesn't belong to any one provider, so rewrite it by
    // aggregation.
    if crate::mode::stack::stack_mode_now(&crate::app_config::AppType::ClaudeDesktop) {
        return crate::claude_desktop_config::apply_aggregated(db).map_err(|e| e.to_string());
    }
    if !crate::claude_desktop_config::current_provider_uses_proxy(db) {
        return Ok(());
    }
    let Some(provider) =
        crate::mode::current::direct_provider(db, &crate::app_config::AppType::ClaudeDesktop)
            .map_err(|e| e.to_string())?
    else {
        return Ok(());
    };
    crate::claude_desktop_config::apply_provider(db, &provider).map_err(|e| e.to_string())
}

/// Get the proxy config of the given app
///
/// Returns the app-level config (enabled, auto_failover, timeouts, circuit breaker, etc.)
#[tauri::command]
pub async fn get_proxy_config_for_app(
    state: tauri::State<'_, AppState>,
    app_type: String,
) -> Result<AppProxyConfig, String> {
    require_proxy_app(&app_type)?;
    let db = &state.db;
    db.get_proxy_config_for_app(&app_type)
        .await
        .map_err(|e| e.to_string())
}

/// Update the proxy config of the given app
///
/// Updates the app-level config (enabled, auto_failover, timeouts, circuit breaker, etc.)
#[tauri::command]
pub async fn update_proxy_config_for_app(
    state: tauri::State<'_, AppState>,
    config: AppProxyConfig,
) -> Result<(), String> {
    let db = &state.db;
    let app_type = config.app_type.clone();
    let app = require_proxy_app(&app_type)?;
    let circuit_config = CircuitBreakerConfig::from(&config);
    // `enabled` is a mirror of the mode and is only rewritten by entering / exiting the proxy.
    let mut config = config;
    config.enabled = crate::mode::current::is_proxy(&app);

    db.update_proxy_config_for_app(config)
        .await
        .map_err(|e| e.to_string())?;

    state
        .proxy_service
        .update_circuit_breaker_config_for_app(&app_type, circuit_config)
        .await
}

async fn get_pricing_model_source_internal(
    state: &AppState,
    app_type: &str,
) -> Result<String, AppError> {
    let db = &state.db;
    db.get_pricing_model_source(app_type).await
}

#[cfg_attr(not(feature = "test-hooks"), doc(hidden))]
pub async fn get_pricing_model_source_test_hook(
    state: &AppState,
    app_type: &str,
) -> Result<String, AppError> {
    get_pricing_model_source_internal(state, app_type).await
}

/// Get the billing model source
#[tauri::command]
pub async fn get_pricing_model_source(
    state: tauri::State<'_, AppState>,
    app_type: String,
) -> Result<String, String> {
    get_pricing_model_source_internal(&state, &app_type)
        .await
        .map_err(|e| e.to_string())
}

async fn set_pricing_model_source_internal(
    state: &AppState,
    app_type: &str,
    value: &str,
) -> Result<(), AppError> {
    let db = &state.db;
    db.set_pricing_model_source(app_type, value).await
}

#[cfg_attr(not(feature = "test-hooks"), doc(hidden))]
pub async fn set_pricing_model_source_test_hook(
    state: &AppState,
    app_type: &str,
    value: &str,
) -> Result<(), AppError> {
    set_pricing_model_source_internal(state, app_type, value).await
}

/// Set the billing model source
#[tauri::command]
pub async fn set_pricing_model_source(
    state: tauri::State<'_, AppState>,
    app_type: String,
    value: String,
) -> Result<(), String> {
    set_pricing_model_source_internal(&state, &app_type, &value)
        .await
        .map_err(|e| e.to_string())
}

/// Check whether the proxy server is running
#[tauri::command]
pub async fn is_proxy_running(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    Ok(state.proxy_service.is_running().await)
}

/// Check whether Live takeover mode is active
#[tauri::command]
pub async fn is_live_takeover_active(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    state.proxy_service.is_takeover_active().await
}

/// Switch provider in proxy mode (hot switch)
#[tauri::command]
pub async fn switch_proxy_provider(
    state: tauri::State<'_, AppState>,
    app_type: String,
    provider_id: String,
) -> Result<(), String> {
    let app = require_proxy_app(&app_type)?;
    crate::mode::controller::switch_route(state.inner(), &app, &provider_id).await
}

// ==================== Failover commands ====================

/// Get provider health status
#[tauri::command]
pub async fn get_provider_health(
    state: tauri::State<'_, AppState>,
    provider_id: String,
    app_type: String,
) -> Result<ProviderHealth, String> {
    require_proxy_app(&app_type)?;
    let db = &state.db;
    db.get_provider_health(&provider_id, &app_type)
        .await
        .map_err(|e| e.to_string())
}

/// Reset the circuit breaker
///
/// After the reset, check whether to switch back to a higher-priority provider in the queue:
/// 1. Check whether automatic failover is enabled
/// 2. If the recovered provider has a higher priority in the queue (smaller queue_order), switch
///    automatically
#[tauri::command]
pub async fn reset_circuit_breaker(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    provider_id: String,
    app_type: String,
) -> Result<(), String> {
    let app = require_proxy_app(&app_type)?;
    // 1. Reset the health status in the database
    let db = &state.db;
    db.update_provider_health(&provider_id, &app_type, true, None)
        .await
        .map_err(|e| e.to_string())?;

    // 2. If the proxy is running, reset the in-memory circuit breaker state
    state
        .proxy_service
        .reset_provider_circuit_breaker(&provider_id, &app_type)
        .await?;

    // 3. Check whether to switch back to a higher-priority provider
    // Only run when the app is in proxy mode and automatic failover is enabled
    let app_in_proxy = crate::mode::current::is_proxy(&app);
    let auto_failover_enabled = match db.get_proxy_config_for_app(&app_type).await {
        Ok(config) => config.auto_failover_enabled,
        Err(e) => {
            log::error!("[{app_type}] Failed to read proxy_config: {e}, defaulting to disabled");
            false
        }
    };

    if app_in_proxy && auto_failover_enabled && state.proxy_service.is_running().await {
        // The provider the proxy is currently routing to
        let current_id =
            crate::mode::current::provider_for(db, &app, crate::mode::current::Purpose::InUse)
                .map_err(|e| e.to_string())?;

        if let Some(current_id) = current_id {
            // Get the failover queue
            let queue = db
                .get_failover_queue(&app_type)
                .map_err(|e| e.to_string())?;

            // Find the positions of the recovered provider and the current provider in the queue
            // (using sort_index)
            let restored_order = queue
                .iter()
                .find(|item| item.provider_id == provider_id)
                .and_then(|item| item.sort_index);

            let current_order = queue
                .iter()
                .find(|item| item.provider_id == current_id)
                .and_then(|item| item.sort_index);

            // If the recovered provider has a higher priority (smaller sort_index), switch
            if let (Some(restored), Some(current)) = (restored_order, current_order) {
                if restored < current {
                    log::info!(
                        "[Recovery] 供应商 {provider_id} 已恢复且优先级更高 (P{restored} vs P{current})，自动切换"
                    );

                    // Get the provider name for logs and events
                    let provider_name = db
                        .get_all_providers(&app_type)
                        .ok()
                        .and_then(|providers| providers.get(&provider_id).map(|p| p.name.clone()))
                        .unwrap_or_else(|| provider_id.clone());

                    // Create the failover switch manager and perform the switch
                    let switch_manager =
                        crate::proxy::failover_switch::FailoverSwitchManager::new();
                    if let Err(e) = switch_manager
                        .try_switch(Some(&app_handle), &app_type, &provider_id, &provider_name)
                        .await
                    {
                        log::error!("[Recovery] 自动切换失败: {e}");
                    }
                }
            }
        }
    }

    Ok(())
}

/// Get the circuit breaker config
#[tauri::command]
pub async fn get_circuit_breaker_config(
    state: tauri::State<'_, AppState>,
) -> Result<CircuitBreakerConfig, String> {
    let db = &state.db;
    db.get_circuit_breaker_config()
        .await
        .map_err(|e| e.to_string())
}

/// Update the circuit breaker config
#[tauri::command]
pub async fn update_circuit_breaker_config(
    state: tauri::State<'_, AppState>,
    config: CircuitBreakerConfig,
) -> Result<(), String> {
    let db = &state.db;

    // 1. Update the database config
    db.update_circuit_breaker_config(&config)
        .await
        .map_err(|e| e.to_string())?;

    // 2. If the proxy is running, hot-update the in-memory circuit breaker config
    state
        .proxy_service
        .update_circuit_breaker_configs(config)
        .await?;

    Ok(())
}

/// Get circuit breaker statistics (only while the proxy server is running)
#[tauri::command]
pub async fn get_circuit_breaker_stats(
    state: tauri::State<'_, AppState>,
    provider_id: String,
    app_type: String,
) -> Result<Option<CircuitBreakerStats>, String> {
    require_proxy_app(&app_type)?;
    // This feature needs access to the in-memory state of the running proxy server
    // It returns None for now; it can be implemented later by exposing an interface through
    // ProxyService
    let _ = (state, provider_id, app_type);
    Ok(None)
}

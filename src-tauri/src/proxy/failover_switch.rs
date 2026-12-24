//! Failover switch module
//!
//! Handles the provider switching logic after a successful failover, including:
//! - Deduplication (avoid several requests triggering at once)
//! - Tray menu update
//! - Frontend event emission

use crate::error::AppError;
use std::collections::HashSet;
use std::sync::Arc;
use tauri::{Emitter, Manager};
use tokio::sync::RwLock;

/// Failover switch manager
///
/// Responsible for handling the provider switch after a successful failover, making sure the UI
/// visibly reflects the provider currently in use.
#[derive(Clone, Default)]
pub struct FailoverSwitchManager {
    /// Switches in progress (key = "app_type:provider_id")
    pending_switches: Arc<RwLock<HashSet<String>>>,
}

impl FailoverSwitchManager {
    pub fn new() -> Self {
        Self {
            pending_switches: Arc::new(RwLock::new(HashSet::new())),
        }
    }

    /// Try to perform a failover switch
    ///
    /// Skip if the same switch is already in progress; otherwise run the switch logic.
    ///
    /// # Returns
    /// - `Ok(true)` - the switch was performed successfully
    /// - `Ok(false)` - the switch is already in progress, skipped
    /// - `Err(e)` - an error occurred during the switch
    pub async fn try_switch(
        &self,
        app_handle: Option<&tauri::AppHandle>,
        app_type: &str,
        provider_id: &str,
        provider_name: &str,
    ) -> Result<bool, AppError> {
        let switch_key = format!("{app_type}:{provider_id}");

        // Dedup check: skip if the same switch is already in progress
        {
            let mut pending = self.pending_switches.write().await;
            if pending.contains(&switch_key) {
                log::debug!("[Failover] 切换已在进行中，跳过: {app_type} -> {provider_id}");
                return Ok(false);
            }
            pending.insert(switch_key.clone());
        }

        // Perform the switch (making sure the pending mark is cleared at the end)
        let result = self
            .do_switch(app_handle, app_type, provider_id, provider_name)
            .await;

        // Clear the pending mark
        {
            let mut pending = self.pending_switches.write().await;
            pending.remove(&switch_key);
        }

        result
    }

    async fn do_switch(
        &self,
        app_handle: Option<&tauri::AppHandle>,
        app_type: &str,
        provider_id: &str,
        provider_name: &str,
    ) -> Result<bool, AppError> {
        // Only apps in proxy mode may perform a failover switch
        let Ok(app_enum) = app_type.parse::<crate::app_config::AppType>() else {
            return Ok(false);
        };
        if !crate::mode::current::is_proxy(&app_enum) {
            log::debug!("[Failover] {app_type} 不在路由模式，跳过切换");
            return Ok(false);
        }

        log::info!("[FO-001] 切换: {app_type} → {provider_name}");

        let mut switched = false;

        if let Some(app) = app_handle {
            if let Some(app_state) = app.try_state::<crate::store::AppState>() {
                // Only change the proxy's route; do not write client files.
                switched = crate::mode::controller::record_failover_route(
                    app_state.inner(),
                    &app_enum,
                    provider_id,
                )
                .await
                .map_err(AppError::Message)?;

                if !switched {
                    return Ok(false);
                }

                if let Ok(new_menu) = crate::tray::create_tray_menu(app, app_state.inner()) {
                    if let Some(tray) = app.tray_by_id(crate::tray::TRAY_ID) {
                        if let Err(e) = tray.set_menu(Some(new_menu)) {
                            log::error!("[Failover] 更新托盘菜单失败: {e}");
                        }
                    }
                }
            }

            // Emit the event to the frontend
            let event_data = serde_json::json!({
                "appType": app_type,
                "providerId": provider_id,
                "source": "failover"  // Mark the source as failover
            });
            if let Err(e) = app.emit("provider-switched", event_data) {
                log::error!("[Failover] 发射事件失败: {e}");
            }
        }

        Ok(switched)
    }
}

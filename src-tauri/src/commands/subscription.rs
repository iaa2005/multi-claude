use std::str::FromStr;
use tauri::{Emitter, State};

use crate::app_config::AppType;
use crate::services::subscription::SubscriptionQuota;
use crate::store::AppState;

/// Query the official subscription quota
///
/// Reads the CLI tool's existing OAuth credentials and calls the official API to get the usage
/// quota. `Ok` (success or deterministic failure) is written into `UsageCache`, notifies the tray
/// to refresh and emits `usage-cache-updated`, so the frontend React Query and the tray share the
/// same latest data; once a failure snapshot is written, `format_subscription_summary` returns
/// `None` via the `success=false` guard, and the tray suffix disappears naturally, avoiding stale
/// quota numbers lingering. `Err` (transient transport failure) writes no snapshot and doesn't
/// emit: the previous tray snapshot is kept, consistent with the frontend react-query keeping the
/// last data on reject (emitting a failure snapshot would blindly write it back into the query
/// cache via `useUsageCacheBridge`, erasing the old value that should have been kept).
#[tauri::command]
pub async fn get_subscription_quota(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    tool: String,
) -> Result<SubscriptionQuota, String> {
    let inner = crate::services::subscription::get_subscription_quota(&tool).await;
    if let Ok(snapshot) = &inner {
        if let Ok(app_type) = AppType::from_str(&tool) {
            let payload = serde_json::json!({
                "kind": "subscription",
                "appType": app_type.as_str(),
                "data": snapshot,
            });
            if let Err(e) = app.emit("usage-cache-updated", payload) {
                log::error!("emit usage-cache-updated (subscription) 失败: {e}");
            }
            state
                .usage_cache
                .put_subscription(app_type, snapshot.clone());
            crate::tray::schedule_tray_refresh(&app);
        }
    }
    inner
}

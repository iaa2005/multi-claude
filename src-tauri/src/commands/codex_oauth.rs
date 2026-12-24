//! Codex OAuth Tauri Commands
//!
//! Provides the Tauri commands related to OpenAI ChatGPT Plus/Pro OAuth authentication.
//!
//! Most auth commands are exposed to the frontend through the generic `auth_*` commands (see
//! `commands::auth`); this file defines the State wrapper and the Codex OAuth specific commands
//! for querying subscription quota and the model list.

use crate::proxy::providers::codex_oauth_auth::CodexOAuthManager;
use crate::services::model_fetch::FetchedModel;
use crate::services::subscription::{query_codex_quota, CredentialStatus, SubscriptionQuota};
use std::sync::Arc;
use tauri::State;

/// Codex OAuth authentication state
///
/// `CodexOAuthManager` already uses fine-grained locks internally and all its methods take
/// `&self`, so hold an `Arc` directly here instead of wrapping another `RwLock`: this avoids any
/// command holding a coarse lock across a network refresh and blocking other commands (switching /
/// auth center operations / token reads).
pub struct CodexOAuthState(pub Arc<CodexOAuthManager>);

/// Queries the Codex OAuth (ChatGPT Plus/Pro) subscription quota
///
/// - When `account_id` is not specified, falls back to the default account of `CodexOAuthManager`
/// - Returns `not_found` when there is no account; the frontend `SubscriptionQuotaView` silently
///   renders nothing
/// - Reuses `services::subscription::query_codex_quota`, so the wham/usage endpoint protocol is
///   exactly the same as the Codex CLI path
#[tauri::command(rename_all = "camelCase")]
pub async fn get_codex_oauth_quota(
    app: tauri::AppHandle,
    app_state: State<'_, crate::store::AppState>,
    account_id: Option<String>,
    state: State<'_, CodexOAuthState>,
) -> Result<SubscriptionQuota, String> {
    let manager = &state.0;

    // Resolves the account ID finally used: explicit > default account > no account (not_found)
    let resolved = match account_id {
        Some(id) => Some(id.trim().to_string()),
        None => manager.default_account_id().await,
    };
    let Some(id) = resolved else {
        return Ok(SubscriptionQuota::not_found("codex_oauth"));
    };

    let result = query_codex_oauth_quota_for(manager, &id).await;
    // Cache by the resolved account, even if the default/binding changes while
    // the request is in flight. Transport errors retain the last good snapshot;
    // authentication/HTTP failures replace it so the tray hides invalid quotas.
    if let Ok(quota) = &result {
        app_state.usage_cache.put_codex_oauth(id, quota.clone());
        crate::tray::schedule_tray_refresh(&app);
    }
    result
}

async fn query_codex_oauth_quota_for(
    manager: &CodexOAuthManager,
    id: &str,
) -> Result<SubscriptionQuota, String> {
    // Get the access_token (refreshing automatically when needed)
    let token = match manager.get_valid_token_for_account(id).await {
        Ok(t) => t,
        Err(e) => {
            return Ok(SubscriptionQuota::error(
                "codex_oauth",
                CredentialStatus::Expired,
                format!("Codex OAuth token unavailable: {e}"),
            ));
        }
    };
    let chatgpt_account_id = manager
        .chatgpt_account_id_for_account(id)
        .await
        .map_err(|e| e.to_string())?;

    // Transient transport failures propagate as Err (frontend rejects → retry + keep the last
    // successful value).
    query_codex_quota(
        &token,
        Some(&chatgpt_account_id),
        "codex_oauth",
        "Codex OAuth access token expired or rejected. Please re-login via cc-switch.",
    )
    .await
}

/// Gets the list of models available to Codex OAuth (ChatGPT Plus/Pro)
///
/// The ChatGPT Codex reverse proxy uses `chatgpt.com/backend-api/codex/*`, not the
/// OpenAI-compatible `/v1/models`. This reuses the access_token of the managed OAuth account and
/// reads the model list endpoint exposed by the Codex backend directly.
#[tauri::command(rename_all = "camelCase")]
pub async fn get_codex_oauth_models(
    account_id: Option<String>,
    state: State<'_, CodexOAuthState>,
) -> Result<Vec<FetchedModel>, String> {
    let manager = &state.0;
    let resolved = match account_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(id) => Some(id.to_string()),
        None => manager.default_account_id().await,
    };
    let Some(id) = resolved else {
        return Err("No ChatGPT account available".to_string());
    };

    let token = manager
        .get_valid_token_for_account(&id)
        .await
        .map_err(|e| format!("Codex OAuth token unavailable: {e}"))?;
    let chatgpt_account_id = manager
        .chatgpt_account_id_for_account(&id)
        .await
        .map_err(|e| e.to_string())?;

    crate::services::codex_oauth_models::fetch_models_with_token(&token, &chatgpt_account_id).await
}

//! Deep link import functionality for MultiClaude
//!
//! This module implements the ccswitch:// protocol for importing configurations
//! via deep links. Supports importing:
//! - Provider configurations (Claude/Codex/Gemini)
//! - MCP server configurations
//! - Prompts
//! - Skills
//!

mod codex_link;
mod grok_link;
mod icon_fetch;
mod mcp;
mod parser;
mod prompt;
mod provider;
mod skill;
mod utils;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

// Re-export public API
pub use icon_fetch::fetch_deeplink_icon;
pub use mcp::import_mcp_from_deeplink;
pub use parser::parse_deeplink_url;
pub use prompt::import_prompt_from_deeplink;
pub use provider::{import_provider_from_deeplink, parse_and_merge_config};
pub use skill::import_skill_from_deeplink;

/// Deep links waiting for the frontend to handle (parse result or parse error)
///
/// Links often arrive before the frontend has registered its listener: cold start, or a window
/// rebuilt in lightweight mode. An event is gone once emitted, so store it here first and then
/// send the `deeplink-pending` notification; the frontend calls `peek_pending_deeplink` to read it
/// both on mount and on receiving the notification, and clears it by `id` with
/// `ack_pending_deeplink` only after it has actually been displayed.
///
/// Reading does not clear: the frontend may be interrupted after reading and before displaying
/// (language correction at startup rebuilds effects, or the window is destroyed), and clearing on
/// read would lose the link. When notifications for the same link arrive several times, the
/// frontend deduplicates by `id` and shows the dialog only once.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PendingDeepLink {
    Import { request: Box<DeepLinkImportRequest> },
    Error { url: String, error: String },
}

/// A pending deep link with a number, used for clear confirmation and frontend deduplication
#[derive(Debug, Clone, Serialize)]
pub struct PendingDeepLinkEntry {
    pub id: u64,
    pub link: PendingDeepLink,
}

static PENDING_DEEPLINK: Mutex<Option<PendingDeepLinkEntry>> = Mutex::new(None);
static NEXT_PENDING_ID: AtomicU64 = AtomicU64::new(1);

fn pending_slot() -> std::sync::MutexGuard<'static, Option<PendingDeepLinkEntry>> {
    PENDING_DEEPLINK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Store one pending deep link, overwriting an old one that has not been handled yet (only the
/// latest is kept)
pub fn set_pending_deeplink(link: PendingDeepLink) {
    let id = NEXT_PENDING_ID.fetch_add(1, Ordering::Relaxed);
    *pending_slot() = Some(PendingDeepLinkEntry { id, link });
}

/// Read the pending deep link without clearing it
pub fn peek_pending_deeplink() -> Option<PendingDeepLinkEntry> {
    pending_slot().clone()
}

/// Clear after the frontend confirms it has displayed it; do nothing if the number does not match
/// (a new link arrived in the meantime)
pub fn ack_pending_deeplink(id: u64) {
    let mut slot = pending_slot();
    if slot.as_ref().is_some_and(|entry| entry.id == id) {
        *slot = None;
    }
}

/// Deep link import request model
///
/// Represents a parsed ccswitch:// URL ready for processing.
/// This struct contains all possible fields for all resource types.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeepLinkImportRequest {
    /// Protocol version (e.g., "v1")
    pub version: String,
    /// Resource type to import: "provider" | "prompt" | "mcp" | "skill"
    pub resource: String,

    // ============ Common fields ============
    /// Target application (claude/codex/gemini) - for provider, prompt, skill
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Resource name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether it takes effect immediately after import: switch to the provider (switch-mode
    /// apps), write it into the config file (additive apps), or enable the prompt.
    /// The confirmation dialog has a corresponding toggle; the value in the link is only the
    /// toggle's initial value, and import follows the toggle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    // ============ Provider-specific fields ============
    /// Provider homepage URL
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// API endpoint/base URL (supports comma-separated multiple URLs)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// API key
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Optional built-in provider icon name; anything else is dropped by the parser
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Download address of the provider icon (https). When the confirmation dialog opens,
    /// `fetch_deeplink_icon` downloads it, and the frontend re-encodes it and puts it into `icon`;
    /// the import itself never downloads it, and if the download fails the built-in icon in `icon`
    /// or the initial letter is used
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    /// Optional model name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional notes/description
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional Haiku model (Claude only, v3.7.1+)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub haiku_model: Option<String>,
    /// Optional Sonnet model (Claude only, v3.7.1+)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sonnet_model: Option<String>,
    /// Optional Opus model (Claude only, v3.7.1+)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opus_model: Option<String>,
    /// The provider's API format: `anthropic` | `openai_chat` | `openai_responses` |
    /// `gemini_native`, translated per app into its own field (see `provider::ApiFormat`). When
    /// not specified, each app's default format is used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_format: Option<String>,

    // ============ Prompt-specific fields ============
    /// Base64 encoded Markdown content
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Prompt description
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    // ============ MCP-specific fields ============
    /// Target applications for MCP (comma-separated: "claude,codex,gemini")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apps: Option<String>,

    // ============ Skill-specific fields ============
    /// GitHub repository (format: "owner/name")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Skill directory name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,

    // ============ Config file fields (v3.8+) ============
    /// Base64 encoded config content
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    /// Config format (json/toml)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_format: Option<String>,
    /// Remote config URL
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_url: Option<String>,

    // ============ Usage script fields (v3.9+) ============
    /// Whether to enable usage query. When omitted, defaults to enabled if the link
    /// carries a usage script, disabled otherwise; `usageEnabled=false` opts out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_enabled: Option<bool>,
    /// Base64 encoded usage query script code
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_script: Option<String>,
    /// Usage query API key (if different from provider API key)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_api_key: Option<String>,
    /// Usage query base URL (if different from provider endpoint)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_base_url: Option<String>,
    /// Usage query access token (for NewAPI template)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_access_token: Option<String>,
    /// Usage query user ID (for NewAPI template)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_user_id: Option<String>,
    /// Auto query interval in minutes (0 to disable)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_auto_interval: Option<u64>,
}

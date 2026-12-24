//! Definition of the key fields (the "floor") and provider exclusive fields.
//!
//! Key fields answer four questions: where requests are sent, what authenticates them, which model
//! name, and which protocol. They belong entirely to the provider: on switching they are all
//! cleared and then the target provider's values are written; all other keys belong to the user
//! and the client, and MultiClaude neither writes nor deletes them.
//!
//! Prefix matching is used only where "the whole prefix belongs to connection and authentication"
//! (`ANTHROPIC_*`, `AWS_*`, Gemini's `GOOGLE_*`). A missed key is kept as a user key, so the
//! failure direction is safe.
//!
//! Provider exclusive fields are compatibility switches and window values for the upstream: they
//! are written on switching in, and on switching away only those brought in by the previous
//! provider whose values were not changed are deleted. They are not key fields, because users may
//! also set them globally.

/// Protocol selectors of Claude Code.
///
/// `CLAUDE_CODE_USE_` cannot be matched by prefix: the same prefix also contains feature switches
/// unrelated to providers, such as `USE_POWERSHELL_TOOL`, `USE_NATIVE_FILE_SEARCH`,
/// `USE_COWORK_PLUGINS` and `USE_CCR_V2` (verified in Claude Code 2.1.282). Any
/// `CLAUDE_CODE_USE_*` appearing in presets must be listed here.
pub const CLAUDE_PROTOCOL_SELECTORS: &[&str] = &[
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_GATEWAY",
    "CLAUDE_CODE_USE_MANTLE",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
];

/// Prefixes in `env` where the whole prefix belongs to connection and authentication:
/// `ANTHROPIC_*` is addresses, credentials, per-tier model names and custom headers; `AWS_*` is
/// Bedrock region and credentials; `VERTEX_REGION_*` is Vertex per-model regions.
pub const CLAUDE_FLOOR_ENV_PREFIXES: &[&str] = &["ANTHROPIC_", "AWS_", "VERTEX_REGION_"];

/// Key fields in `env` listed by name (other than the protocol selectors).
pub const CLAUDE_FLOOR_ENV_KEYS: &[&str] = &[
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL_FORCE",
    "CLOUD_ML_REGION",
    // Vertex credentials path.
    "GOOGLE_APPLICATION_CREDENTIALS",
    // Long-lived token of subscription accounts and its companion keys.
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
    "CLAUDE_CODE_OAUTH_SCOPES",
    // Goes with the top-level apiKeyHelper.
    "CLAUDE_CODE_API_KEY_HELPER_TTL_MS",
];

/// Whether this key in `env` of Claude Code `settings.json` is a key field.
///
/// The frontend preset scan (`tests/config/claudeKeyFields.json`) is a mirror of this, and the
/// test below ensures the two stay consistent.
pub fn claude_floor_env(key: &str) -> bool {
    CLAUDE_FLOOR_ENV_PREFIXES
        .iter()
        .any(|prefix| key.starts_with(prefix))
        || CLAUDE_PROTOCOL_SELECTORS.contains(&key)
        || CLAUDE_FLOOR_ENV_KEYS.contains(&key)
        || (key.starts_with("CLAUDE_CODE_SKIP_") && key.ends_with("_AUTH"))
}

/// Top-level key fields of Claude Code `settings.json`.
pub const CLAUDE_FLOOR_TOP: &[&str] = &[
    "apiKeyHelper",
    "apiBaseUrl",
    "primaryModel",
    "smallFastModel",
    // The real key that old Bedrock API Key presets wrote at the top level.
    "apiKey",
    // The choice saved by `/model`, which belongs to the provider that was active at the time.
    "model",
    // Fallback model chain; model ID → provider-specific ID (such as a Bedrock ARN).
    "fallbackModel",
    "modelOverrides",
    // Rows of the `/model` picker: in aggregation mode they are the Stack models listed by
    // MultiClaude, otherwise they are not kept.
    "modelPicker",
    // advisor is only available on the Anthropic API.
    "advisorModel",
    // Bedrock / Vertex credential commands.
    "awsAuthRefresh",
    "awsCredentialExport",
    "gcpAuthRefresh",
];

pub fn claude_floor_top(key: &str) -> bool {
    CLAUDE_FLOOR_TOP.contains(&key)
}

/// Claude Code's provider exclusive fields (in `env`).
pub const CLAUDE_EXCLUSIVE_ENV: &[&str] = &[
    // AtlasCloud, Soshow and others do not accept experimental beta headers.
    "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
    // DeepSeek and others validate tool schemas strictly; with the Artifact tool every request
    // returns 400.
    "CLAUDE_CODE_DISABLE_ARTIFACT",
    // Off by default for third-party addresses; can be enabled only when the upstream forwards
    // tool_reference blocks.
    "ENABLE_TOOL_SEARCH",
    // Compatibility options that the official docs state are for proxies, gateways and third
    // parties.
    "CLAUDE_CODE_DISABLE_THINKING",
    "DISABLE_INTERLEAVED_THINKING",
    "CLAUDE_CODE_ALWAYS_ENABLE_EFFORT",
    "CLAUDE_CODE_EXTRA_BODY",
    "CLAUDE_CODE_ENABLE_FINE_GRAINED_TOOL_STREAMING",
    // The server-side classifier of auto mode is only supported by the official endpoint; gateway
    // setups must set it to 0, otherwise sessions get stuck on a blocking prompt (a compatibility
    // option in the official docs for proxies and gateways).
    "CLAUDE_CODE_AUTO_MODE_SERVER",
    // Window related: the value is determined by the upstream model's window.
    "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
    "CLAUDE_CODE_DISABLE_1M_CONTEXT",
    "CLAUDE_CODE_DISABLE_UNKNOWN_MODEL_WINDOW_ENFORCEMENT",
    // Fetch the model list from ANTHROPIC_BASE_URL: gateways (including Stack models in proxy
    // mode) need it, and users may also set it globally themselves.
    "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY",
];

pub fn claude_exclusive_env(key: &str) -> bool {
    CLAUDE_EXCLUSIVE_ENV.contains(&key)
}

/// Top-level key fields of Codex `config.toml`. In addition there is the whole
/// `[model_providers.custom]` table.
pub const CODEX_FLOOR_TOP: &[&str] = &[
    // Route selection: `openai_base_url` diverts the built-in openai route to another address.
    "model_provider",
    "openai_base_url",
    "model",
    "review_model",
    "model_reasoning_effort",
    "plan_mode_reasoning_effort",
    "disable_response_storage",
    "model_catalog_json",
    // The fallback style writes the key at the top level.
    "experimental_bearer_token",
    // Old form: without model_provider it lands at the top level.
    "base_url",
    "wire_api",
];

/// Model names nested in the user's own tables: only these keys are cleared, the other keys in the
/// tables are left alone.
pub const CODEX_FLOOR_NESTED: &[&[&str]] = &[
    &["agents", "default_subagent_model"],
    &["agents", "default_subagent_reasoning_effort"],
    &["memories", "extract_model"],
    &["memories", "consolidation_model"],
];

/// The provider table MultiClaude writes into Codex live.
pub const CODEX_PROVIDER_TABLE: &[&str] = &["model_providers", "custom"];

/// Codex's provider exclusive fields (top level).
///
/// The value of `web_search` does not come from the row text but is determined per provider by
/// `codex_native_gateway_rejects_web_search` (`"disabled"` when needed). The others would bypass
/// the model catalog generated by MultiClaude and override the capabilities set per model.
pub const CODEX_EXCLUSIVE_TOP: &[&str] = &[
    "web_search",
    "model_context_window",
    "model_auto_compact_token_limit",
    "model_supports_reasoning_summaries",
    "model_verbosity",
];

/// Whether this key in Gemini CLI's `.env` is a key field.
///
/// The whole `GOOGLE_*` prefix is connection and authentication (true of everything Gemini CLI
/// 0.61.0 reads). `GEMINI_*` cannot be matched by prefix: the same prefix includes settings
/// unrelated to providers, such as `GEMINI_CLI_HOME`, `GEMINI_SANDBOX`, `GEMINI_SYSTEM_MD` and
/// telemetry switches.
pub fn gemini_floor_env(key: &str) -> bool {
    key.starts_with("GOOGLE_")
        || matches!(
            key,
            "GEMINI_API_KEY"
                | "GEMINI_MODEL"
                // Whether the key goes in the x-goog-api-key header or Authorization: Bearer.
                | "GEMINI_API_KEY_AUTH_MECHANISM"
                | "GEMINI_CLI_CUSTOM_HEADERS"
                | "GEMINI_DEFAULT_AUTH_TYPE"
                | "GEMINI_CLI_USE_COMPUTE_ADC"
                // Service address used by Google login.
                | "CODE_ASSIST_ENDPOINT"
                | "CODE_ASSIST_API_VERSION"
        )
}

/// Key fields in Gemini CLI `settings.json`: only these two keys are cleared, by key path.
pub const GEMINI_FLOOR_SETTINGS: &[&[&str]] =
    &[&["security", "auth", "selectedType"], &["model", "name"]];

/// Key fields in Claude Desktop's `configLibrary/<id>.json`.
pub const DESKTOP_PROFILE_FLOOR: &[&str] = &[
    "inferenceProvider",
    "inferenceGatewayBaseUrl",
    "inferenceGatewayApiKey",
    "inferenceGatewayAuthScheme",
    "inferenceModels",
];

pub fn desktop_profile_floor(key: &str) -> bool {
    DESKTOP_PROFILE_FLOOR.contains(&key)
}

/// Policy keys in the Claude Desktop profile: written when missing, left alone when present, so
/// users can tighten the outbound allowlist themselves or enable the deployment mode picker.
pub const DESKTOP_PROFILE_SEED: &[&str] =
    &["disableDeploymentModeChooser", "coworkEgressAllowedHosts"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_floor_covers_connection_keys() {
        for key in [
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            "ANTHROPIC_CUSTOM_HEADERS",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_SKIP_BEDROCK_AUTH",
            "AWS_REGION",
            "AWS_BEARER_TOKEN_BEDROCK",
            "VERTEX_REGION_CLAUDE_4_5_SONNET",
            "CLOUD_ML_REGION",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_SUBAGENT_MODEL",
        ] {
            assert!(claude_floor_env(key), "{key} should be a key field");
        }
        for key in ["apiKeyHelper", "apiKey", "model", "modelOverrides"] {
            assert!(claude_floor_top(key), "{key} should be a key field");
        }
    }

    #[test]
    fn claude_floor_leaves_feature_switches_alone() {
        for key in [
            "CLAUDE_CODE_USE_POWERSHELL_TOOL",
            "CLAUDE_CODE_USE_NATIVE_FILE_SEARCH",
            "CLAUDE_CODE_USE_COWORK_PLUGINS",
            "CLAUDE_CODE_USE_CCR_V2",
            "CLAUDE_CODE_SKIP_PROMPT_HISTORY",
            "API_TIMEOUT_MS",
            "DISABLE_TELEMETRY",
            // Exclusive fields are not key fields.
            "CLAUDE_CODE_DISABLE_ARTIFACT",
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
        ] {
            assert!(!claude_floor_env(key), "{key} must stay a user key");
        }
        for key in [
            "hooks",
            "enabledPlugins",
            "permissions",
            "statusLine",
            "env",
        ] {
            assert!(!claude_floor_top(key), "{key} must stay a user key");
        }
    }

    #[test]
    fn exclusive_fields_never_overlap_key_fields() {
        for key in CLAUDE_EXCLUSIVE_ENV {
            assert!(!claude_floor_env(key), "{key} is listed twice");
        }
        for key in CODEX_EXCLUSIVE_TOP {
            assert!(!CODEX_FLOOR_TOP.contains(key), "{key} is listed twice");
        }
    }

    #[test]
    fn gemini_floor_keeps_cli_settings() {
        for key in [
            "GOOGLE_API_KEY",
            "GOOGLE_GEMINI_BASE_URL",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_CLOUD_PROJECT",
            "GEMINI_API_KEY",
            "GEMINI_MODEL",
            "GEMINI_CLI_CUSTOM_HEADERS",
        ] {
            assert!(gemini_floor_env(key), "{key} should be a key field");
        }
        for key in [
            "GEMINI_SANDBOX",
            "GEMINI_CLI_HOME",
            "GEMINI_SYSTEM_MD",
            "DEBUG",
        ] {
            assert!(!gemini_floor_env(key), "{key} must stay a user key");
        }
    }

    /// The mirror used by the frontend preset scan must match the definitions here character for
    /// character.
    #[test]
    fn frontend_mirror_matches_the_claude_definitions() {
        let mirror: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/config/claudeKeyFields.json"))
                .expect("mirror is valid JSON");
        let list = |key: &str| -> Vec<String> {
            mirror[key]
                .as_array()
                .unwrap_or_else(|| panic!("{key} is an array"))
                .iter()
                .map(|value| value.as_str().expect("string").to_string())
                .collect()
        };
        let owned =
            |items: &[&str]| -> Vec<String> { items.iter().map(|item| item.to_string()).collect() };
        assert_eq!(list("envPrefixes"), owned(CLAUDE_FLOOR_ENV_PREFIXES));
        assert_eq!(list("envKeys"), owned(CLAUDE_FLOOR_ENV_KEYS));
        assert_eq!(list("protocolSelectors"), owned(CLAUDE_PROTOCOL_SELECTORS));
        assert_eq!(list("top"), owned(CLAUDE_FLOOR_TOP));
        assert_eq!(list("exclusiveEnv"), owned(CLAUDE_EXCLUSIVE_ENV));
        assert_eq!(
            mirror["envSkipAuth"],
            serde_json::json!({ "prefix": "CLAUDE_CODE_SKIP_", "suffix": "_AUTH" })
        );
    }
}

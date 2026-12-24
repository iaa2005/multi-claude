use serde::{Deserialize, Serialize};

/// Proxy server configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    /// Listen address
    pub listen_address: String,
    /// Listen port
    pub listen_port: u16,
    /// Maximum retry count
    pub max_retries: u8,
    /// Request timeout (seconds) - deprecated, kept for compatibility
    pub request_timeout: u64,
    /// Whether logging is enabled
    pub enable_logging: bool,
    /// Whether the Live configuration is currently taken over
    #[serde(default)]
    pub live_takeover_active: bool,
    /// Streaming first-token timeout (seconds) - maximum time to wait for the first data chunk,
    /// range 1-120 seconds, default 60 seconds
    #[serde(default = "default_streaming_first_byte_timeout")]
    pub streaming_first_byte_timeout: u64,
    /// Streaming idle timeout (seconds) - maximum interval between two data chunks, range 60-600
    /// seconds, 0 disables (prevents getting stuck midway)
    #[serde(default = "default_streaming_idle_timeout")]
    pub streaming_idle_timeout: u64,
    /// Non-streaming total timeout (seconds) - total timeout of non-streaming requests, range
    /// 60-1200 seconds, default 600 seconds (10 minutes)
    #[serde(default = "default_non_streaming_timeout")]
    pub non_streaming_timeout: u64,
}

fn default_streaming_first_byte_timeout() -> u64 {
    60
}

fn default_streaming_idle_timeout() -> u64 {
    120
}

fn default_non_streaming_timeout() -> u64 {
    600
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            listen_address: "127.0.0.1".to_string(),
            listen_port: 15721, // Use a less commonly occupied high port
            max_retries: 3,
            request_timeout: 600,
            enable_logging: true,
            live_takeover_active: false,
            streaming_first_byte_timeout: 60,
            streaming_idle_timeout: 120,
            non_streaming_timeout: 600,
        }
    }
}

/// Proxy server status
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProxyStatus {
    /// Whether it is running
    pub running: bool,
    /// Listen address
    pub address: String,
    /// Listen port
    pub port: u16,
    /// Number of active connections
    pub active_connections: usize,
    /// Total request count
    pub total_requests: u64,
    /// Successful request count
    pub success_requests: u64,
    /// Failed request count
    pub failed_requests: u64,
    /// Success rate (0-100)
    pub success_rate: f32,
    /// Uptime (seconds)
    pub uptime_seconds: u64,
    /// Name of the Provider currently in use
    pub current_provider: Option<String>,
    /// ID of the current Provider
    pub current_provider_id: Option<String>,
    /// Time of the last request
    pub last_request_at: Option<String>,
    /// Last error message
    pub last_error: Option<String>,
    /// Provider failover count
    pub failover_count: u64,
    /// List of currently active proxy targets
    #[serde(default)]
    pub active_targets: Vec<ActiveTarget>,
}

/// Active proxy target info
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveTarget {
    pub app_type: String, // "Claude" | "Codex" | "Gemini"
    pub provider_name: String,
    pub provider_id: String,
}

/// Proxy server info
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyServerInfo {
    pub address: String,
    pub port: u16,
    pub started_at: String,
}

/// Takeover status of each app (whether the app's Live configuration has been rewritten to point
/// to the local proxy)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProxyTakeoverStatus {
    pub claude: bool,
    pub codex: bool,
    pub gemini: bool,
    pub grokbuild: bool,
    pub opencode: bool,
    pub openclaw: bool,
}

/// Provider health status
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderHealth {
    pub provider_id: String,
    pub app_type: String,
    pub is_healthy: bool,
    pub consecutive_failures: u32,
    pub last_success_at: Option<String>,
    pub last_failure_at: Option<String>,
    pub last_error: Option<String>,
    pub updated_at: String,
}

/// Live configuration backup record
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveBackup {
    /// App type (claude/codex/gemini)
    pub app_type: String,
    /// Original configuration JSON
    pub original_config: String,
    /// Backup time
    pub backed_up_at: String,
}

/// Global proxy configuration (unified fields, mirrored in three rows)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalProxyConfig {
    /// Proxy master switch
    pub proxy_enabled: bool,
    /// Listen address
    pub listen_address: String,
    /// Listen port
    pub listen_port: u16,
    /// Whether logging is enabled
    pub enable_logging: bool,
}

/// App-level proxy configuration (independent per app)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppProxyConfig {
    /// App type (claude/codex/gemini)
    pub app_type: String,
    /// Proxy enable switch of this app
    pub enabled: bool,
    /// Automatic failover switch of this app
    pub auto_failover_enabled: bool,
    /// Maximum retry count
    pub max_retries: u32,
    /// Streaming first-token timeout (seconds)
    pub streaming_first_byte_timeout: u32,
    /// Streaming idle timeout (seconds)
    pub streaming_idle_timeout: u32,
    /// Non-streaming total timeout (seconds)
    pub non_streaming_timeout: u32,
    /// Circuit breaker failure threshold
    pub circuit_failure_threshold: u32,
    /// Circuit breaker recovery threshold
    pub circuit_success_threshold: u32,
    /// Circuit breaker recovery wait time (seconds)
    pub circuit_timeout_seconds: u32,
    /// Error rate threshold
    pub circuit_error_rate_threshold: f64,
    /// Minimum number of requests for computing the error rate
    pub circuit_min_requests: u32,
}

/// Rectifier configuration
///
/// Stored in the settings table
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RectifierConfig {
    /// Master switch: whether rectifiers are enabled (on by default)
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Request rectification: enable the thinking signature rectifier (on by default)
    ///
    /// Handles the error: Invalid 'signature' in 'thinking' block
    #[serde(default = "default_true")]
    pub request_thinking_signature: bool,
    /// Request rectification: enable the thinking budget rectifier (on by default)
    ///
    /// Handles the error: budget_tokens + thinking related constraints
    #[serde(default = "default_true")]
    pub request_thinking_budget: bool,
    /// Request rectification: downgrade unsupported images (on by default)
    ///
    /// When the upstream rejects image input, replace the image block with the [Unsupported Image]
    /// marker so the conversation is not interrupted. Master switch governing the two fact-driven
    /// paths: "explicitly declared text-only" and "fallback after the upstream errors".
    #[serde(default = "default_true")]
    pub request_media_fallback: bool,
    /// Request rectification: pre-send downgrade based on the confirmed text-only registry (on by
    /// default)
    ///
    /// When a model's capabilities are not declared, strip images in advance according to the
    /// built-in registry of confirmed text-only models. Governed by request_media_fallback;
    /// turning it off alone only disables the proxy's registry pre-judgment, still keeps "explicit
    /// declaration" and "upstream fallback", and does not change the Codex model catalog
    /// declarations.
    #[serde(default = "default_true")]
    pub request_media_heuristic: bool,
}

fn default_true() -> bool {
    true
}

fn default_log_level() -> String {
    "info".to_string()
}

impl Default for RectifierConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            request_thinking_signature: true,
            request_thinking_budget: true,
            request_media_fallback: true,
            request_media_heuristic: true,
        }
    }
}

/// Request optimizer configuration
///
/// Stored in the settings table, key = "optimizer_config"
/// Only takes effect for Bedrock providers (CLAUDE_CODE_USE_BEDROCK = "1")
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizerConfig {
    /// Master switch (off by default; the user has to enable it manually)
    #[serde(default)]
    pub enabled: bool,
    /// Thinking optimization sub-switch (in effect by default once the master switch is on)
    #[serde(default = "default_true")]
    pub thinking_optimizer: bool,
    /// Cache injection sub-switch (in effect by default once the master switch is on)
    #[serde(default = "default_true")]
    pub cache_injection: bool,
}

impl Default for OptimizerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            thinking_optimizer: true,
            cache_injection: true,
        }
    }
}

/// Copilot optimizer configuration
///
/// Stored in the settings table, key = "copilot_optimizer_config"
/// Solves abnormal consumption through the Copilot proxy (Issue #1813)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopilotOptimizerConfig {
    /// Master switch (on by default: crucial for Copilot users)
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// x-initiator request classification (on by default, priority P0)
    #[serde(default = "default_true")]
    pub request_classification: bool,
    /// Tool result message merging (on by default, priority P1)
    #[serde(default = "default_true")]
    pub tool_result_merging: bool,
    /// Compact request detection (on by default, priority P2)
    #[serde(default = "default_true")]
    pub compact_detection: bool,
    /// Deterministic Request ID (on by default, priority P3)
    #[serde(default = "default_true")]
    pub deterministic_request_id: bool,
    /// Subagent detection (on by default): identifies Claude Code subagent requests and sets
    /// x-initiator=agent + x-interaction-type=conversation-subagent, so subagents are not billed
    #[serde(default = "default_true")]
    pub subagent_detection: bool,
    /// Warmup downgrade to a small model (on by default: matches the reference implementation, so
    /// probe requests do not consume premium quota)
    #[serde(default = "default_true")]
    pub warmup_downgrade: bool,
    /// Model used for the warmup downgrade (default "gpt-5-mini")
    #[serde(default = "default_warmup_model")]
    pub warmup_model: String,
    /// Proactively strip thinking / redacted_thinking blocks from assistant messages before the
    /// request
    ///
    /// Copilot uses an OpenAI-compatible endpoint, where the upstream rejects thinking blocks and
    /// triggers a reactive rectifier retry, by which time the first request has already consumed
    /// one premium quota. Proactive stripping avoids that waste.
    #[serde(default = "default_true")]
    pub strip_thinking: bool,
}

fn default_warmup_model() -> String {
    "gpt-5-mini".to_string()
}

impl Default for CopilotOptimizerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            request_classification: true,
            tool_result_merging: true,
            compact_detection: true,
            deterministic_request_id: true,
            subagent_detection: true,
            warmup_downgrade: true,
            warmup_model: "gpt-5-mini".to_string(),
            strip_thinking: true,
        }
    }
}

/// Log configuration
///
/// Stored in the log_config field of the settings table (JSON format)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogConfig {
    /// Master switch: whether logging is enabled
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Log level: error, warn, info, debug, trace
    #[serde(default = "default_log_level")]
    pub level: String,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            level: "info".to_string(),
        }
    }
}

impl LogConfig {
    /// Convert the configuration to log::LevelFilter
    pub fn to_level_filter(&self) -> log::LevelFilter {
        if !self.enabled {
            return log::LevelFilter::Off;
        }
        match self.level.to_lowercase().as_str() {
            "error" => log::LevelFilter::Error,
            "warn" => log::LevelFilter::Warn,
            "info" => log::LevelFilter::Info,
            "debug" => log::LevelFilter::Debug,
            "trace" => log::LevelFilter::Trace,
            _ => log::LevelFilter::Info,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rectifier_config_default_enabled() {
        // Verify that RectifierConfig::default() returns everything enabled
        let config = RectifierConfig::default();
        assert!(config.enabled, "整流器总开关默认应为 true");
        assert!(
            config.request_thinking_signature,
            "thinking 签名整流器默认应为 true"
        );
        assert!(
            config.request_thinking_budget,
            "thinking budget 整流器默认应为 true"
        );
        assert!(
            config.request_media_fallback,
            "media 降级总开关默认应为 true"
        );
        assert!(
            config.request_media_heuristic,
            "启发式 text-only 模型识别默认应为 true"
        );
    }

    #[test]
    fn test_rectifier_config_serde_default() {
        // Verify that missing fields default to true on deserialization
        let json = "{}";
        let config: RectifierConfig = serde_json::from_str(json).unwrap();
        assert!(config.enabled);
        assert!(config.request_thinking_signature);
        assert!(config.request_thinking_budget);
        assert!(
            config.request_media_fallback,
            "缺 requestMediaFallback 时应回退默认值 true"
        );
        assert!(
            config.request_media_heuristic,
            "缺 requestMediaHeuristic 时应回退默认值 true"
        );
    }

    #[test]
    fn test_rectifier_config_serde_explicit_true() {
        // Verify correct deserialization when explicitly set to true
        let json =
            r#"{"enabled": true, "requestThinkingSignature": true, "requestThinkingBudget": true}"#;
        let config: RectifierConfig = serde_json::from_str(json).unwrap();
        assert!(config.enabled);
        assert!(config.request_thinking_signature);
        assert!(config.request_thinking_budget);
    }

    #[test]
    fn test_rectifier_config_serde_partial_fields() {
        // Verify that when only some fields are set, missing fields use the default true
        let json = r#"{"enabled": true, "requestThinkingSignature": false}"#;
        let config: RectifierConfig = serde_json::from_str(json).unwrap();
        assert!(config.enabled);
        assert!(!config.request_thinking_signature);
        assert!(config.request_thinking_budget);
    }

    #[test]
    fn test_rectifier_config_serde_media_explicit_false() {
        // Verify that the two media fields are deserialized faithfully when explicitly false (a
        // user turning them off must take effect and must not be overridden by the default)
        let json = r#"{"requestMediaFallback": false, "requestMediaHeuristic": false}"#;
        let config: RectifierConfig = serde_json::from_str(json).unwrap();
        assert!(!config.request_media_fallback);
        assert!(!config.request_media_heuristic);
        // The other fields still default to true
        assert!(config.enabled);
        assert!(config.request_thinking_signature);
        assert!(config.request_thinking_budget);
    }

    #[test]
    fn test_log_config_default() {
        let config = LogConfig::default();
        assert!(config.enabled);
        assert_eq!(config.level, "info");
    }

    #[test]
    fn test_log_config_serde_default() {
        let json = "{}";
        let config: LogConfig = serde_json::from_str(json).unwrap();
        assert!(config.enabled);
        assert_eq!(config.level, "info");
    }

    #[test]
    fn test_log_config_to_level_filter() {
        let config = LogConfig {
            level: "error".to_string(),
            ..Default::default()
        };
        assert_eq!(config.to_level_filter(), log::LevelFilter::Error);

        let config = LogConfig {
            level: "warn".to_string(),
            ..Default::default()
        };
        assert_eq!(config.to_level_filter(), log::LevelFilter::Warn);

        let config = LogConfig {
            level: "info".to_string(),
            ..Default::default()
        };
        assert_eq!(config.to_level_filter(), log::LevelFilter::Info);

        let config = LogConfig {
            level: "debug".to_string(),
            ..Default::default()
        };
        assert_eq!(config.to_level_filter(), log::LevelFilter::Debug);

        let config = LogConfig {
            level: "trace".to_string(),
            ..Default::default()
        };
        assert_eq!(config.to_level_filter(), log::LevelFilter::Trace);

        // Invalid levels fall back to info
        let config = LogConfig {
            level: "invalid".to_string(),
            ..Default::default()
        };
        assert_eq!(config.to_level_filter(), log::LevelFilter::Info);

        // Returns Off when disabled
        let config = LogConfig {
            enabled: false,
            level: "debug".to_string(),
        };
        assert_eq!(config.to_level_filter(), log::LevelFilter::Off);
    }

    #[test]
    fn test_log_config_serde_roundtrip() {
        let config = LogConfig {
            enabled: true,
            level: "debug".to_string(),
        };
        let json = serde_json::to_string(&config).unwrap();
        let parsed: LogConfig = serde_json::from_str(&json).unwrap();
        assert!(parsed.enabled);
        assert_eq!(parsed.level, "debug");
    }
}

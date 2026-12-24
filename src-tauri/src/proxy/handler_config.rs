//! Handler config module
//!
//! Defines the config structures and usage parsers of the API handlers

use crate::app_config::AppType;
use crate::proxy::usage::parser::TokenUsage;
use serde_json::Value;

/// Type alias for usage parsers
pub type StreamUsageParser = fn(&[Value]) -> Option<TokenUsage>;
pub type ResponseUsageParser = fn(&Value) -> Option<TokenUsage>;

/// Type alias for model extractors
/// Arguments: (list of streaming events, model name in the request) -> model name finally used
pub type StreamModelExtractor = fn(&[Value], &str) -> String;

/// Type alias for the streaming usage event pre-filter.
///
/// The argument is the raw SSE `data:` string. Returning false skips JSON parse, avoiding parsing
/// events unrelated to usage on the high-frequency token/chunk path.
pub type StreamUsageEventFilter = fn(&str) -> bool;

/// Usage parsing config for each API
#[derive(Clone, Copy)]
pub struct UsageParserConfig {
    /// Streaming response parser
    pub stream_parser: StreamUsageParser,
    /// Non-streaming response parser
    pub response_parser: ResponseUsageParser,
    /// Model extractor for streaming responses
    pub model_extractor: StreamModelExtractor,
    /// Streaming usage event pre-filter
    pub stream_event_filter: Option<StreamUsageEventFilter>,
    /// App type string (used for logging)
    pub app_type_str: &'static str,
}

// ============================================================================
// Streaming usage event pre-filtering
// ============================================================================

pub fn claude_stream_usage_event_filter(data: &str) -> bool {
    data.contains("\"message_start\"") || data.contains("\"message_delta\"")
}

fn openai_stream_usage_event_filter(data: &str) -> bool {
    data.contains("\"usage\"")
}

pub fn codex_stream_usage_event_filter(data: &str) -> bool {
    data.contains("\"response.completed\"") || data.contains("\"usage\"")
}

fn gemini_stream_usage_event_filter(data: &str) -> bool {
    data.contains("\"usageMetadata\"")
}

// ============================================================================
// Model extractor implementations
// ============================================================================

/// Claude streaming response model extraction (prefers usage.model)
///
/// An empty string model name counts as missing (the conversion layer synthesizes model:"" for
/// upstreams without an echo) and falls through to fallback_model (the mapped outbound model or
/// the client request model).
fn claude_model_extractor(events: &[Value], fallback_model: &str) -> String {
    // First try to get the model from the parsed usage
    if let Some(usage) = TokenUsage::from_claude_stream_events(events) {
        if let Some(model) = usage.model.filter(|m| !m.is_empty()) {
            return model;
        }
    }
    fallback_model.to_string()
}

/// OpenAI Chat Completions streaming response model extraction (prefers usage.model)
fn openai_model_extractor(events: &[Value], fallback_model: &str) -> String {
    // First try to get the model from the parsed usage
    if let Some(usage) = TokenUsage::from_openai_stream_events(events) {
        if let Some(model) = usage.model.filter(|m| !m.is_empty()) {
            return model;
        }
    }
    // Fall back: extract directly from the events
    events
        .iter()
        .find_map(|e| e.get("model")?.as_str().filter(|m| !m.is_empty()))
        .unwrap_or(fallback_model)
        .to_string()
}

/// Codex smart streaming response model extraction (auto-detects the format)
fn codex_auto_model_extractor(events: &[Value], fallback_model: &str) -> String {
    // First try to get the model from the parsed usage
    if let Some(usage) = TokenUsage::from_codex_stream_events_auto(events) {
        if let Some(model) = usage.model.filter(|m| !m.is_empty()) {
            return model;
        }
    }
    // Fall back: extract from the response.completed event
    events
        .iter()
        .find_map(|e| {
            if e.get("type")?.as_str()? == "response.completed" {
                e.get("response")?
                    .get("model")?
                    .as_str()
                    .filter(|m| !m.is_empty())
            } else {
                None
            }
        })
        .or_else(|| {
            // Fall back again: extract from OpenAI format events
            events
                .iter()
                .find_map(|e| e.get("model")?.as_str().filter(|m| !m.is_empty()))
        })
        .unwrap_or(fallback_model)
        .to_string()
}

/// Gemini streaming response model extraction (prefers usage.model)
fn gemini_model_extractor(events: &[Value], fallback_model: &str) -> String {
    // First try to get the model from the parsed usage
    if let Some(usage) = TokenUsage::from_gemini_stream_chunks(events) {
        if let Some(model) = usage.model.filter(|m| !m.is_empty()) {
            return model;
        }
    }
    fallback_model.to_string()
}

// ============================================================================
// Predefined configs
// ============================================================================

/// Claude API parsing config
pub const CLAUDE_PARSER_CONFIG: UsageParserConfig = UsageParserConfig {
    stream_parser: TokenUsage::from_claude_stream_events,
    response_parser: TokenUsage::from_claude_response,
    model_extractor: claude_model_extractor,
    stream_event_filter: Some(claude_stream_usage_event_filter),
    app_type_str: "claude",
};

/// OpenAI Chat Completions API parsing config (used for Codex /v1/chat/completions)
pub const OPENAI_PARSER_CONFIG: UsageParserConfig = UsageParserConfig {
    stream_parser: TokenUsage::from_openai_stream_events,
    response_parser: TokenUsage::from_openai_response,
    model_extractor: openai_model_extractor,
    stream_event_filter: Some(openai_stream_usage_event_filter),
    app_type_str: "codex",
};

/// Codex smart parsing config (auto-detects OpenAI or Codex format)
pub const CODEX_PARSER_CONFIG: UsageParserConfig = UsageParserConfig {
    stream_parser: TokenUsage::from_codex_stream_events_auto,
    response_parser: TokenUsage::from_codex_response_auto,
    model_extractor: codex_auto_model_extractor,
    stream_event_filter: Some(codex_stream_usage_event_filter),
    app_type_str: "codex",
};

/// Gemini API parsing config
pub const GEMINI_PARSER_CONFIG: UsageParserConfig = UsageParserConfig {
    stream_parser: TokenUsage::from_gemini_stream_chunks,
    response_parser: TokenUsage::from_gemini_response,
    model_extractor: gemini_model_extractor,
    stream_event_filter: Some(gemini_stream_usage_event_filter),
    app_type_str: "gemini",
};

// ============================================================================
// Handler config (reserved, for further simplification)
// ============================================================================

/// Handler base config
///
/// A reserved structure that could be used to further unify the handlers' configs
#[allow(dead_code)]
#[derive(Clone)]
pub struct HandlerConfig {
    /// App type
    pub app_type: AppType,
    /// Log tag
    pub tag: &'static str,
    /// App type string
    pub app_type_str: &'static str,
    /// Usage parsing config
    pub parser_config: &'static UsageParserConfig,
}

/// Claude handler config
#[allow(dead_code)]
pub const CLAUDE_HANDLER_CONFIG: HandlerConfig = HandlerConfig {
    app_type: AppType::Claude,
    tag: "Claude",
    app_type_str: "claude",
    parser_config: &CLAUDE_PARSER_CONFIG,
};

/// Codex Chat Completions handler config
#[allow(dead_code)]
pub const CODEX_CHAT_HANDLER_CONFIG: HandlerConfig = HandlerConfig {
    app_type: AppType::Codex,
    tag: "Codex",
    app_type_str: "codex",
    parser_config: &OPENAI_PARSER_CONFIG,
};

/// Codex Responses handler config
#[allow(dead_code)]
pub const CODEX_RESPONSES_HANDLER_CONFIG: HandlerConfig = HandlerConfig {
    app_type: AppType::Codex,
    tag: "Codex",
    app_type_str: "codex",
    parser_config: &CODEX_PARSER_CONFIG,
};

/// Gemini handler config
#[allow(dead_code)]
pub const GEMINI_HANDLER_CONFIG: HandlerConfig = HandlerConfig {
    app_type: AppType::Gemini,
    tag: "Gemini",
    app_type_str: "gemini",
    parser_config: &GEMINI_PARSER_CONFIG,
};

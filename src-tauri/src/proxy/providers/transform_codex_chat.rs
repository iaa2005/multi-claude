//! Codex Responses ↔ OpenAI Chat Completions conversion.
//!
//! This module is used when the Codex client talks to MultiClaude through the
//! Responses API, while the selected upstream provider only exposes an
//! OpenAI-compatible Chat Completions endpoint.

use super::codex_chat_common::{
    append_reasoning_content, extract_reasoning_field_text, extract_reasoning_summary_text,
    response_function_call_item, response_function_call_item_with_namespace,
};
use super::codex_compaction;
use super::inline_think::split_leading_think_block;
use crate::provider::CodexChatReasoningConfig;
use crate::proxy::{
    error::ProxyError,
    json_canonical::{
        canonical_json_string, canonicalize_json_string_if_parseable, canonicalize_tool_arguments,
        short_sha256_hex,
    },
    tool_media::{
        chat_file_from_input_file, flush_pending_chat_tool_media, plan_chat_tool_output_media,
        queue_chat_tool_output_media, strip_and_clamp_media_from_tool_value, ToolMediaScope,
        TOOL_RESULT_MEDIA_MOVED_MARKER,
    },
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const EXTRA_CHAT_PASSTHROUGH_FIELDS: &[&str] = &[
    "frequency_penalty",
    "logit_bias",
    "logprobs",
    "metadata",
    "n",
    "parallel_tool_calls",
    "presence_penalty",
    "response_format",
    "seed",
    "service_tier",
    "stop",
    "stream_options",
    "top_logprobs",
    "user",
];

const TOOL_SEARCH_PROXY_NAME: &str = "tool_search";
const CUSTOM_TOOL_INPUT_FIELD: &str = "input";
const ORPHAN_TOOL_OUTPUT_MARKER: &str = "[tool_result without a matching tool_call]";
const CHAT_TOOL_NAME_MAX_LEN: usize = 64;
const CUSTOM_TOOL_INPUT_DESCRIPTION: &str = "Raw string input for the original custom tool. Preserve formatting exactly and follow the original tool definition embedded in the description.";
const CUSTOM_TOOL_PRESERVED_METADATA_HEADING: &str = "Original tool definition:";
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CodexToolKind {
    Function,
    Namespace,
    Custom,
    ToolSearch,
}

#[derive(Debug, Clone)]
pub(crate) struct CodexToolSpec {
    pub(crate) kind: CodexToolKind,
    pub(crate) name: String,
    pub(crate) namespace: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CodexToolContext {
    chat_tools: Vec<Value>,
    seen_chat_names: HashSet<String>,
    chat_name_to_spec: HashMap<String, CodexToolSpec>,
    namespace_name_to_chat_name: HashMap<(String, String), String>,
    /// This request is Codex remote compaction (the input contains `compaction_trigger`), see
    /// `codex_compaction`.
    compaction_request: bool,
}

impl CodexToolContext {
    pub(crate) fn chat_tools(&self) -> &[Value] {
        &self.chat_tools
    }

    pub(crate) fn is_compaction_request(&self) -> bool {
        self.compaction_request
    }

    pub(crate) fn lookup_chat_name(&self, chat_name: &str) -> Option<&CodexToolSpec> {
        self.chat_name_to_spec.get(chat_name)
    }

    pub(crate) fn is_custom_tool_chat_name(&self, chat_name: &str) -> bool {
        self.lookup_chat_name(chat_name)
            .is_some_and(|spec| matches!(&spec.kind, CodexToolKind::Custom))
    }

    pub(crate) fn chat_name_for_response_function(
        &self,
        name: &str,
        namespace: Option<&str>,
    ) -> String {
        if let Some(namespace) = namespace.filter(|value| !value.is_empty()) {
            if let Some(chat_name) = self
                .namespace_name_to_chat_name
                .get(&(namespace.to_string(), name.to_string()))
            {
                return chat_name.clone();
            }
            return flatten_namespace_tool_name(namespace, name);
        }

        name.to_string()
    }

    fn add_chat_tool(&mut self, chat_name: String, spec: CodexToolSpec, chat_tool: Value) {
        if chat_name.trim().is_empty() || self.seen_chat_names.contains(&chat_name) {
            return;
        }
        self.seen_chat_names.insert(chat_name.clone());
        if let Some(namespace) = spec.namespace.as_ref() {
            self.namespace_name_to_chat_name
                .insert((namespace.clone(), spec.name.clone()), chat_name.clone());
        }
        self.chat_name_to_spec.insert(chat_name, spec);
        self.chat_tools.push(chat_tool);
    }

    fn add_function_tool(&mut self, tool: &Value, namespace: Option<&str>) {
        let Some(original_name) = responses_tool_name(tool) else {
            return;
        };
        let chat_name = namespace
            .map(|namespace| flatten_namespace_tool_name(namespace, &original_name))
            .unwrap_or_else(|| original_name.clone());

        let Some(chat_tool) = responses_function_tool_to_chat_tool(tool, &chat_name) else {
            return;
        };
        let spec = CodexToolSpec {
            kind: if namespace.is_some() {
                CodexToolKind::Namespace
            } else {
                CodexToolKind::Function
            },
            name: original_name,
            namespace: namespace.map(ToString::to_string),
        };
        self.add_chat_tool(chat_name, spec, chat_tool);
    }

    fn add_custom_tool(&mut self, tool: &Value) {
        let Some(name) = responses_tool_name(tool) else {
            return;
        };
        let description = json!(responses_custom_tool_description(tool));
        let chat_tool = json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": {
                    "type": "object",
                    "properties": {
                        CUSTOM_TOOL_INPUT_FIELD: {
                            "type": "string",
                            "description": CUSTOM_TOOL_INPUT_DESCRIPTION
                        }
                    },
                    "required": [CUSTOM_TOOL_INPUT_FIELD]
                }
            }
        });
        let spec = CodexToolSpec {
            kind: CodexToolKind::Custom,
            name: name.clone(),
            namespace: None,
        };
        self.add_chat_tool(name, spec, chat_tool);
    }

    fn add_tool_search_tool(&mut self) {
        let chat_tool = json!({
            "type": "function",
            "function": {
                "name": TOOL_SEARCH_PROXY_NAME,
                "description": "Search and load Codex tools, plugins, connectors, and MCP namespaces for the current task.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Search query for tools or connectors to load."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Maximum number of tool groups to return."
                        }
                    },
                    "required": ["query"]
                }
            }
        });
        let spec = CodexToolSpec {
            kind: CodexToolKind::ToolSearch,
            name: TOOL_SEARCH_PROXY_NAME.to_string(),
            namespace: None,
        };
        self.add_chat_tool(TOOL_SEARCH_PROXY_NAME.to_string(), spec, chat_tool);
    }

    fn add_namespace_tool(&mut self, namespace_tool: &Value) {
        let Some(namespace) = namespace_tool.get("name").and_then(|v| v.as_str()) else {
            return;
        };
        let Some(children) = namespace_tool
            .get("tools")
            .or_else(|| namespace_tool.get("children"))
            .and_then(|v| v.as_array())
        else {
            return;
        };

        for child in children {
            if child.get("type").and_then(|v| v.as_str()) == Some("function") {
                self.add_function_tool(child, Some(namespace));
            }
        }
    }

    fn add_response_tool(&mut self, tool: &Value) {
        match tool {
            Value::String(name) => {
                self.add_custom_tool(&json!({
                    "type": "custom",
                    "name": name
                }));
            }
            Value::Object(_) => match tool.get("type").and_then(|v| v.as_str()) {
                Some("function") => self.add_function_tool(tool, None),
                Some("custom") => self.add_custom_tool(tool),
                Some("tool_search") => self.add_tool_search_tool(),
                Some("namespace") => self.add_namespace_tool(tool),
                _ => {}
            },
            _ => {}
        }
    }
}

pub(crate) fn build_codex_tool_context_from_request(body: &Value) -> CodexToolContext {
    let mut context = CodexToolContext::default();

    if let Some(tools) = body.get("tools").and_then(|v| v.as_array()) {
        for tool in tools {
            context.add_response_tool(tool);
        }
    }

    if let Some(input) = body.get("input") {
        collect_input_declared_tools(input, &mut context);
    }
    context.compaction_request = codex_compaction::is_compaction_request(body);

    context
}

/// Convert an OpenAI Responses request into an OpenAI Chat Completions request.
#[allow(dead_code)]
pub fn responses_to_chat_completions(body: Value) -> Result<Value, ProxyError> {
    responses_to_chat_completions_with_reasoning(body, None)
}

/// Convert an OpenAI Responses request into an OpenAI Chat Completions request,
/// using provider-declared Codex Chat reasoning capabilities when available.
pub fn responses_to_chat_completions_with_reasoning(
    body: Value,
    reasoning_config: Option<&CodexChatReasoningConfig>,
) -> Result<Value, ProxyError> {
    let mut result = json!({});
    let tool_context = build_codex_tool_context_from_request(&body);

    if let Some(model) = body.get("model") {
        result["model"] = model.clone();
    }

    let mut messages = Vec::new();
    if let Some(instructions) = body.get("instructions") {
        let instructions = instruction_text(instructions);
        if !instructions.is_empty() {
            messages.push(json!({
                "role": "system",
                "content": instructions
            }));
        }
    }

    if let Some(input) = body.get("input") {
        append_responses_input_as_chat_messages(input, &mut messages, &tool_context)?;
    }
    let messages = collapse_system_messages_to_head(messages);
    result["messages"] = json!(messages);

    let model = body.get("model").and_then(|v| v.as_str()).unwrap_or("");
    if let Some(max_tokens) = body.get("max_output_tokens") {
        if super::transform::is_openai_o_series(model) {
            result["max_completion_tokens"] = max_tokens.clone();
        } else {
            result["max_tokens"] = max_tokens.clone();
        }
    }
    if let Some(max_tokens) = body.get("max_tokens") {
        result["max_tokens"] = max_tokens.clone();
    }
    if let Some(max_tokens) = body.get("max_completion_tokens") {
        result["max_completion_tokens"] = max_tokens.clone();
    }

    for key in ["temperature", "top_p", "stream"] {
        if let Some(value) = body.get(key) {
            result[key] = value.clone();
        }
    }

    apply_reasoning_options(&mut result, &body, model, reasoning_config);

    // A compaction turn only needs a summary: no tools and no structured output, the same shape
    // as a Codex local compaction request.
    let compaction = tool_context.is_compaction_request();
    let tools = tool_context.chat_tools();
    if !tools.is_empty() && !compaction {
        result["tools"] = json!(tools);
    }

    if let Some(tool_choice) = body.get("tool_choice") {
        result["tool_choice"] = responses_tool_choice_to_chat(tool_choice, &tool_context);
    }

    for key in EXTRA_CHAT_PASSTHROUGH_FIELDS {
        if compaction && *key == "response_format" {
            continue;
        }
        if let Some(value) = body.get(*key) {
            result[*key] = value.clone();
        }
    }

    // Strict OpenAI-compatible upstreams (vLLM, enterprise gateways) reject
    // requests that carry tool_choice or parallel_tool_calls without a non-empty
    // tools array. Drop both fields when tools ended up absent or empty after
    // conversion to avoid 503/400 from such providers.
    let has_tools = result
        .get("tools")
        .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty()));
    if !has_tools {
        if let Some(obj) = result.as_object_mut() {
            obj.remove("tool_choice");
            obj.remove("parallel_tool_calls");
        }
    }
    // OpenAI-compatible upstreams by default do not return usage in SSE when streaming;
    // include_usage must be declared explicitly for the usage chunk to be emitted at the end.
    // Codex CLI uses the Responses protocol and does not send stream_options itself; without this
    // injection, token/cost/cache hit rate of streaming requests to third parties such as
    // kimi/MiniMax would all be missed (input/output/cache all 0). Shares the same helper with
    // the Claude→openai_chat path, keeping both client directions consistent.
    super::transform::inject_openai_stream_include_usage(&mut result);

    Ok(result)
}

fn apply_reasoning_options(
    result: &mut Value,
    body: &Value,
    model: &str,
    config: Option<&CodexChatReasoningConfig>,
) {
    let Some(config) = config else {
        if super::transform::supports_reasoning_effort(model) {
            if let Some(effort) = body.pointer("/reasoning/effort") {
                result["reasoning_effort"] = effort.clone();
            }
        }
        return;
    };

    let supports_effort = config.supports_effort.unwrap_or(false);
    let supports_thinking = config.supports_thinking.unwrap_or(false) || supports_effort;
    let Some(reasoning_enabled) = reasoning_requested(body) else {
        return;
    };

    if supports_thinking {
        match config
            .thinking_param
            .as_deref()
            .unwrap_or("thinking")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "thinking" => {
                result["thinking"] = json!({
                    "type": if reasoning_enabled { "enabled" } else { "disabled" }
                });
            }
            "enable_thinking" => {
                result["enable_thinking"] = json!(reasoning_enabled);
            }
            "reasoning_split" => {
                result["reasoning_split"] = json!(reasoning_enabled);
            }
            _ => {}
        }
    }

    // effort_param is computed before the early return: the "explicitly off" branch of the
    // reasoning.effort shape needs it.
    let effort_param = config
        .effort_param
        .as_deref()
        .unwrap_or("reasoning_effort")
        .trim()
        .to_ascii_lowercase();

    if !reasoning_enabled {
        // OpenRouter's native reasoning.effort supports an explicit "none" (meaning: turn
        // reasoning off completely). When upstream explicitly sends effort=none/off/disabled (or
        // reasoning=null), reasoning_enabled is false, and returning right away would lose the
        // intent to turn it off. Some OpenRouter models think by default and cannot be turned off
        // without the field, causing behavior and cost deviations; so for this shape, faithfully
        // forward {"reasoning":{"effort":"none"}}. Platforms with a top-level reasoning_effort do
        // not have none in their enum, so they still take the thinking-off path above and send no
        // effort. Note: when there is no reasoning field at all, reasoning_requested returns None
        // and has already returned early, so it never gets here; therefore none is passed through
        // only when upstream "explicitly" expresses off.
        if effort_param == "reasoning.effort" {
            result["reasoning"] = json!({ "effort": "none" });
        }
        return;
    }

    if !supports_effort {
        return;
    }

    let Some(effort) = body.pointer("/reasoning/effort").and_then(|v| v.as_str()) else {
        return;
    };
    let Some(mapped) = map_reasoning_effort(
        effort,
        config.effort_value_mode.as_deref(),
        config.effort_levels.as_deref(),
    ) else {
        return;
    };

    match effort_param.as_str() {
        // OpenAI-style top-level field (official DeepSeek, OpenAI o-series etc.).
        "reasoning_effort" => {
            result["reasoning_effort"] = json!(mapped);
        }
        // OpenRouter's native normalized object: reasoning.effort is translated by OpenRouter
        // into the correct reasoning parameters for each underlying model
        // (OpenAI/Grok/Gemini/Anthropic), with broader coverage than the top-level OpenAI alias.
        // This conversion builds from an empty object and keeps no leftover original reasoning
        // object, so reasoning and reasoning_effort never coexist and trigger a 400 (see
        // openclaw#24119).
        "reasoning.effort" => {
            result["reasoning"] = json!({ "effort": mapped });
        }
        _ => {}
    }
}

fn reasoning_requested(body: &Value) -> Option<bool> {
    if let Some(effort) = body.pointer("/reasoning/effort").and_then(|v| v.as_str()) {
        return Some(!matches!(
            effort.trim().to_ascii_lowercase().as_str(),
            "none" | "off" | "disabled"
        ));
    }

    body.get("reasoning").map(|value| !value.is_null())
}

fn map_reasoning_effort<'a>(
    effort: &str,
    mode: Option<&str>,
    effort_levels: Option<&'a [String]>,
) -> Option<&'a str> {
    let effort = effort.trim().to_ascii_lowercase();
    if matches!(effort.as_str(), "none" | "off" | "disabled") {
        return None;
    }

    // ultra is a Codex extension level: the dedicated modes with a known enum
    // (deepseek/openrouter/low_high) clamp it to their highest legal level instead of dropping
    // it, because dropping would silently degrade "pick the deepest thinking" into "no effort
    // sent". passthrough targets generic upstreams whose enum is unknown, where the level is
    // backed by the user's / preset's reasoningLevels declaration, so it is passed through
    // unchanged like max/xhigh.
    match mode.unwrap_or("passthrough") {
        "deepseek" => match effort.as_str() {
            "max" | "xhigh" | "ultra" => Some("max"),
            _ => Some("high"),
        },
        "low_high" => match effort.as_str() {
            "minimal" | "low" => Some("low"),
            _ => Some("high"),
        },
        // OpenRouter's effort enum is xhigh|high|medium|low|minimal (no max). max is an extension
        // level of Codex / some models and is illegal for OpenRouter, triggering `400
        // reasoning_effort: Invalid option` (see openclaw#77350); clamp it to the highest legal
        // level xhigh, pass other legal values through, and drop unknown values so upstream does
        // not reject them.
        "openrouter" => match effort.as_str() {
            "max" | "xhigh" | "ultra" => Some("xhigh"),
            "high" => Some("high"),
            "medium" => Some("medium"),
            "low" => Some("low"),
            "minimal" => Some("minimal"),
            _ => None,
        },
        // OpenCode Zen: legal levels are per model (table data = the reasoningLevels of each
        // entry in the provider's modelCatalog, mirroring models.dev: glm-5.2 only high|max,
        // deepseek-v4-flash is low|high|max, kimi-k3 only max), and the opencode client also
        // sends values strictly by model declaration, so a unified union mapping cannot be used.
        // No table (model not in the catalog, or a toggle/budget type without declared effort) →
        // None, send no reasoning_effort at all; with a table → clamp to the "nearest legal level
        // not lower than the requested one", taking the highest legal level when the request
        // exceeds it; a requested value that is itself unrecognized → None (same drop policy for
        // unknown values as other modes).
        "zen" => {
            let levels = effort_levels?;
            let requested = zen_effort_rank(&effort)?;
            levels
                .iter()
                .filter_map(|level| zen_effort_rank(level).map(|rank| (rank, level.as_str())))
                .filter(|(rank, _)| *rank >= requested)
                .min_by_key(|(rank, _)| *rank)
                .or_else(|| {
                    levels
                        .iter()
                        .filter_map(|level| {
                            zen_effort_rank(level).map(|rank| (rank, level.as_str()))
                        })
                        .max_by_key(|(rank, _)| *rank)
                })
                .map(|(_, level)| level)
        }
        _ => match effort.as_str() {
            "minimal" => Some("minimal"),
            "low" => Some("low"),
            "medium" => Some("medium"),
            "high" => Some("high"),
            "xhigh" => Some("xhigh"),
            "max" => Some("max"),
            "ultra" => Some("ultra"),
            _ => None,
        },
    }
}

/// Canonical Codex level order (minimal < low < medium < high < xhigh < max < ultra), used by zen
/// per-model clamping for comparisons; illegal/extension values in the catalog (such as "none")
/// return None and are filtered out during lookup.
fn zen_effort_rank(effort: &str) -> Option<u8> {
    match effort.trim().to_ascii_lowercase().as_str() {
        "minimal" => Some(0),
        "low" => Some(1),
        "medium" => Some(2),
        "high" => Some(3),
        "xhigh" => Some(4),
        "max" => Some(5),
        "ultra" => Some(6),
        _ => None,
    }
}

/// MiniMax strictly requires that `role=system` appear only as the first message in messages,
/// otherwise it returns `invalid params, chat content has invalid message role: system (2013)`.
/// Merge all system messages into the first position, so that a system message in the middle (such
/// as Codex's `developer` instructions) does not trigger this constraint; the reordering is also
/// lossless for lenient compatibility layers such as OpenAI / DeepSeek.
fn collapse_system_messages_to_head(messages: Vec<Value>) -> Vec<Value> {
    let mut system_chunks: Vec<String> = Vec::new();
    let mut rest: Vec<Value> = Vec::with_capacity(messages.len());

    for msg in messages {
        if msg.get("role").and_then(|v| v.as_str()) == Some("system") {
            if let Some(text) = msg.get("content").and_then(|v| v.as_str()) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    system_chunks.push(text.to_string());
                }
                continue;
            }
        }
        rest.push(msg);
    }

    let mut out: Vec<Value> = Vec::with_capacity(rest.len() + 1);
    if !system_chunks.is_empty() {
        out.push(json!({
            "role": "system",
            "content": system_chunks.join("\n\n")
        }));
    }
    out.extend(rest);
    out
}

fn instruction_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(|v| v.as_str())
                    .or_else(|| part.as_str())
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        other => other.as_str().unwrap_or_default().to_string(),
    }
}

fn append_responses_input_as_chat_messages(
    input: &Value,
    messages: &mut Vec<Value>,
    tool_context: &CodexToolContext,
) -> Result<(), ProxyError> {
    let mut pending_tool_calls = Vec::new();
    let mut pending_media = Vec::new();
    let mut pending_reasoning: Option<String> = None;
    let mut last_assistant_index: Option<usize> = None;
    // Registered tool_call ids: used to identify "orphan tool results". Codex history (for
    // example the create_thread receipt injected when creating a new desktop session) may carry a
    // function_call_output with no paired function_call and an empty call_id. If serialized as is
    // into a Chat role=tool message, strict upstreams (DeepSeek/OpenCode etc.) judge "tool
    // message must be a response to a preceding message with tool_calls" and return 400 outright.
    let mut known_tool_call_ids: HashSet<String> = HashSet::new();
    // Orphan results falling in the middle of parallel tool results are stashed first and emitted
    // downgraded at the turn boundary, to avoid sequences like `tool, user, tool`, which strict
    // upstreams still reject.
    let mut pending_orphan_results: Vec<Value> = Vec::new();

    match input {
        Value::String(text) => {
            messages.push(json!({
                "role": "user",
                "content": text
            }));
        }
        Value::Array(items) => {
            for item in items {
                // A non tool result item is a turn boundary: emit the stashed orphan results
                // first, so the role=tool messages in the Chat sequence stay contiguous; emitting
                // directly in the middle of parallel tool results would form `tool, user, tool`.
                if !is_tool_result_item(item) {
                    flush_pending_orphan_results(messages, &mut pending_orphan_results);
                }
                append_responses_item_as_chat_message(
                    item,
                    messages,
                    &mut pending_tool_calls,
                    &mut pending_media,
                    &mut pending_reasoning,
                    &mut last_assistant_index,
                    &mut known_tool_call_ids,
                    &mut pending_orphan_results,
                    tool_context,
                )?;
            }
        }
        Value::Object(_) => {
            append_responses_item_as_chat_message(
                input,
                messages,
                &mut pending_tool_calls,
                &mut pending_media,
                &mut pending_reasoning,
                &mut last_assistant_index,
                &mut known_tool_call_ids,
                &mut pending_orphan_results,
                tool_context,
            )?;
        }
        _ => {}
    }

    // Trailing orphan results (input ended before reaching a turn boundary) are downgraded and
    // emitted here.
    flush_pending_orphan_results(messages, &mut pending_orphan_results);
    // If a later assistant tool-call batch was accumulated after an earlier
    // media-bearing result, the synthetic user media belongs before that next
    // assistant turn.
    flush_pending_chat_tool_media(messages, &mut pending_media);
    flush_pending_tool_calls(
        messages,
        &mut pending_tool_calls,
        &mut pending_media,
        &mut pending_reasoning,
        &mut last_assistant_index,
    );
    // Pending reasoning still left after the whole input has been processed is "truly trailing"
    // thinking (there is no further message / function_call to attach it forward to); attach it
    // backward to the last assistant message. If the target already has reasoning_content,
    // append, to keep both the embedded reasoning and the trailing reasoning of the same turn.
    attach_pending_reasoning_to_previous_assistant(
        messages,
        last_assistant_index,
        &mut pending_reasoning,
    );
    backfill_tool_call_reasoning_placeholders(messages);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn append_responses_item_as_chat_message(
    item: &Value,
    messages: &mut Vec<Value>,
    pending_tool_calls: &mut Vec<Value>,
    pending_media: &mut Vec<Value>,
    pending_reasoning: &mut Option<String>,
    last_assistant_index: &mut Option<usize>,
    known_tool_call_ids: &mut HashSet<String>,
    pending_orphan_results: &mut Vec<Value>,
    tool_context: &CodexToolContext,
) -> Result<(), ProxyError> {
    let item_type = item.get("type").and_then(|v| v.as_str());
    match item_type {
        Some("function_call") => {
            append_unique_pending_reasoning(pending_reasoning, responses_item_reasoning_text(item));
            let tool_call = responses_function_call_to_chat_tool_call(item, tool_context);
            register_known_tool_call_id(known_tool_call_ids, &tool_call);
            pending_tool_calls.push(tool_call);
        }
        Some("custom_tool_call") => {
            append_unique_pending_reasoning(pending_reasoning, responses_item_reasoning_text(item));
            let tool_call = responses_custom_tool_call_to_chat_tool_call(item);
            register_known_tool_call_id(known_tool_call_ids, &tool_call);
            pending_tool_calls.push(tool_call);
        }
        Some("tool_search_call") => {
            append_unique_pending_reasoning(pending_reasoning, responses_item_reasoning_text(item));
            let tool_call = responses_tool_search_call_to_chat_tool_call(item);
            register_known_tool_call_id(known_tool_call_ids, &tool_call);
            pending_tool_calls.push(tool_call);
        }
        Some("function_call_output") => {
            let call_id = item.get("call_id").and_then(|v| v.as_str()).unwrap_or("");
            if call_id.is_empty() || !known_tool_call_ids.contains(call_id) {
                // Orphan results without paired tool_calls: stash first and downgrade to a user
                // message at the turn boundary (next non tool result item / end of input).
                // Emitting immediately would land in the middle of parallel tool results and form
                // `tool, user, tool`, where the latter tool is separated by a user message, and
                // strict upstreams return 400 with "tool message must be a response to a
                // preceding message with tool_calls".
                pending_orphan_results.push(item.clone());
                return Ok(());
            }
            flush_pending_tool_calls(
                messages,
                pending_tool_calls,
                pending_media,
                pending_reasoning,
                last_assistant_index,
            );
            let media_plan = item
                .get("output")
                .cloned()
                .and_then(plan_chat_tool_output_media);
            let output = if let Some(media_plan) = media_plan {
                queue_chat_tool_output_media(pending_media, call_id, media_plan.media_parts);
                media_plan.tool_content
            } else {
                // Cache-sensitive no-media fallback: keep these expressions
                // byte-for-byte equivalent to the pre-fix conversion.
                match item.get("output") {
                    Some(Value::String(s)) => canonicalize_json_string_if_parseable(s),
                    Some(v) => canonical_json_string(v),
                    None => String::new(),
                }
            };
            messages.push(json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": output
            }));
        }
        Some("custom_tool_call_output") | Some("tool_search_output") => {
            let call_id = item.get("call_id").and_then(|v| v.as_str()).unwrap_or("");
            if call_id.is_empty() || !known_tool_call_ids.contains(call_id) {
                // Orphan results without paired tool_calls: stash first and downgrade to a user
                // message at the turn boundary (next non tool result item / end of input).
                // Emitting immediately would land in the middle of parallel tool results and form
                // `tool, user, tool`, where the latter tool is separated by a user message, and
                // strict upstreams return 400 with "tool message must be a response to a
                // preceding message with tool_calls".
                pending_orphan_results.push(item.clone());
                return Ok(());
            }
            flush_pending_tool_calls(
                messages,
                pending_tool_calls,
                pending_media,
                pending_reasoning,
                last_assistant_index,
            );
            let mut transformed_item = item.clone();
            let replacement_block = json!({
                "type": "text",
                "text": TOOL_RESULT_MEDIA_MOVED_MARKER
            });
            let mut media_parts = Vec::new();
            let replaced = transformed_item
                .get_mut("output")
                .map(|output| {
                    strip_and_clamp_media_from_tool_value(
                        output,
                        &mut media_parts,
                        ToolMediaScope::AllSupported,
                        &replacement_block,
                        TOOL_RESULT_MEDIA_MOVED_MARKER,
                    )
                })
                .unwrap_or(0);
            let output = if replaced > 0 {
                queue_chat_tool_output_media(pending_media, call_id, media_parts);
                canonical_json_string(&transformed_item)
            } else {
                // Preserve the legacy whole-item representation exactly.
                canonical_json_string(item)
            };
            messages.push(json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": output
            }));
        }
        Some("reasoning") => {
            // reasoning always goes into pending_reasoning first and is attached forward to the
            // following message / function_call (the latter consumed via
            // flush_pending_tool_calls). Previously, when pending_tool_calls was empty, it was
            // attached backward directly to the previous assistant here, which wrongly spliced a
            // new turn's thinking into the old message, so the immediately following plain-text
            // assistant lost reasoning_content, and thinking models (kimi etc.) "broke off"
            // midway in multi-turn conversations. A truly trailing remainder is attached backward
            // by the wrap-up logic at the end of input, or when a turn boundary message (user
            // etc.) arrives, see attach_pending_reasoning_to_previous_assistant.
            append_pending_reasoning(pending_reasoning, responses_reasoning_item_text(item));
        }
        // Codex remote compaction: replace the trigger item with the compaction prompt and
        // replace compaction items in the history with the summary body, both handled as an
        // ordinary user message (turn boundary and pending reasoning attachment rules unchanged).
        Some("compaction_trigger") => {
            append_responses_item_as_chat_message(
                &codex_compaction::compaction_prompt_item(),
                messages,
                pending_tool_calls,
                pending_media,
                pending_reasoning,
                last_assistant_index,
                known_tool_call_ids,
                pending_orphan_results,
                tool_context,
            )?;
        }
        Some("compaction" | "compaction_summary" | "context_compaction") => {
            if let Some(text) = codex_compaction::compaction_item_replay_text(item) {
                append_responses_item_as_chat_message(
                    &codex_compaction::user_message_item(&text),
                    messages,
                    pending_tool_calls,
                    pending_media,
                    pending_reasoning,
                    last_assistant_index,
                    known_tool_call_ids,
                    pending_orphan_results,
                    tool_context,
                )?;
            }
        }
        // An `additional_tools` carrier declares tools for this request; its
        // nested tools are lifted via `build_codex_tool_context_from_request`
        // and the carrier itself is not a message. It carries a `role` but no
        // `content`, so letting it fall through the generic message arm used
        // to fabricate a `content: null` system message that strict chat
        // gateways reject with `messages[N]: missing field "content"`.
        Some("additional_tools") => {}
        Some("input_text" | "input_image" | "input_file" | "input_audio") => {
            flush_pending_tool_calls(
                messages,
                pending_tool_calls,
                pending_media,
                pending_reasoning,
                last_assistant_index,
            );
            // `flush_pending_tool_calls` intentionally returns early when
            // there is no new assistant batch. A previous tool result may
            // still have media waiting, so flush it before this new message.
            flush_pending_chat_tool_media(messages, pending_media);
            let role = item
                .get("role")
                .and_then(|v| v.as_str())
                .map(responses_role_to_chat_role)
                .unwrap_or("user");
            let message = json!({
                "role": role,
                "content": responses_content_to_chat_content(role, &Value::Array(vec![item.clone()]))
            });
            if role == "assistant" {
                let mut message = message;
                attach_pending_reasoning_to_assistant(&mut message, pending_reasoning);
                update_last_assistant_index(messages, &message, last_assistant_index);
                messages.push(message);
                return Ok(());
            } else {
                // Non-assistant turn boundary messages (user etc.): pending reasoning is no
                // longer dropped directly; it is preferably attached backward to the previous
                // assistant; if that already has reasoning_content, append the trailing
                // reasoning. reasoning must not leak across a user turn into later assistant
                // messages; when there is no previous assistant to attach to, it is naturally
                // dropped (same as the original behavior).
                attach_pending_reasoning_to_previous_assistant(
                    messages,
                    *last_assistant_index,
                    pending_reasoning,
                );
            }
            update_last_assistant_index(messages, &message, last_assistant_index);
            messages.push(message);
        }
        Some("message") | None => {
            if item.get("role").is_some() || item.get("content").is_some() {
                flush_pending_tool_calls(
                    messages,
                    pending_tool_calls,
                    pending_media,
                    pending_reasoning,
                    last_assistant_index,
                );
                flush_pending_chat_tool_media(messages, pending_media);
                let message = responses_message_item_to_chat_message(
                    item,
                    pending_reasoning,
                    messages,
                    *last_assistant_index,
                );
                update_last_assistant_index(messages, &message, last_assistant_index);
                messages.push(message);
            } else if pending_media.is_empty() {
                // Preserve legacy no-media ordering: inert message-like items
                // used to close a pending tool-call batch.
                flush_pending_tool_calls(
                    messages,
                    pending_tool_calls,
                    pending_media,
                    pending_reasoning,
                    last_assistant_index,
                );
            }
        }
        _ => {
            if item.get("role").is_some() || item.get("content").is_some() {
                flush_pending_tool_calls(
                    messages,
                    pending_tool_calls,
                    pending_media,
                    pending_reasoning,
                    last_assistant_index,
                );
                flush_pending_chat_tool_media(messages, pending_media);
                let message = responses_message_item_to_chat_message(
                    item,
                    pending_reasoning,
                    messages,
                    *last_assistant_index,
                );
                update_last_assistant_index(messages, &message, last_assistant_index);
                messages.push(message);
            } else if pending_media.is_empty() {
                // Preserve legacy no-media ordering without letting an inert
                // unknown item flush a media-bearing result batch.
                flush_pending_tool_calls(
                    messages,
                    pending_tool_calls,
                    pending_media,
                    pending_reasoning,
                    last_assistant_index,
                );
            }
        }
    }

    Ok(())
}

/// Register a tool_call id that is about to enter the Chat history. The lookup order matches that
/// of `responses_*_to_chat_tool_call` (call_id first, falling back to id).
fn register_known_tool_call_id(known_tool_call_ids: &mut HashSet<String>, tool_call: &Value) {
    if let Some(id) = tool_call.get("id").and_then(Value::as_str) {
        if !id.is_empty() {
            known_tool_call_ids.insert(id.to_string());
        }
    }
}

/// Whether the item is a tool result (function_call_output / custom_tool_call_output /
/// tool_search_output). The orphan stash logic uses it to identify turn boundaries: only
/// consecutive tool results keep role=tool adjacent, and any other item means the result section
/// has ended.
fn is_tool_result_item(item: &Value) -> bool {
    matches!(
        item.get("type").and_then(Value::as_str),
        Some("function_call_output" | "custom_tool_call_output" | "tool_search_output")
    )
}

/// Emit the stashed orphan tool results. An orphan may sit in the middle of parallel tool results
/// (`tool, orphan, tool`); downgrading to a user message immediately would break the tool
/// sequence, the latter tool would be separated by a user message and strict upstreams would still
/// return 400, so wait for the turn boundary (next non tool result item / end of input) and emit
/// here.
///
/// This deliberately does not consume pending reasoning or rewrite `last_assistant_index`: the
/// synthesized user message is only a downgraded output, not a real user turn, and should not
/// change which message reasoning belongs to. The boundary item that follows attaches pending
/// reasoning as if there were no orphan, and there is also a trailing fallback at the end of
/// input; attaching backward and clearing the index here would prematurely consume reasoning that
/// should be attached forward to the following function_call batch.
fn flush_pending_orphan_results(
    messages: &mut Vec<Value>,
    pending_orphan_results: &mut Vec<Value>,
) {
    for item in std::mem::take(pending_orphan_results) {
        append_orphan_tool_output_as_user_message(messages, &item);
    }
}

/// Downgrade an orphan tool result to a user message. Such items have no pairable `tool_calls`
/// (typical source: a function_call_output with an empty call_id); keep the content to avoid
/// losing context, but it cannot be sent to strict upstreams as role=tool.
///
/// Image/file media blocks in the output reuse the extraction logic of the paired path: the text
/// body inlines `TOOL_RESULT_MEDIA_MOVED_MARKER`, and the media itself follows as content parts of
/// the same user message, so that images are not base64-serialized into plain text, where the
/// model cannot see the image and the token count would blow up instantly.
fn append_orphan_tool_output_as_user_message(messages: &mut Vec<Value>, item: &Value) {
    let call_id = item.get("call_id").and_then(|v| v.as_str()).unwrap_or("");
    let (body, media_parts) = plan_orphan_tool_output_body(item.get("output"));
    let marker = if call_id.is_empty() {
        ORPHAN_TOOL_OUTPUT_MARKER.to_string()
    } else {
        format!("{ORPHAN_TOOL_OUTPUT_MARKER} (call_id: {call_id})")
    };
    let text = format!("{marker}\n{body}");
    let content = if media_parts.is_empty() {
        json!(text)
    } else {
        let mut parts = vec![json!({ "type": "text", "text": text })];
        parts.extend(media_parts);
        Value::Array(parts)
    };
    messages.push(json!({
        "role": "user",
        "content": content
    }));
}

/// Compute the text body and media parts of an orphan tool result. Media detection reuses
/// `plan_chat_tool_output_media` of the paired path; without media, keep the old field-by-field
/// plain text serialization, without adding another JSON wrapper to outputs that have no media.
fn plan_orphan_tool_output_body(output: Option<&Value>) -> (String, Vec<Value>) {
    if let Some(plan) = output.cloned().and_then(plan_chat_tool_output_media) {
        return (plan.tool_content, plan.media_parts);
    }
    let body = match output {
        Some(Value::String(s)) => canonicalize_json_string_if_parseable(s),
        Some(v) => canonical_json_string(v),
        None => String::new(),
    };
    (body, Vec::new())
}

fn flush_pending_tool_calls(
    messages: &mut Vec<Value>,
    pending_tool_calls: &mut Vec<Value>,
    pending_media: &mut Vec<Value>,
    pending_reasoning: &mut Option<String>,
    last_assistant_index: &mut Option<usize>,
) {
    if pending_tool_calls.is_empty() {
        return;
    }

    // One Responses model turn can contain an assistant commentary message
    // directly followed by function-call items. Keep them on the same Chat
    // assistant message: a standalone text-only assistant turn teaches Chat
    // models to stop after a progress update instead of emitting the expected
    // tool call.
    if merge_pending_tool_calls_into_adjacent_assistant(
        messages,
        pending_tool_calls,
        pending_reasoning,
    ) {
        *last_assistant_index = Some(messages.len() - 1);
        return;
    }

    // Media from the preceding tool-result batch must be presented before a
    // new assistant tool-call turn. Consecutive outputs do not enter here
    // because `pending_tool_calls` is empty after the first output.
    flush_pending_chat_tool_media(messages, pending_media);
    let mut message = json!({
        "role": "assistant",
        "content": null,
        "tool_calls": std::mem::take(pending_tool_calls)
    });
    attach_pending_reasoning_to_assistant(&mut message, pending_reasoning);
    *last_assistant_index = Some(messages.len());
    messages.push(message);
}

/// Merge pending Chat tool calls into a directly adjacent assistant message
/// that does not carry tool calls yet. The Responses input preserves both the
/// commentary text and the calls as separate items of the same model turn;
/// serializing them as two consecutive assistant messages lets Chat models
/// imitate the first text-only message as a complete turn.
fn merge_pending_tool_calls_into_adjacent_assistant(
    messages: &mut [Value],
    pending_tool_calls: &mut Vec<Value>,
    pending_reasoning: &mut Option<String>,
) -> bool {
    let Some(message) = messages.last_mut() else {
        return false;
    };
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return false;
    }
    let has_tool_calls = message
        .get("tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|calls| !calls.is_empty());
    if has_tool_calls {
        return false;
    }

    let Some(obj) = message.as_object_mut() else {
        return false;
    };
    obj.insert(
        "tool_calls".to_string(),
        Value::Array(std::mem::take(pending_tool_calls)),
    );
    attach_pending_reasoning_to_assistant_unique(message, pending_reasoning);
    true
}

fn attach_pending_reasoning_to_assistant_unique(
    message: &mut Value,
    pending_reasoning: &mut Option<String>,
) {
    let Some(reasoning) = pending_reasoning.take() else {
        return;
    };
    let reasoning = reasoning.trim();
    if reasoning.is_empty() {
        return;
    }

    let existing_text = message
        .get("reasoning_content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let existing_segments: Vec<&str> = existing_text
        .split("\n\n")
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    let missing_segments: Vec<&str> = reasoning
        .split("\n\n")
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && !existing_segments.contains(segment))
        .collect();
    if missing_segments.is_empty() {
        return;
    }

    let merged = if existing_segments.is_empty() {
        missing_segments.join("\n\n")
    } else {
        let existing = existing_segments.join("\n\n");
        let missing = missing_segments.join("\n\n");
        format!("{existing}\n\n{missing}")
    };
    if let Some(obj) = message.as_object_mut() {
        obj.insert("reasoning_content".to_string(), Value::String(merged));
    }
}

fn responses_message_item_to_chat_message(
    item: &Value,
    pending_reasoning: &mut Option<String>,
    messages: &mut [Value],
    last_assistant_index: Option<usize>,
) -> Value {
    let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
    let chat_role = responses_role_to_chat_role(role);
    let content = item
        .get("content")
        .map(|value| responses_content_to_chat_content(chat_role, value))
        .unwrap_or(Value::Null);

    let mut message = json!({
        "role": chat_role,
        "content": content
    });

    if chat_role == "assistant" {
        append_pending_reasoning(pending_reasoning, responses_message_reasoning_text(item));
        attach_pending_reasoning_to_assistant(&mut message, pending_reasoning);
    } else {
        // Non-assistant turn boundary messages (user etc.): pending reasoning is no longer
        // dropped directly but attached backward to the previous assistant; if that already has
        // reasoning_content, append the trailing reasoning, while preventing reasoning from
        // leaking across a user turn into later assistant messages.
        attach_pending_reasoning_to_previous_assistant(
            messages,
            last_assistant_index,
            pending_reasoning,
        );
    }

    message
}

fn responses_role_to_chat_role(role: &str) -> &'static str {
    match role {
        "system" | "developer" => "system",
        "assistant" => "assistant",
        "tool" => "tool",
        "user" | "latest_reminder" => "user",
        _ => "user",
    }
}

fn update_last_assistant_index(
    messages: &[Value],
    message: &Value,
    last_assistant_index: &mut Option<usize>,
) {
    match message.get("role").and_then(|v| v.as_str()) {
        Some("assistant") => {
            *last_assistant_index = Some(messages.len());
        }
        Some("tool") => {}
        _ => {
            *last_assistant_index = None;
        }
    }
}

fn append_pending_reasoning(pending_reasoning: &mut Option<String>, reasoning: Option<String>) {
    let Some(reasoning) = reasoning else {
        return;
    };
    let reasoning = reasoning.trim();
    if reasoning.is_empty() {
        return;
    }

    match pending_reasoning {
        Some(existing) if !existing.is_empty() => {
            existing.push_str("\n\n");
            existing.push_str(reasoning);
        }
        _ => {
            *pending_reasoning = Some(reasoning.to_string());
        }
    }
}

fn append_unique_pending_reasoning(
    pending_reasoning: &mut Option<String>,
    reasoning: Option<String>,
) {
    let Some(reasoning) = reasoning else {
        return;
    };
    let reasoning = reasoning.trim();
    if reasoning.is_empty() {
        return;
    }

    match pending_reasoning {
        Some(existing) if existing.contains(reasoning) => {}
        Some(existing) if !existing.is_empty() => {
            existing.push_str("\n\n");
            existing.push_str(reasoning);
        }
        _ => {
            *pending_reasoning = Some(reasoning.to_string());
        }
    }
}

fn attach_pending_reasoning_to_assistant(
    message: &mut Value,
    pending_reasoning: &mut Option<String>,
) {
    let Some(reasoning) = pending_reasoning.take() else {
        return;
    };
    if reasoning.trim().is_empty() {
        return;
    }

    if let Some(obj) = message.as_object_mut() {
        append_reasoning_content(obj, &reasoning);
    }
}

/// After all input has been processed, fill placeholders into assistant tool-call messages still
/// missing `reasoning_content`. It must run as the final fallback at the end of the pipeline: real
/// reasoning may be backfilled as a trailing `reasoning` item via
/// `attach_pending_reasoning_to_previous_assistant`, and injecting a placeholder too early would
/// have it appended to by `append_reasoning_content`, contaminating the real thinking.
fn backfill_tool_call_reasoning_placeholders(messages: &mut [Value]) {
    for message in messages.iter_mut() {
        let is_assistant_tool_call = message.get("role").and_then(|value| value.as_str())
            == Some("assistant")
            && message
                .get("tool_calls")
                .and_then(|value| value.as_array())
                .is_some_and(|calls| !calls.is_empty());
        if is_assistant_tool_call {
            ensure_tool_call_reasoning_content(message);
        }
    }
}

/// Thinking models such as kimi/Moonshot and DeepSeek require every assistant message with
/// `tool_calls` to carry a non-empty `reasoning_content`. When cross-turn history recovery misses
/// (for example a proxy restart lost the in-memory cache, call_id ambiguity prevents recovery, or
/// upstream produced no thinking in some turn), fill in a placeholder here to avoid upstream
/// returning `reasoning_content is missing in assistant tool call message`. Kept symmetric with
/// the placeholder behavior of `transform::anthropic_to_openai_with_reasoning_content`.
fn ensure_tool_call_reasoning_content(message: &mut Value) {
    let Some(obj) = message.as_object_mut() else {
        return;
    };
    let has_reasoning = obj
        .get("reasoning_content")
        .and_then(|value| value.as_str())
        .is_some_and(|text| !text.trim().is_empty());
    if !has_reasoning {
        obj.insert(
            "reasoning_content".to_string(),
            Value::String("tool call".to_string()),
        );
    }
}

/// Attach the still unconsumed pending reasoning backward to the previous assistant message.
///
/// Only two "truly trailing" scenarios may call this:
/// 1. pending_reasoning is still left after the whole input has been processed, with no further
///    message / function_call to attach it forward to;
/// 2. pending_reasoning is non-empty when a turn boundary message such as user arrives: reasoning
///    must not leak across a user turn into later assistant messages, and attributable thinking
///    must not be dropped outright either.
///
/// This is already a trailing/boundary wrap-up point, not the forward attribution path of ordinary
/// reasoning; if the target already has reasoning_content, append the trailing reasoning to keep
/// both the embedded and trailing reasoning of the same assistant turn. Whether or not attaching
/// succeeds, pending is consumed (taken), never left for the next assistant.
fn attach_pending_reasoning_to_previous_assistant(
    messages: &mut [Value],
    last_assistant_index: Option<usize>,
    pending_reasoning: &mut Option<String>,
) {
    let Some(reasoning) = pending_reasoning.take() else {
        return;
    };
    let reasoning = reasoning.trim();
    if reasoning.is_empty() {
        return;
    }
    let Some(message) = last_assistant_index.and_then(|index| messages.get_mut(index)) else {
        return;
    };
    if message.get("role").and_then(|v| v.as_str()) != Some("assistant") {
        return;
    }
    if let Some(obj) = message.as_object_mut() {
        append_reasoning_content(obj, reasoning);
    }
}

fn responses_message_reasoning_text(item: &Value) -> Option<String> {
    responses_item_reasoning_text(item)
}

fn responses_item_reasoning_text(item: &Value) -> Option<String> {
    extract_reasoning_field_text(item)
}

fn responses_reasoning_item_text(item: &Value) -> Option<String> {
    extract_reasoning_summary_text(item)
}

fn responses_content_to_chat_content(_role: &str, content: &Value) -> Value {
    if content.is_null() || content.is_string() {
        return content.clone();
    }

    let Some(parts) = content.as_array() else {
        return content.clone();
    };

    let mut chat_parts: Vec<Value> = Vec::new();
    let mut has_non_text_part = false;

    for part in parts {
        let part_type = part.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match part_type {
            "input_text" | "output_text" | "text" => {
                if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        chat_parts.push(json!({
                            "type": "text",
                            "text": text
                        }));
                    }
                }
            }
            "refusal" => {
                if let Some(text) = part.get("refusal").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        chat_parts.push(json!({
                            "type": "text",
                            "text": text
                        }));
                    }
                }
            }
            "input_image" => {
                if let Some(image_url) = part.get("image_url") {
                    let image_url = if image_url.is_object() {
                        image_url.clone()
                    } else {
                        json!({ "url": image_url.as_str().unwrap_or_default() })
                    };
                    chat_parts.push(json!({
                        "type": "image_url",
                        "image_url": image_url
                    }));
                    has_non_text_part = true;
                }
            }
            "input_file" => {
                if let Some(file) = responses_input_file_to_chat_file(part) {
                    chat_parts.push(json!({
                        "type": "file",
                        "file": file
                    }));
                    has_non_text_part = true;
                }
            }
            "input_audio" => {
                if let Some(input_audio) = part.get("input_audio") {
                    chat_parts.push(json!({
                        "type": "input_audio",
                        "input_audio": input_audio.clone()
                    }));
                    has_non_text_part = true;
                }
            }
            _ => {}
        }
    }

    if !has_non_text_part {
        return Value::String(
            chat_parts
                .iter()
                .filter_map(|part| part.get("text").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }

    Value::Array(chat_parts)
}

fn responses_input_file_to_chat_file(part: &Value) -> Option<Value> {
    chat_file_from_input_file(part)
}

/// Collect tools declared inline in the request `input` instead of top-level
/// `tools`: `tool_search_output` items (dynamically loaded tool groups) and
/// `additional_tools` carriers (Codex 0.154+ ships extra tools — the
/// `functions`/`collaboration` exec sandbox, plugins — in this Responses
/// private-extension carrier). The xAI Responses passthrough already promotes
/// the same carriers (`promote_additional_tools`); the Chat and Anthropic
/// converters go through this registry so they keep the carried tools too.
fn collect_input_declared_tools(value: &Value, context: &mut CodexToolContext) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_input_declared_tools(item, context);
            }
        }
        Value::Object(obj) => {
            if matches!(
                obj.get("type").and_then(|v| v.as_str()),
                Some("tool_search_output" | "additional_tools")
            ) {
                if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
                    for tool in tools {
                        context.add_response_tool(tool);
                    }
                }
            }
            for value in obj.values() {
                collect_input_declared_tools(value, context);
            }
        }
        _ => {}
    }
}

pub(crate) fn flatten_namespace_tool_name(namespace: &str, name: &str) -> String {
    let full_name = format!("{namespace}__{name}");
    if full_name.len() <= CHAT_TOOL_NAME_MAX_LEN {
        return full_name;
    }

    let hash = short_sha256_hex(full_name.as_bytes());
    let suffix = format!("__{hash}");
    let prefix_len = CHAT_TOOL_NAME_MAX_LEN.saturating_sub(suffix.len());
    let mut prefix = String::new();
    for ch in full_name.chars() {
        if prefix.len() + ch.len_utf8() > prefix_len {
            break;
        }
        prefix.push(ch);
    }
    format!("{prefix}{suffix}")
}

fn responses_tool_name(tool: &Value) -> Option<String> {
    tool.get("function")
        .and_then(|function| function.get("name"))
        .or_else(|| tool.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn responses_custom_tool_description(tool: &Value) -> String {
    let mut description = String::new();
    description.push_str(CUSTOM_TOOL_PRESERVED_METADATA_HEADING);
    description.push_str("\n```json\n");
    description.push_str(&serialize_tool_definition_for_description(tool));
    description.push_str("\n```");
    description
}

fn serialize_tool_definition_for_description(tool: &Value) -> String {
    // Keep the embedded definition compact to reduce tool-description token
    // overhead for chat-only upstreams, while remaining stable across map
    // storage order.
    canonical_json_string(tool)
}

/// Normalize a function's `parameters` JSON Schema so `type` is always `"object"`.
///
/// Some Responses tools carry `parameters: null` or `parameters: {"type": null}`,
/// but OpenAI Chat Completions strictly requires `{"type": "object", "properties": {...}}`.
fn normalize_function_parameters(params: Option<&Value>) -> Value {
    let mut params = match params {
        Some(Value::Object(obj)) => Value::Object(obj.clone()),
        _ => json!({"type": "object", "properties": {}}),
    };
    if let Some(obj) = params.as_object_mut() {
        match obj.get("type").and_then(|v| v.as_str()) {
            Some("object") => {}
            _ => {
                obj.insert("type".to_string(), json!("object"));
            }
        }
    }
    params
}

fn responses_function_tool_to_chat_tool(tool: &Value, chat_name: &str) -> Option<Value> {
    if tool.get("type").and_then(|v| v.as_str()) != Some("function") {
        return None;
    }

    if let Some(function) = tool.get("function") {
        let mut chat_tool = json!({
            "type": "function",
            "function": function.clone()
        });
        if let Some(obj) = chat_tool
            .get_mut("function")
            .and_then(|value| value.as_object_mut())
        {
            // Ensure parameters.type is "object" for strict OpenAI-compatible providers
            let parameters = normalize_function_parameters(obj.get("parameters"));
            obj.insert("parameters".to_string(), parameters);

            obj.insert("name".to_string(), json!(chat_name));
            if let Some(strict) = tool.get("strict").cloned() {
                obj.entry("strict".to_string()).or_insert(strict);
            }
        }
        return Some(chat_tool);
    }

    let mut function = json!({
        "name": chat_name,
    });
    // Omit a missing description instead of serializing null — hosted tools
    // and undescribed custom tools reach this branch without the field, and
    // strict OpenAI-compatible upstreams reject the whole request on a null
    // value (400 "expected string, received null"). Same treatment as the
    // anthropic→chat/responses converters; insertion keeps the original
    // name→description→parameters key order for byte-identical output when
    // the description is present.
    if let Some(description) = tool.get("description").filter(|d| !d.is_null()) {
        function["description"] = description.clone();
    }
    function["parameters"] = normalize_function_parameters(tool.get("parameters"));
    if let Some(strict) = tool.get("strict") {
        function["strict"] = strict.clone();
    }

    Some(json!({
        "type": "function",
        "function": function
    }))
}

fn responses_function_call_to_chat_tool_call(
    item: &Value,
    tool_context: &CodexToolContext,
) -> Value {
    let call_id = item
        .get("call_id")
        .or_else(|| item.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let namespace = item.get("namespace").and_then(|v| v.as_str());
    let chat_name = tool_context.chat_name_for_response_function(name, namespace);
    let arguments = canonicalize_tool_arguments(item.get("arguments"));

    json!({
        "id": call_id,
        "type": "function",
        "function": {
            "name": chat_name,
            "arguments": arguments
        }
    })
}

fn responses_custom_tool_call_to_chat_tool_call(item: &Value) -> Value {
    let call_id = item
        .get("call_id")
        .or_else(|| item.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let input = item.get("input").cloned().unwrap_or_else(|| json!(""));

    json!({
        "id": call_id,
        "type": "function",
        "function": {
            "name": name,
            "arguments": canonical_json_string(&json!({ CUSTOM_TOOL_INPUT_FIELD: input }))
        }
    })
}

fn responses_tool_search_call_to_chat_tool_call(item: &Value) -> Value {
    let call_id = item
        .get("call_id")
        .or_else(|| item.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let arguments = item
        .get("arguments")
        .map(canonical_json_string)
        .unwrap_or_else(|| "{}".to_string());

    json!({
        "id": call_id,
        "type": "function",
        "function": {
            "name": TOOL_SEARCH_PROXY_NAME,
            "arguments": arguments
        }
    })
}

fn responses_tool_choice_to_chat(tool_choice: &Value, tool_context: &CodexToolContext) -> Value {
    match tool_choice {
        Value::Object(obj) if obj.get("type").and_then(|v| v.as_str()) == Some("function") => {
            let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let namespace = obj.get("namespace").and_then(|v| v.as_str());
            let chat_name = tool_context.chat_name_for_response_function(name, namespace);
            json!({
                "type": "function",
                "function": {
                    "name": chat_name
                }
            })
        }
        Value::Object(obj) if obj.get("type").and_then(|v| v.as_str()) == Some("tool_search") => {
            json!({
                "type": "function",
                "function": {
                    "name": TOOL_SEARCH_PROXY_NAME
                }
            })
        }
        Value::Object(obj) if obj.get("type").and_then(|v| v.as_str()) == Some("custom") => {
            let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");
            json!({
                "type": "function",
                "function": {
                    "name": name
                }
            })
        }
        _ => tool_choice.clone(),
    }
}

/// Convert a non-streaming Chat Completions response into a Responses response.
#[allow(dead_code)]
pub fn chat_completion_to_response(body: Value) -> Result<Value, ProxyError> {
    chat_completion_to_response_with_context(body, &CodexToolContext::default())
}

/// Convert a non-streaming Chat Completions response into a Responses response,
/// restoring Codex-specific tool names using the original Responses request.
pub(crate) fn chat_completion_to_response_with_context(
    body: Value,
    tool_context: &CodexToolContext,
) -> Result<Value, ProxyError> {
    let choices = body
        .get("choices")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ProxyError::TransformError("No choices in chat response".to_string()))?;
    let choice = choices
        .first()
        .ok_or_else(|| ProxyError::TransformError("Empty choices in chat response".to_string()))?;
    let message = choice
        .get("message")
        .ok_or_else(|| ProxyError::TransformError("No message in chat choice".to_string()))?;

    let response_id = response_id_from_chat_id(body.get("id").and_then(|v| v.as_str()));
    let model = body.get("model").and_then(|v| v.as_str()).unwrap_or("");
    let created_at = body.get("created").and_then(|v| v.as_u64()).unwrap_or(0);
    let finish_reason = choice.get("finish_reason").and_then(|v| v.as_str());

    let reasoning = chat_reasoning_text(message);
    let mut output = Vec::new();
    if let Some(reasoning_item) =
        chat_reasoning_to_response_output_item(reasoning.as_deref(), &response_id)
    {
        output.push(reasoning_item);
    }
    if let Some(message_item) = chat_message_to_response_output_item(message, &response_id) {
        output.push(message_item);
    }
    let tool_calls =
        chat_tool_calls_to_response_output_items(message, reasoning.as_deref(), tool_context);

    // When tool calls were dropped and not a single tool call remains in the end, Codex receives
    // a turn with "status=completed but no tool call in output", and the agent loop inevitably
    // ends silently (#4341). Report the error truthfully at this point instead of falsely
    // reporting success. As long as any legal tool call remains, Codex continues anyway, the
    // criterion does not hold, and behavior is unchanged.
    //
    // 🔴 Consistent with the streaming branch, only applies to turns that would otherwise be
    // `completed`: `finish_reason=length` is truncation, and a tool call missing its name is a
    // consequence of the truncation rather than upstream sending malformed data; reporting it as
    // tool_call_dropped would give a wrong attribution.
    if response_status_from_finish_reason(finish_reason) == "completed"
        && tool_calls.dropped > 0
        && tool_calls.items.is_empty()
    {
        return Err(ProxyError::TransformError(format!(
            "Upstream returned {} tool call(s) without a function name, \
             leaving no usable tool call in this turn",
            tool_calls.dropped
        )));
    }
    output.extend(tool_calls.items);

    let mut response = json!({
        "id": response_id,
        "object": "response",
        "created_at": created_at,
        "status": response_status_from_finish_reason(finish_reason),
        "model": model,
        "output": output,
        "usage": chat_usage_to_responses_usage(body.get("usage"))
    });

    if finish_reason == Some("length") {
        response["incomplete_details"] = json!({ "reason": "max_output_tokens" });
    }

    Ok(response)
}

fn chat_reasoning_to_response_output_item(
    reasoning: Option<&str>,
    response_id: &str,
) -> Option<Value> {
    let reasoning = reasoning?;
    if reasoning.is_empty() {
        return None;
    }

    Some(json!({
        "id": format!("rs_{response_id}"),
        "type": "reasoning",
        "summary": [{
            "type": "summary_text",
            "text": reasoning
        }]
    }))
}

fn chat_reasoning_text(message: &Value) -> Option<String> {
    if let Some(reasoning) = extract_reasoning_field_text(message) {
        return Some(reasoning);
    }

    if let Some(content) = message.get("content").and_then(|v| v.as_str()) {
        if let Some((reasoning, _answer)) = split_leading_think_block(content) {
            if !reasoning.is_empty() {
                return Some(reasoning);
            }
        }
    }

    None
}

fn chat_message_to_response_output_item(message: &Value, response_id: &str) -> Option<Value> {
    let mut content = Vec::new();

    if let Some(text) = message.get("content").and_then(|v| v.as_str()) {
        let text = split_leading_think_block(text)
            .map(|(_reasoning, answer)| answer)
            .unwrap_or_else(|| text.to_string());
        if !text.is_empty() {
            content.push(json!({
                "type": "output_text",
                "text": text,
                "annotations": []
            }));
        }
    } else if let Some(parts) = message.get("content").and_then(|v| v.as_array()) {
        for part in parts {
            let part_type = part.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match part_type {
                "text" | "output_text" => {
                    if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                        if !text.is_empty() {
                            content.push(json!({
                                "type": "output_text",
                                "text": text,
                                "annotations": []
                            }));
                        }
                    }
                }
                "refusal" => {
                    if let Some(text) = part.get("refusal").and_then(|v| v.as_str()) {
                        if !text.is_empty() {
                            content.push(json!({
                                "type": "refusal",
                                "refusal": text
                            }));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(refusal) = message.get("refusal").and_then(|v| v.as_str()) {
        if !refusal.is_empty() {
            content.push(json!({
                "type": "refusal",
                "refusal": refusal
            }));
        }
    }

    if content.is_empty() {
        return None;
    }

    Some(json!({
        "id": format!("{response_id}_msg"),
        "type": "message",
        "status": "completed",
        "role": "assistant",
        "content": content
    }))
}

/// Result of non-streaming tool call conversion. `dropped` records the number of entries dropped
/// for lacking a legal function name, so the caller can judge whether this turn can no longer let
/// Codex continue (see #4341).
struct ChatToolCallItems {
    items: Vec<Value>,
    dropped: usize,
}

fn chat_tool_calls_to_response_output_items(
    message: &Value,
    reasoning: Option<&str>,
    tool_context: &CodexToolContext,
) -> ChatToolCallItems {
    let mut output = Vec::new();
    let mut dropped = 0usize;

    if let Some(tool_calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
        for (index, tool_call) in tool_calls.iter().enumerate() {
            // Skip tool calls with missing function names (defensive: some models
            // may generate tool calls without providing a valid name)
            let function = tool_call.get("function").unwrap_or(&Value::Null);
            let name = function.get("name").and_then(|v| v.as_str()).unwrap_or("");
            // A whitespace-only name likewise matches no published tool and is treated the same
            // as an empty name.
            if name.trim().is_empty() {
                dropped += 1;
                // Log only structural information, not the arguments content (may contain user
                // code).
                let call_id_empty = tool_call
                    .get("id")
                    .and_then(|v| v.as_str())
                    .is_none_or(str::is_empty);
                let args_bytes = function
                    .get("arguments")
                    .and_then(|v| v.as_str())
                    .map(str::len)
                    .unwrap_or(0);
                log::warn!(
                    "[Codex] dropped tool call: index={index} call_id_empty={call_id_empty} \
                     args_bytes={args_bytes} tools_total={}",
                    tool_calls.len()
                );
                continue;
            }
            output.push(chat_tool_call_to_response_item(
                tool_call,
                index,
                reasoning,
                tool_context,
            ));
        }
    } else if let Some(function_call) = message.get("function_call") {
        match chat_legacy_function_call_to_response_item(function_call, reasoning, tool_context) {
            Some(item) => output.push(item),
            None => dropped += 1,
        }
    }

    ChatToolCallItems {
        items: output,
        dropped,
    }
}

fn chat_tool_call_to_response_item(
    tool_call: &Value,
    index: usize,
    reasoning: Option<&str>,
    tool_context: &CodexToolContext,
) -> Value {
    let call_id = tool_call
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("call_{index}"));
    let function = tool_call.get("function").unwrap_or(&Value::Null);
    let name = function.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let arguments = canonicalize_tool_arguments(function.get("arguments"));

    let item_id = response_tool_call_item_id_from_chat_name(&call_id, name, tool_context);
    response_tool_call_item_from_chat_name(
        &item_id,
        "completed",
        &call_id,
        name,
        &arguments,
        reasoning,
        tool_context,
    )
}

fn chat_legacy_function_call_to_response_item(
    function_call: &Value,
    reasoning: Option<&str>,
    tool_context: &CodexToolContext,
) -> Option<Value> {
    let call_id = function_call
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .unwrap_or("call_0");
    let name = function_call
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    // Skip legacy function calls with missing names (defensive: some models may generate
    // function_call without providing a valid name). A whitespace-only name likewise matches no
    // published tool and is treated the same as an empty name.
    if name.trim().is_empty() {
        // Log only structural information, not the arguments content (may contain user code).
        let args_bytes = function_call
            .get("arguments")
            .and_then(|v| v.as_str())
            .map(str::len)
            .unwrap_or(0);
        log::warn!(
            "[Codex] dropped legacy function_call: call_id={call_id} args_bytes={args_bytes}"
        );
        return None;
    }

    let arguments = canonicalize_tool_arguments(function_call.get("arguments"));

    let item_id = response_tool_call_item_id_from_chat_name(call_id, name, tool_context);
    Some(response_tool_call_item_from_chat_name(
        &item_id,
        "completed",
        call_id,
        name,
        &arguments,
        reasoning,
        tool_context,
    ))
}

pub(crate) fn response_tool_call_item_id_from_chat_name(
    call_id: &str,
    chat_name: &str,
    tool_context: &CodexToolContext,
) -> String {
    if tool_context.is_custom_tool_chat_name(chat_name) {
        format!("ctc_{call_id}")
    } else {
        format!("fc_{call_id}")
    }
}

pub(crate) fn response_tool_call_item_from_chat_name(
    item_id: &str,
    status: &str,
    call_id: &str,
    chat_name: &str,
    arguments: &str,
    reasoning: Option<&str>,
    tool_context: &CodexToolContext,
) -> Value {
    match tool_context.lookup_chat_name(chat_name) {
        Some(spec) if spec.kind == CodexToolKind::ToolSearch => {
            response_tool_search_call_item(call_id, status, arguments, reasoning)
        }
        Some(spec) if spec.kind == CodexToolKind::Custom => response_custom_tool_call_item(
            item_id, status, call_id, &spec.name, arguments, reasoning,
        ),
        Some(spec) => response_function_call_item_with_namespace(
            item_id,
            status,
            call_id,
            &spec.name,
            spec.namespace.as_deref(),
            arguments,
            reasoning,
        ),
        None => {
            response_function_call_item(item_id, status, call_id, chat_name, arguments, reasoning)
        }
    }
}

fn response_tool_search_call_item(
    call_id: &str,
    status: &str,
    arguments: &str,
    reasoning: Option<&str>,
) -> Value {
    let parsed_arguments = parse_tool_arguments_object(arguments);
    let mut item = json!({
        "type": "tool_search_call",
        "call_id": call_id,
        "status": status,
        "execution": "client",
        "arguments": parsed_arguments
    });
    super::codex_chat_common::attach_optional_reasoning_content_field(&mut item, reasoning);
    item
}

fn response_custom_tool_call_item(
    item_id: &str,
    status: &str,
    call_id: &str,
    name: &str,
    arguments: &str,
    reasoning: Option<&str>,
) -> Value {
    let input = custom_tool_input_from_chat_arguments(arguments);
    let mut item = json!({
        "id": item_id,
        "type": "custom_tool_call",
        "status": status,
        "call_id": call_id,
        "name": name,
        "input": input
    });
    super::codex_chat_common::attach_optional_reasoning_content_field(&mut item, reasoning);
    item
}

fn parse_tool_arguments_object(arguments: &str) -> Value {
    if arguments.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str::<Value>(arguments)
        .ok()
        .filter(|value| value.is_object())
        .unwrap_or_else(|| json!({ "query": arguments }))
}

pub(crate) fn custom_tool_input_from_chat_arguments(arguments: &str) -> String {
    if arguments.trim().is_empty() {
        return String::new();
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(Value::Object(obj)) => obj
            .get(CUSTOM_TOOL_INPUT_FIELD)
            .and_then(|value| value.as_str())
            .unwrap_or(arguments)
            .to_string(),
        _ => arguments.to_string(),
    }
}

pub(crate) fn chat_usage_to_responses_usage(usage: Option<&Value>) -> Value {
    let Some(usage) = usage.filter(|value| value.is_object() && !value.is_null()) else {
        return json!({
            "input_tokens": 0,
            "input_tokens_details": { "cached_tokens": 0 },
            "output_tokens": 0,
            "total_tokens": 0,
            "output_tokens_details": { "reasoning_tokens": 0 }
        });
    };

    let input_tokens = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output_tokens = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let total_tokens = usage
        .get("total_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(input_tokens + output_tokens);

    let mut result = json!({
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "total_tokens": total_tokens
    });

    // Each link requires "present and non-zero": an explicit 0 is treated as not reported and the
    // search continues (#8041: some relays hardcode the earlier fields to a stub 0, and the real
    // value is only in a lower-priority field). Official endpoints with the same non-zero value
    // are unaffected; on a real 0 all candidates are 0/missing, so the result is unchanged.
    fn provided_nonzero(value: Option<&Value>) -> Option<u64> {
        value.and_then(Value::as_u64).filter(|tokens| *tokens > 0)
    }
    let direct_cache_read = provided_nonzero(usage.get("cache_read_input_tokens"));
    let cached = direct_cache_read
        .or_else(|| provided_nonzero(usage.pointer("/prompt_tokens_details/cached_tokens")))
        .or_else(|| provided_nonzero(usage.pointer("/input_tokens_details/cached_tokens")))
        // DeepSeek Chat's documented cache hit field (corresponding to the handling in
        // usage/parser.rs), the last fallback. The official endpoint currently mirrors the same
        // value into the undocumented prompt_tokens_details.cached_tokens (the standard field
        // above already matches), so this fallback only takes effect when upstream sends only the
        // documented field without the mirror (as some relays do), and it also guards against the
        // undocumented mirror disappearing in the future; when upstream sends any standard field,
        // behavior is completely unchanged.
        .or_else(|| provided_nonzero(usage.get("prompt_cache_hit_tokens")))
        .unwrap_or(0);
    let cache_write = usage
        .pointer("/prompt_tokens_details/cache_write_tokens")
        .or_else(|| usage.pointer("/input_tokens_details/cache_write_tokens"))
        .and_then(|v| v.as_u64())
        .or_else(|| {
            usage
                .get("cache_creation_input_tokens")
                .and_then(|v| v.as_u64())
        })
        .unwrap_or(0);
    if cached > 0 || cache_write > 0 {
        result["input_tokens_details"] = json!({
            "cached_tokens": cached,
            "cache_write_tokens": cache_write
        });
    } else {
        result["input_tokens_details"] = json!({ "cached_tokens": 0 });
    }

    if let Some(details) = usage
        .get("completion_tokens_details")
        .filter(|v| v.is_object())
    {
        let mut details = details.clone();
        if details.get("reasoning_tokens").is_none() {
            details["reasoning_tokens"] = json!(0);
        }
        result["output_tokens_details"] = details;
    } else {
        result["output_tokens_details"] = json!({ "reasoning_tokens": 0 });
    }

    if let Some(cache_read) = direct_cache_read {
        result["cache_read_input_tokens"] = json!(cache_read);
    }
    if cache_write > 0 {
        result["cache_creation_input_tokens"] = json!(cache_write);
    }

    result
}

pub(crate) fn response_id_from_chat_id(id: Option<&str>) -> String {
    let id = id.unwrap_or("ccswitch");
    if id.starts_with("resp_") {
        id.to_string()
    } else {
        format!("resp_{id}")
    }
}

pub(crate) fn response_status_from_finish_reason(finish_reason: Option<&str>) -> &'static str {
    match finish_reason {
        Some("length") => "incomplete",
        _ => "completed",
    }
}

/// Normalize the error body of a Chat Completions upstream into an OpenAI Responses API style
/// error object.
///
/// Handles three kinds of input:
/// 1. Standard OpenAI form `{"error": {"message": "...", "type": "...", "code": ...}}`
/// 2. Non-standard forms such as MiniMax (e.g. `{"base_resp": {"status_code": 2013, "status_msg":
///    "..."}}`)
/// 3. Minimal errors with only `message` / `detail` / a bare string at the top level
///
/// The output is unified as `{"error": {"message", "type", "code", "param"}}`, consistent with
/// OpenAI Responses API error responses; the Codex client's error handling only recognizes this
/// shape.
pub fn chat_error_to_response_error(body: Option<&Value>) -> Value {
    let Some(value) = body else {
        return json!({
            "error": {
                "message": "Upstream returned an empty error response",
                "type": "upstream_error",
                "code": serde_json::Value::Null,
                "param": serde_json::Value::Null,
            }
        });
    };

    if let Some(text) = value.as_str() {
        return json!({
            "error": {
                "message": text,
                "type": "upstream_error",
                "code": serde_json::Value::Null,
                "param": serde_json::Value::Null,
            }
        });
    }

    let source = value.get("error").unwrap_or(value);

    let message = source
        .get("message")
        .or_else(|| source.get("detail"))
        .or_else(|| source.get("status_msg"))
        .or_else(|| source.pointer("/base_resp/status_msg"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .or_else(|| source.as_str().map(ToString::to_string))
        .unwrap_or_else(|| {
            // If no text can be extracted from the fields, serialize the whole JSON back, to help
            // the user troubleshoot.
            serde_json::to_string(source).unwrap_or_else(|_| "Upstream error".to_string())
        });

    let error_type = source
        .get("type")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| "upstream_error".to_string());

    let code = source
        .get("code")
        .cloned()
        .or_else(|| source.pointer("/base_resp/status_code").cloned())
        .unwrap_or(serde_json::Value::Null);

    let param = source
        .get("param")
        .cloned()
        .unwrap_or(serde_json::Value::Null);

    json!({
        "error": {
            "message": message,
            "type": error_type,
            "code": code,
            "param": param,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    fn large_test_image_data_url() -> String {
        let bytes = b"CC_SWITCH_TOOL_MEDIA_SENTINEL".repeat(400);
        format!("data:image/png;base64,{}", STANDARD.encode(bytes))
    }

    fn message_roles(result: &Value) -> Vec<&str> {
        result["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|message| message.get("role").and_then(Value::as_str))
            .collect()
    }

    fn test_function_call(call_id: &str) -> Value {
        json!({
            "type": "function_call",
            "call_id": call_id,
            "name": "view_image",
            "arguments": "{}"
        })
    }

    fn test_function_output(call_id: &str, output: Value) -> Value {
        json!({
            "type": "function_call_output",
            "call_id": call_id,
            "output": output
        })
    }

    fn convert_test_input(items: Vec<Value>) -> Value {
        responses_to_chat_completions(json!({
            "model": "kimi-k3",
            "input": items
        }))
        .unwrap()
    }

    fn result_messages(result: &Value) -> &[Value] {
        result["messages"].as_array().unwrap()
    }

    /// Regression: a tool result with no paired function_call and an empty call_id (this is the
    /// shape of the create_thread receipt injected when Codex desktop creates a new session) must
    /// not be serialized as role=tool, otherwise strict upstreams reject the whole request with
    /// 400 "Messages with role 'tool' must be a response to a preceding message with
    /// 'tool_calls'".
    #[test]
    fn responses_request_to_chat_rewrites_orphan_tool_output_without_call_id() {
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            json!({"type": "function_call_output", "output": "delegation-result"}),
        ]);

        assert!(
            result_messages(&result)
                .iter()
                .all(|message| message.get("role").and_then(Value::as_str) != Some("tool")),
            "orphan tool output must not stay as role=tool: {result}"
        );
        let last = result_messages(&result).last().unwrap();
        assert_eq!(last["role"], "user");
        let content = last["content"].as_str().unwrap_or_default();
        assert!(
            content.contains("delegation-result"),
            "content lost: {content}"
        );
    }

    /// Regression: an orphan result with a non-empty call_id but no corresponding tool_call must
    /// also be downgraded to a user message.
    #[test]
    fn responses_request_to_chat_rewrites_orphan_tool_output_with_unknown_call_id() {
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            json!({"type": "function_call_output", "call_id": "call_missing", "output": "stale-result"}),
        ]);

        assert!(result_messages(&result)
            .iter()
            .all(|message| message.get("role").and_then(Value::as_str) != Some("tool")));
        let last = result_messages(&result).last().unwrap();
        assert_eq!(last["role"], "user");
        assert!(last["content"]
            .as_str()
            .unwrap_or_default()
            .contains("stale-result"));
        assert!(last["content"]
            .as_str()
            .unwrap_or_default()
            .contains("call_missing"));
    }

    /// Normal pairing is unaffected: function_call -> function_call_output must stay role=tool.
    #[test]
    fn responses_request_to_chat_keeps_paired_tool_output() {
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            test_function_call("call_pair_1"),
            test_function_output("call_pair_1", json!("tool-result")),
        ]);

        let messages = result_messages(&result);
        let tool_message = messages
            .iter()
            .find(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
            .expect("paired output must stay as role=tool");
        assert_eq!(tool_message["tool_call_id"], "call_pair_1");
        assert_eq!(tool_message["content"], "tool-result");
    }

    /// Parallel tool calls feed back only some results: the paired one stays role=tool, extra
    /// results with no pairing record are downgraded to user, and the whole is still a legal
    /// sequence.
    #[test]
    fn responses_request_to_chat_rewrites_extra_tool_output_without_call() {
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            test_function_call("call_a"),
            test_function_output("call_a", json!("ok-a")),
            test_function_output("call_b", json!("orphan-b")),
        ]);

        let messages = result_messages(&result);
        let tools: Vec<&Value> = messages
            .iter()
            .filter(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
            .collect();
        assert_eq!(
            tools.len(),
            1,
            "only the paired output stays as tool: {result}"
        );
        assert_eq!(tools[0]["tool_call_id"], "call_a");
        assert!(messages.iter().any(|message| {
            message.get("role").and_then(Value::as_str) == Some("user")
                && message
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|content| content.contains("orphan-b"))
        }));
    }

    /// Reproduce the first-turn history of a new Codex desktop session: the isolated create_thread
    /// receipt appears after the user environment message, with no function_call at all.
    #[test]
    fn responses_request_to_chat_rewrites_desktop_delegation_receipt() {
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "environment-context"}]}),
            json!({
                "type": "function_call_output",
                "name": "create_thread",
                "namespace": "codex_app",
                "call_id": null,
                "output": "<codex_delegation>...</codex_delegation>"
            }),
        ]);

        let messages = result_messages(&result);
        assert!(
            messages
                .iter()
                .all(|message| message.get("role").and_then(Value::as_str) != Some("tool")),
            "desktop receipt must not surface as role=tool: {result}"
        );
        assert!(messages.iter().any(|message| {
            message
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|content| content.contains("codex_delegation"))
        }));
    }

    /// P2 regression: media in orphan tool results must not degrade into base64 plain text. Images
    /// must reuse the extraction logic of the paired path and be output as content parts of the
    /// same user message; otherwise the model cannot see the image, and base64 would instantly
    /// blow up the context and cost.
    #[test]
    fn responses_request_to_chat_orphan_tool_output_keeps_media_parts() {
        let data_url = large_test_image_data_url();
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            test_function_output(
                "",
                json!([
                    {"type": "input_text", "text": "screenshot follows"},
                    {"type": "input_image", "image_url": data_url.clone()}
                ]),
            ),
        ]);
        let messages = result_messages(&result);

        assert_eq!(message_roles(&result), vec!["user", "user"]);
        let parts = messages[1]["content"]
            .as_array()
            .expect("orphan media output must use content parts");
        let text = parts[0]["text"].as_str().unwrap();
        assert!(text.starts_with(ORPHAN_TOOL_OUTPUT_MARKER), "{text}");
        assert!(text.contains("screenshot follows"), "{text}");
        assert!(
            !text.contains(&data_url),
            "base64 image must not stay in the text body: {text}"
        );
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], data_url);
    }

    /// P3 regression: an orphan result in the middle of parallel tool results must be stashed
    /// first and downgraded at the turn boundary. Emitting immediately would form `tool, user,
    /// tool`, where the latter tool is separated by a user message, and strict upstreams would
    /// still reject it with "tool must follow tool_calls".
    #[test]
    fn responses_request_to_chat_defers_orphan_between_parallel_tool_outputs() {
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            test_function_call("call_a"),
            test_function_call("call_b"),
            test_function_output("call_a", json!("ok-a")),
            test_function_output("call_orphan", json!("orphan-in-middle")),
            test_function_output("call_b", json!("ok-b")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec!["user", "assistant", "tool", "tool", "user"]
        );
        assert_eq!(messages[2]["tool_call_id"], "call_a");
        assert_eq!(messages[3]["tool_call_id"], "call_b");
        assert!(messages[4]["content"]
            .as_str()
            .unwrap()
            .contains("orphan-in-middle"));
    }

    /// P3 regression: reasoning trailing before an orphan result must not be lost. In the sequence
    /// `assistant message, reasoning, orphan, user`, reasoning must still be attached backward to
    /// the previous assistant; clearing the assistant index while emitting the downgraded orphan
    /// would leave the following user boundary with no attachment target.
    #[test]
    fn responses_request_to_chat_keeps_reasoning_before_boundary_orphan() {
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "commentary"}]
            }),
            json!({
                "type": "reasoning",
                "summary": [{"type": "summary_text", "text": "trailing-before-orphan"}]
            }),
            json!({"type": "function_call_output", "output": "orphan-payload"}),
            json!({"role": "user", "content": [{"type": "input_text", "text": "next"}]}),
        ]);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec!["user", "assistant", "user", "user"]
        );
        assert_eq!(messages[1]["reasoning_content"], "trailing-before-orphan");
        assert!(messages[2]["content"]
            .as_str()
            .unwrap()
            .contains("orphan-payload"));
        assert_eq!(messages[3]["content"], "next");
    }

    /// Emitting the downgraded orphan should not change which message reasoning belongs to: in
    /// `assistant message, reasoning, orphan, function_call`, reasoning must still be attached
    /// forward to the new tool-call batch, rather than attached backward early to the old
    /// assistant or swallowed.
    #[test]
    fn responses_request_to_chat_orphan_does_not_divert_forward_reasoning() {
        let result = convert_test_input(vec![
            json!({"role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "commentary"}]
            }),
            json!({
                "type": "reasoning",
                "summary": [{"type": "summary_text", "text": "think-before-call"}]
            }),
            json!({"type": "function_call_output", "output": "orphan-payload"}),
            test_function_call("call_next"),
            test_function_output("call_next", json!("next-result")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec!["user", "assistant", "user", "assistant", "tool"]
        );
        assert_eq!(messages[1].get("reasoning_content"), None);
        assert_eq!(messages[3]["reasoning_content"], "think-before-call");
        assert_eq!(messages[3]["tool_calls"][0]["id"], "call_next");
    }

    #[test]
    fn map_reasoning_effort_handles_ultra_per_mode() {
        // passthrough targets generic upstreams whose enum is unknown: ultra is passed through
        // unchanged like max/xhigh, so an upstream that declares this level receives the user's
        // choice.
        assert_eq!(map_reasoning_effort("ultra", None, None), Some("ultra"));
        // Dedicated modes with a known enum clamp to their highest legal level instead of going
        // to None and being silently dropped.
        assert_eq!(
            map_reasoning_effort("ultra", Some("deepseek"), None),
            Some("max")
        );
        assert_eq!(
            map_reasoning_effort("ultra", Some("low_high"), None),
            Some("high")
        );
        assert_eq!(
            map_reasoning_effort("ultra", Some("openrouter"), None),
            Some("xhigh")
        );
        // Truly unknown values are still dropped, to prevent upstream 400.
        assert_eq!(map_reasoning_effort("turbo", None, None), None);
    }

    #[test]
    fn responses_request_with_stream_injects_include_usage() {
        let input = json!({
            "model": "kimi-k2.6",
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "hi"}]}],
            "stream": true
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert_eq!(result["stream"], true);
        assert_eq!(result["stream_options"]["include_usage"], true);
    }

    #[test]
    fn responses_request_without_stream_omits_stream_options() {
        let input = json!({
            "model": "kimi-k2.6",
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "hi"}]}]
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(result.get("stream_options").is_none());
    }

    #[test]
    fn responses_request_merges_include_usage_into_existing_stream_options() {
        let input = json!({
            "model": "kimi-k2.6",
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "hi"}]}],
            "stream": true,
            "stream_options": {"continuous_usage_stats": true}
        });

        let result = responses_to_chat_completions(input).unwrap();

        // Add include_usage while keeping the client's original stream_options fields.
        assert_eq!(result["stream_options"]["include_usage"], true);
        assert_eq!(result["stream_options"]["continuous_usage_stats"], true);
    }

    #[test]
    fn responses_request_maps_input_file_content_parts() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [{
                "role": "user",
                "content": [
                    {"type": "input_text", "text": "Summarize this."},
                    {
                        "type": "input_file",
                        "file_id": "file_123",
                        "file_url": "https://example.com/spec.pdf",
                        "filename": "spec.pdf"
                    },
                    {
                        "type": "input_audio",
                        "input_audio": {
                            "data": "UklGRg==",
                            "format": "wav"
                        }
                    }
                ]
            }]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let content = result["messages"][0]["content"].as_array().unwrap();

        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "file");
        assert_eq!(content[1]["file"]["file_id"], "file_123");
        assert!(content[1]["file"].get("file_url").is_none());
        assert_eq!(content[1]["file"]["filename"], "spec.pdf");
        assert_eq!(content[2]["type"], "input_audio");
        assert_eq!(content[2]["input_audio"]["format"], "wav");
    }

    #[test]
    fn responses_request_does_not_emit_chat_file_for_url_only_input_file() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [{
                "role": "user",
                "content": [
                    {"type": "input_text", "text": "Summarize this URL file."},
                    {
                        "type": "input_file",
                        "file_url": "https://example.com/spec.pdf"
                    }
                ]
            }]
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert_eq!(result["messages"][0]["content"], "Summarize this URL file.");
    }

    #[test]
    fn responses_request_maps_top_level_input_file_item() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "input_file",
                    "file_id": "file_top",
                    "filename": "top.pdf"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let content = result["messages"][0]["content"].as_array().unwrap();

        assert_eq!(result["messages"][0]["role"], "user");
        assert_eq!(content[0]["type"], "file");
        assert_eq!(content[0]["file"]["file_id"], "file_top");
        assert_eq!(content[0]["file"]["filename"], "top.pdf");
    }

    #[test]
    fn top_level_user_content_part_clears_pending_reasoning() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "reasoning",
                    "summary": [{"text": "stale reasoning"}]
                },
                {
                    "type": "input_text",
                    "text": "Please run the tool."
                },
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "lookup",
                    "arguments": "{}"
                }
            ],
            "tools": [{
                "type": "function",
                "name": "lookup",
                "parameters": {"type": "object"}
            }]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"], "Please run the tool.");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["reasoning_content"], "tool call");
    }

    #[test]
    fn responses_request_to_chat_maps_messages_tools_and_limits() {
        let input = json!({
            "model": "gpt-5.4",
            "instructions": "You are concise.",
            "input": [
                {
                    "role": "user",
                    "content": [
                        {"type": "input_text", "text": "Weather?"},
                        {"type": "input_image", "image_url": "data:image/png;base64,abc"},
                        {"type": "input_text", "text": "Use Celsius."}
                    ]
                },
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "get_weather",
                    "arguments": "{\"city\":\"Tokyo\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "Sunny"
                }
            ],
            "tools": [{
                "type": "function",
                "name": "get_weather",
                "description": "Get weather",
                "parameters": {"type": "object"},
                "strict": true
            }],
            "tool_choice": {"type": "function", "name": "get_weather"},
            "max_output_tokens": 100,
            "reasoning": {"effort": "high"},
            "stream": true
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert_eq!(result["model"], "gpt-5.4");
        assert_eq!(result["messages"][0]["role"], "system");
        assert_eq!(result["messages"][1]["role"], "user");
        assert_eq!(result["messages"][1]["content"][0]["type"], "text");
        assert_eq!(result["messages"][1]["content"][1]["type"], "image_url");
        assert_eq!(result["messages"][1]["content"][2]["type"], "text");
        assert_eq!(result["messages"][1]["content"][2]["text"], "Use Celsius.");
        assert_eq!(result["messages"][2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(result["messages"][3]["role"], "tool");
        assert_eq!(result["tools"][0]["function"]["name"], "get_weather");
        assert_eq!(result["tools"][0]["function"]["strict"], true);
        assert_eq!(result["tool_choice"]["function"]["name"], "get_weather");
        assert_eq!(result["max_tokens"], 100);
        assert_eq!(result["reasoning_effort"], "high");
    }

    #[test]
    fn responses_request_to_chat_omits_missing_tool_description() {
        // A missing description must be omitted, not serialized as null —
        // strict OpenAI-compatible upstreams reject the whole request on a
        // null value (400 "expected string, received null").
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {"role": "user", "content": [{"type": "input_text", "text": "hi"}]}
            ],
            "tools": [
                {"type": "function", "name": "no_desc", "parameters": {"type": "object"}},
                {"type": "function", "name": "with_desc", "description": "Has one", "parameters": {"type": "object"}}
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let tools = result["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert!(tools[0]["function"].get("description").is_none());
        assert_eq!(tools[1]["function"]["description"], "Has one");
    }

    #[test]
    fn responses_request_to_chat_defaults_null_tool_parameters() {
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "function",
                "name": "codex_app__automation_update",
                "description": "Update an automation.",
                "parameters": null
            }],
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert_eq!(
            result["tools"][0]["function"]["parameters"],
            json!({"type": "object", "properties": {}})
        );
    }

    #[test]
    fn responses_request_to_chat_defaults_nested_null_tool_parameters() {
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "function",
                "function": {
                    "name": "codex_app__automation_update",
                    "description": "Update an automation.",
                    "parameters": null
                }
            }],
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert_eq!(
            result["tools"][0]["function"]["parameters"],
            json!({"type": "object", "properties": {}})
        );
    }

    #[test]
    fn responses_request_to_chat_defaults_nested_missing_tool_parameters() {
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "function",
                "function": {
                    "name": "codex_app__automation_update",
                    "description": "Update an automation."
                }
            }],
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert_eq!(
            result["tools"][0]["function"]["parameters"],
            json!({"type": "object", "properties": {}})
        );
    }

    #[test]
    fn responses_request_to_chat_normalizes_explicit_null_tool_parameter_type() {
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "function",
                "name": "search",
                "parameters": {
                    "type": null,
                    "properties": {
                        "query": {"type": "string"}
                    },
                    "required": ["query"]
                }
            }],
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();
        let parameters = &result["tools"][0]["function"]["parameters"];

        assert_eq!(parameters["type"], "object");
        assert_eq!(parameters["properties"]["query"]["type"], "string");
        assert_eq!(parameters["required"], json!(["query"]));
    }

    #[test]
    fn responses_request_to_chat_defaults_top_level_one_of_tool_parameters_to_object() {
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "function",
                "name": "lookup",
                "parameters": {
                    "oneOf": [
                        {
                            "type": "object",
                            "properties": {"id": {"type": "string"}}
                        },
                        {
                            "type": "object",
                            "properties": {"slug": {"type": "string"}}
                        }
                    ]
                }
            }],
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();
        let parameters = &result["tools"][0]["function"]["parameters"];

        assert_eq!(parameters["type"], "object");
        assert_eq!(
            parameters["oneOf"],
            json!([
                {
                    "type": "object",
                    "properties": {"id": {"type": "string"}}
                },
                {
                    "type": "object",
                    "properties": {"slug": {"type": "string"}}
                }
            ])
        );
    }

    #[test]
    fn responses_request_to_chat_exposes_tool_search_and_loaded_namespace_tools() {
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{"type": "tool_search"}],
            "input": [
                {
                    "type": "tool_search_call",
                    "call_id": "call_tool_search_1",
                    "status": "completed",
                    "execution": "client",
                    "arguments": {"query": "Gmail search emails", "limit": 5}
                },
                {
                    "type": "tool_search_output",
                    "call_id": "call_tool_search_1",
                    "status": "completed",
                    "execution": "client",
                    "tools": [{
                        "type": "namespace",
                        "name": "mcp__codex_apps__gmail",
                        "description": "Find and reference emails from your inbox.",
                        "tools": [{
                            "type": "function",
                            "name": "_search_emails",
                            "description": "Search Gmail for emails matching a query.",
                            "strict": false,
                            "parameters": {
                                "type": "object",
                                "properties": {
                                    "query": {"type": "string"},
                                    "max_results": {"type": "integer"}
                                },
                                "required": ["query"]
                            }
                        }]
                    }]
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": "Search unread inbox mail."
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let tools = result["tools"].as_array().unwrap();
        let tool_names = tools
            .iter()
            .filter_map(|tool| tool.pointer("/function/name").and_then(|v| v.as_str()))
            .collect::<Vec<_>>();

        assert!(tool_names.contains(&"tool_search"));
        assert!(tool_names.contains(&"mcp__codex_apps__gmail___search_emails"));
        assert_eq!(
            result["messages"][0]["tool_calls"][0]["function"]["name"],
            "tool_search"
        );
        assert_eq!(result["messages"][1]["role"], "tool");
        assert_eq!(result["messages"][1]["tool_call_id"], "call_tool_search_1");
        assert!(result["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("mcp__codex_apps__gmail"));
    }

    #[test]
    fn responses_request_to_chat_maps_custom_tool_and_choice() {
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "custom",
                "name": "apply_patch",
                "description": "Apply a patch to files."
            }],
            "tool_choice": {"type": "custom", "name": "apply_patch"},
            "input": [{
                "type": "custom_tool_call",
                "id": "ctc_1",
                "call_id": "call_patch",
                "name": "apply_patch",
                "input": "*** Begin Patch\n*** End Patch"
            }]
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert_eq!(result["tools"][0]["function"]["name"], "apply_patch");
        assert_eq!(
            result["tools"][0]["function"]["parameters"]["required"][0],
            "input"
        );
        assert_eq!(result["tool_choice"]["function"]["name"], "apply_patch");
        assert_eq!(
            result["messages"][0]["tool_calls"][0]["function"]["arguments"],
            r#"{"input":"*** Begin Patch\n*** End Patch"}"#
        );
    }

    #[test]
    fn responses_request_to_chat_preserves_custom_tool_metadata_in_description() {
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "custom",
                "name": "apply_patch",
                "description": "Use the `apply_patch` tool to edit files. This is a FREEFORM tool, so do not wrap the patch in JSON.",
                "format": {
                    "type": "grammar",
                    "syntax": "lark",
                    "definition": "start: begin_patch hunk+ end_patch"
                }
            }]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let description = result["tools"][0]["function"]["description"]
            .as_str()
            .unwrap();

        assert!(description.starts_with("Original tool definition:"));
        assert!(!description.contains("Original Codex tool definition"));
        assert!(description.contains("\"type\":\"custom\""));
        assert!(description.contains("\"format\":"));
        assert!(description.contains("\"syntax\":\"lark\""));
    }

    #[test]
    fn responses_request_to_chat_uses_provider_reasoning_effort_for_deepseek_model() {
        let input = json!({
            "model": "deepseek-v4-pro",
            "input": "hello",
            "reasoning": {"effort": "xhigh"}
        });
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(true),
            supports_effort: Some(true),
            thinking_param: Some("thinking".to_string()),
            effort_param: Some("reasoning_effort".to_string()),
            effort_value_mode: Some("deepseek".to_string()),
            output_format: Some("reasoning_content".to_string()),
            effort_levels: None,
        };

        let result = responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();

        assert_eq!(result["thinking"]["type"], "enabled");
        assert_eq!(result["reasoning_effort"], "max");
    }

    #[test]
    fn chat_usage_to_responses_usage_maps_deepseek_cache_hit_tokens() {
        // DeepSeek Chat's documented cache hit field must also go into the Responses
        // input_tokens_details (related to issue #6073): when upstream sends only this field and
        // does not mirror prompt_tokens_details.cached_tokens (as some relays do), without this
        // fallback cached_tokens in the response.completed synthesized in route mode is 0, and
        // neither the Codex session records nor the local logs get the cache hit.
        let usage = json!({
            "prompt_tokens": 1000,
            "completion_tokens": 100,
            "total_tokens": 1100,
            "prompt_cache_hit_tokens": 600,
            "prompt_cache_miss_tokens": 400
        });

        let result = chat_usage_to_responses_usage(Some(&usage));
        assert_eq!(result["input_tokens"], 1000);
        assert_eq!(result["output_tokens"], 100);
        assert_eq!(result["input_tokens_details"]["cached_tokens"], 600);
        assert_eq!(result["input_tokens_details"]["cache_write_tokens"], 0);
    }

    #[test]
    fn chat_usage_to_responses_usage_stub_zero_cache_read_falls_through_to_deepseek_hit_tokens() {
        // Payload from the #8041 reporter: a stub 0 must not short-circuit the candidate chain.
        // After response.completed is synthesized, from_codex_response_auto can only see this
        // rebuilt object, so the real value must survive to the database / billing via
        // input_tokens_details.cached_tokens (in the Responses shape input_tokens stays the total
        // including cache, and cache hits go into details).
        let usage = json!({
            "prompt_tokens": 6650,
            "completion_tokens": 16,
            "total_tokens": 6666,
            "cache_read_input_tokens": 0,
            "prompt_cache_hit_tokens": 6400
        });

        let result = chat_usage_to_responses_usage(Some(&usage));
        assert_eq!(result["input_tokens"], 6650);
        assert_eq!(result["input_tokens_details"]["cached_tokens"], 6400);
    }

    #[test]
    fn responses_request_to_chat_maps_openrouter_to_native_reasoning_object() {
        // OpenRouter platform shape: native reasoning:{effort} object + "openrouter" value
        // mapping (consistent with the config inferred by infer_aggregator_platform_config).
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(false),
            supports_effort: Some(true),
            thinking_param: Some("none".to_string()),
            effort_param: Some("reasoning.effort".to_string()),
            effort_value_mode: Some("openrouter".to_string()),
            output_format: Some("auto".to_string()),
            effort_levels: None,
        };

        // max is not in the OpenRouter enum (see openclaw#77350); it must be clamped to xhigh,
        // and written into the native reasoning object, not the top-level reasoning_effort alias.
        let input = json!({
            "model": "deepseek/deepseek-chat-v3.1",
            "input": "hello",
            "reasoning": {"effort": "max"}
        });
        let result = responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();

        assert_eq!(result["reasoning"]["effort"], "xhigh");
        assert!(result.get("reasoning_effort").is_none());
        // thinking_param=none: even if supports_effort makes supports_thinking true, write no
        // thinking field (OpenRouter does not recognize thinking:{type}).
        assert!(result.get("thinking").is_none());

        // Legal levels are passed through unchanged.
        let input_high = json!({
            "model": "deepseek/deepseek-chat-v3.1",
            "input": "hello",
            "reasoning": {"effort": "high"}
        });
        let result_high =
            responses_to_chat_completions_with_reasoning(input_high, Some(&config)).unwrap();
        assert_eq!(result_high["reasoning"]["effort"], "high");
        assert!(result_high.get("reasoning_effort").is_none());
    }

    #[test]
    fn responses_request_to_chat_passes_explicit_none_through_for_openrouter() {
        // OpenRouter's native reasoning object supports explicit off: effort=none should be
        // faithfully forwarded as {"reasoning":{"effort":"none"}} rather than swallowed;
        // otherwise models that think by default cannot be turned off, causing behavior and cost
        // deviations.
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(false),
            supports_effort: Some(true),
            thinking_param: Some("none".to_string()),
            effort_param: Some("reasoning.effort".to_string()),
            effort_value_mode: Some("openrouter".to_string()),
            output_format: Some("auto".to_string()),
            effort_levels: None,
        };

        let input = json!({
            "model": "openai/gpt-5",
            "input": "hello",
            "reasoning": {"effort": "none"}
        });
        let result = responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();

        assert_eq!(result["reasoning"]["effort"], "none");
        // none is not a legal enum value of OpenAI's top-level reasoning_effort, so write no
        // top-level alias; write no thinking either.
        assert!(result.get("reasoning_effort").is_none());
        assert!(result.get("thinking").is_none());
    }

    #[test]
    fn responses_request_to_chat_drops_explicit_none_for_top_level_effort_provider() {
        // Contrast: platforms with a top-level reasoning_effort (DeepSeek/OpenAI style) do not
        // have none in their effort enum, so an explicit none must not be passed through as
        // reasoning_effort:"none" (upstream would reject it); only the thinking-off path is
        // taken. Pins the boundary "none passthrough is limited to the reasoning.effort shape" to
        // prevent regression.
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(true),
            supports_effort: Some(true),
            thinking_param: Some("thinking".to_string()),
            effort_param: Some("reasoning_effort".to_string()),
            effort_value_mode: Some("deepseek".to_string()),
            output_format: Some("reasoning_content".to_string()),
            effort_levels: None,
        };

        let input = json!({
            "model": "deepseek-v4-pro",
            "input": "hello",
            "reasoning": {"effort": "none"}
        });
        let result = responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();

        // The thinking-off signal is still sent; but write no reasoning_effort and no native
        // reasoning object.
        assert_eq!(result["thinking"]["type"], "disabled");
        assert!(result.get("reasoning_effort").is_none());
        assert!(result.get("reasoning").is_none());
    }

    #[test]
    fn responses_request_to_chat_clamps_zen_effort_to_model_declared_levels() {
        // OpenCode Zen platform shape + per-model level clamping (table data mirrors models.dev:
        // glm-5.2 declares only high|max). Pins: a unified union mapping would send Codex's
        // default medium to glm-5.2, which declares only high|max (and happens to be the preset
        // default model), and gateways with strict validation would error; lower levels are
        // always clamped up to the nearest legal level, and anything above the highest level
        // (including the Codex extension level ultra) takes the highest legal level.
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(true),
            supports_effort: Some(true),
            thinking_param: Some("none".to_string()),
            effort_param: Some("reasoning_effort".to_string()),
            effort_value_mode: Some("zen".to_string()),
            output_format: Some("reasoning_content".to_string()),
            effort_levels: Some(vec!["high".to_string(), "max".to_string()]),
        };

        for (input_effort, expected) in [
            ("minimal", "high"),
            ("low", "high"),
            ("medium", "high"),
            ("high", "high"),
            ("xhigh", "max"),
            ("max", "max"),
            ("ultra", "max"),
        ] {
            let input = json!({
                "model": "glm-5.2",
                "input": "hello",
                "reasoning": {"effort": input_effort}
            });
            let result =
                responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();
            assert_eq!(
                result["reasoning_effort"], expected,
                "effort={input_effort}"
            );
            // Written as top-level reasoning_effort; no thinking field is sent (the gateway only
            // recognizes the platform's normalized parameter, not the vendor thinking shape).
            assert!(result.get("thinking").is_none());
        }
    }

    #[test]
    fn responses_request_to_chat_zen_preserves_low_when_model_declares_it() {
        // deepseek-v4-flash declares low|high|max: low is legal and passed through unchanged,
        // medium is clamped up to high, xhigh clamped up to max. Regression lock: the old
        // deepseek vendor branch mapped everything other than max to high; per-model clamping
        // must not be worse than that, nor send values outside the declaration.
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(true),
            supports_effort: Some(true),
            thinking_param: Some("none".to_string()),
            effort_param: Some("reasoning_effort".to_string()),
            effort_value_mode: Some("zen".to_string()),
            output_format: Some("reasoning_content".to_string()),
            effort_levels: Some(vec![
                "low".to_string(),
                "high".to_string(),
                "max".to_string(),
            ]),
        };

        for (input_effort, expected) in [
            ("minimal", "low"),
            ("low", "low"),
            ("medium", "high"),
            ("xhigh", "max"),
        ] {
            let input = json!({
                "model": "deepseek-v4-flash",
                "input": "hello",
                "reasoning": {"effort": input_effort}
            });
            let result =
                responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();
            assert_eq!(
                result["reasoning_effort"], expected,
                "effort={input_effort}"
            );
        }
    }

    #[test]
    fn responses_request_to_chat_zen_single_level_model_clamps_everything_to_max() {
        // kimi-k3 declares only max (there is no intersection across all models, and a unified
        // mapping cannot cover it, so it must be per model): any requested level is clamped to
        // max.
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(true),
            supports_effort: Some(true),
            thinking_param: Some("none".to_string()),
            effort_param: Some("reasoning_effort".to_string()),
            effort_value_mode: Some("zen".to_string()),
            output_format: Some("reasoning_content".to_string()),
            effort_levels: Some(vec!["max".to_string()]),
        };

        for input_effort in ["minimal", "medium", "high", "max"] {
            let input = json!({
                "model": "kimi-k3",
                "input": "hello",
                "reasoning": {"effort": input_effort}
            });
            let result =
                responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();
            assert_eq!(result["reasoning_effort"], "max", "effort={input_effort}");
        }
    }

    #[test]
    fn responses_request_to_chat_omits_zen_effort_without_model_levels() {
        // The model declares no effort in the catalog (toggle/budget types such as glm-5.1 and
        // the qwen family, or not in the catalog) → send no reasoning_effort at all, to avoid
        // sending unverifiable values to gateways with strict validation.
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(true),
            supports_effort: Some(true),
            thinking_param: Some("none".to_string()),
            effort_param: Some("reasoning_effort".to_string()),
            effort_value_mode: Some("zen".to_string()),
            output_format: Some("reasoning_content".to_string()),
            effort_levels: None,
        };

        let input = json!({
            "model": "glm-5.1",
            "input": "hello",
            "reasoning": {"effort": "medium"}
        });
        let result = responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();

        assert!(result.get("reasoning_effort").is_none());
        assert!(result.get("thinking").is_none());
    }

    #[test]
    fn responses_request_to_chat_maps_thinking_only_provider_without_effort() {
        let input = json!({
            "model": "kimi-k2.6",
            "input": "hello",
            "reasoning": {"effort": "high"}
        });
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(true),
            supports_effort: Some(false),
            thinking_param: Some("thinking".to_string()),
            effort_param: Some("none".to_string()),
            effort_value_mode: None,
            output_format: Some("reasoning_content".to_string()),
            effort_levels: None,
        };

        let result = responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();

        assert_eq!(result["thinking"]["type"], "enabled");
        assert!(result.get("reasoning_effort").is_none());
    }

    #[test]
    fn responses_request_to_chat_maps_enable_thinking_provider() {
        let input = json!({
            "model": "qwen3-max",
            "input": "hello",
            "reasoning": {"effort": "medium"}
        });
        let config = CodexChatReasoningConfig {
            supports_thinking: Some(true),
            supports_effort: Some(false),
            thinking_param: Some("enable_thinking".to_string()),
            effort_param: Some("none".to_string()),
            effort_value_mode: None,
            output_format: Some("reasoning_content".to_string()),
            effort_levels: None,
        };

        let result = responses_to_chat_completions_with_reasoning(input, Some(&config)).unwrap();

        assert_eq!(result["enable_thinking"], true);
        assert!(result.get("reasoning_effort").is_none());
    }

    #[test]
    fn chat_response_to_responses_extracts_reasoning_details() {
        let input = json!({
            "id": "chatcmpl_minimax",
            "object": "chat.completion",
            "created": 123,
            "model": "MiniMax-M2.7",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "reasoning_details": [
                        {"type": "reasoning_text", "text": "Need to inspect the code."}
                    ],
                    "content": "Done"
                },
                "finish_reason": "stop"
            }]
        });

        let result = chat_completion_to_response(input).unwrap();

        assert_eq!(result["output"][0]["type"], "reasoning");
        assert_eq!(
            result["output"][0]["summary"][0]["text"],
            "Need to inspect the code."
        );
        assert_eq!(result["output"][1]["content"][0]["text"], "Done");
    }

    #[test]
    fn responses_request_to_chat_normalizes_codex_internal_roles() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "message",
                    "role": "developer",
                    "content": [
                        {"type": "input_text", "text": "Follow project instructions."}
                    ]
                },
                {
                    "type": "message",
                    "role": "latest_reminder",
                    "content": "Keep the reply brief."
                },
                {
                    "type": "message",
                    "role": "unknown_codex_role",
                    "content": "Fallback content."
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "Follow project instructions.");
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[1]["content"], "Keep the reply brief.");
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"], "Fallback content.");
    }

    #[test]
    fn responses_request_to_chat_merges_mid_stream_system_into_head() {
        let input = json!({
            "model": "MiniMax-M2.7",
            "instructions": "You are Codex.",
            "input": [
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Permissions block"}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "AGENTS.md"}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "你好"}]},
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Collaboration Mode: Default"}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "你好"}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "你好"}]}
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        for (idx, msg) in messages.iter().enumerate() {
            let role = msg.get("role").and_then(|v| v.as_str()).unwrap();
            if idx == 0 {
                assert_eq!(role, "system", "first message must be system");
            } else {
                assert_ne!(
                    role, "system",
                    "no system role allowed past index 0 (got at {idx})"
                );
            }
        }

        let head_content = messages[0]["content"].as_str().unwrap();
        assert!(head_content.contains("You are Codex."));
        assert!(head_content.contains("Permissions block"));
        assert!(head_content.contains("Collaboration Mode: Default"));
    }

    #[test]
    fn additional_tools_carrier_is_lifted_not_converted_to_a_message() {
        // Shape from #7451: Codex 0.154+ ships extra tools in an
        // `additional_tools` input carrier (role `developer`, no `content`).
        let input = json!({
            "model": "agnes-3.0-flash",
            "input": [
                {
                    "type": "additional_tools",
                    "id": "at_a8d5b9f5",
                    "role": "developer",
                    "tools": [
                        {
                            "type": "namespace",
                            "name": "functions",
                            "description": "",
                            "tools": [
                                {
                                    "type": "function",
                                    "name": "exec_command",
                                    "description": "Run a shell command.",
                                    "strict": false,
                                    "parameters": {"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}
                                }
                            ]
                        },
                        {
                            "type": "function",
                            "name": "wait",
                            "description": "Waits on a yielded exec cell.",
                            "strict": false,
                            "parameters": {"type": "object", "properties": {"cell_id": {"type": "string"}}, "required": ["cell_id"]}
                        }
                    ]
                },
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "You are Codex, a coding agent."}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "你好"}]}
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        // The carrier is not a message: every emitted message must carry
        // real content, and the developer instruction must remain the only
        // system head.
        for (idx, message) in messages.iter().enumerate() {
            assert!(
                !matches!(message.get("content"), None | Some(Value::Null)),
                "messages[{idx}] lost its content: {message}"
            );
        }
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "You are Codex, a coding agent.");
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[1]["content"], "你好");

        // The carried tools survive as flattened chat tools.
        let tool_names: Vec<&str> = result["tools"]
            .as_array()
            .expect("carried tools must be lifted into top-level tools")
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        assert!(
            tool_names.contains(&"functions__exec_command"),
            "{tool_names:?}"
        );
        assert!(tool_names.contains(&"wait"), "{tool_names:?}");
    }

    #[test]
    fn additional_tools_carrier_tools_dedup_against_top_level_tools() {
        let input = json!({
            "model": "m",
            "tools": [
                {"type": "function", "name": "wait", "description": "Top-level wait.", "parameters": {"type": "object", "properties": {}}}
            ],
            "input": [
                {
                    "type": "additional_tools",
                    "role": "developer",
                    "tools": [
                        {"type": "function", "name": "wait", "description": "Carried wait.", "parameters": {"type": "object", "properties": {}}}
                    ]
                },
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();

        let tools = result["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1, "duplicate carried tool must be dropped");
        assert_eq!(tools[0]["function"]["name"], "wait");
        assert_eq!(tools[0]["function"]["description"], "Top-level wait.");
    }

    #[test]
    fn plain_developer_messages_convert_without_additional_tools_carrier() {
        // No carrier present: developer messages keep mapping to system and
        // no tools array is fabricated.
        let input = json!({
            "model": "m",
            "input": [
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Instructions."}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "Instructions.");
        assert_eq!(messages[1]["role"], "user");
        assert!(result.get("tools").is_none());
    }

    #[test]
    fn collapse_system_messages_preserves_non_system_order() {
        let input = vec![
            json!({"role": "system", "content": "S1"}),
            json!({"role": "user", "content": "U1"}),
            json!({"role": "assistant", "content": "A1"}),
            json!({"role": "system", "content": "S2"}),
            json!({"role": "user", "content": "U2"}),
        ];
        let out = collapse_system_messages_to_head(input);

        assert_eq!(out.len(), 4);
        assert_eq!(out[0]["role"], "system");
        assert_eq!(out[0]["content"], "S1\n\nS2");
        assert_eq!(out[1]["content"], "U1");
        assert_eq!(out[2]["content"], "A1");
        assert_eq!(out[3]["content"], "U2");
    }

    #[test]
    fn responses_request_to_chat_passes_reasoning_content_back_to_assistant_message() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "reasoning",
                    "summary": [
                        {"type": "summary_text", "text": "Need to inspect the repo."}
                    ]
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [
                        {"type": "output_text", "text": "I will check the files."}
                    ]
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": "Continue"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["content"], "I will check the files.");
        assert_eq!(
            messages[0]["reasoning_content"],
            "Need to inspect the repo."
        );
        assert_eq!(messages[1]["role"], "user");
        assert!(messages[1].get("reasoning_content").is_none());
    }

    #[test]
    fn responses_request_to_chat_attaches_trailing_reasoning_to_previous_assistant() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "message",
                    "role": "assistant",
                    "content": "I checked the files."
                },
                {
                    "type": "reasoning",
                    "summary": [
                        {"type": "summary_text", "text": "The answer came from README."}
                    ]
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": "Continue"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["content"], "I checked the files.");
        assert_eq!(
            messages[0]["reasoning_content"],
            "The answer came from README."
        );
        assert_eq!(messages[1]["role"], "user");
        assert!(messages[1].get("reasoning_content").is_none());
    }

    #[test]
    fn responses_request_to_chat_keeps_embedded_assistant_reasoning() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "message",
                    "role": "assistant",
                    "reasoning_content": "I need to preserve thinking history.",
                    "content": "Done."
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["content"], "Done.");
        assert_eq!(
            messages[0]["reasoning_content"],
            "I need to preserve thinking history."
        );
    }

    #[test]
    fn responses_request_to_chat_preserves_trailing_reasoning_after_embedded_reasoning() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "message",
                    "role": "assistant",
                    "reasoning_content": "Embedded thought.",
                    "content": "Done."
                },
                {
                    "type": "reasoning",
                    "summary": [
                        {"type": "summary_text", "text": "Trailing thought."}
                    ]
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": "Continue"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["content"], "Done.");
        assert_eq!(
            messages[0]["reasoning_content"],
            "Embedded thought.\n\nTrailing thought."
        );
        assert_eq!(messages[1]["role"], "user");
        assert!(messages[1].get("reasoning_content").is_none());
    }

    #[test]
    fn responses_request_to_chat_attaches_reasoning_to_tool_call_message() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "reasoning",
                    "summary": "Need to read a file."
                },
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"README.md\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "Readme content"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["reasoning_content"], "Need to read a file.");
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[1]["role"], "tool");
    }

    #[test]
    fn responses_request_to_chat_recovers_reasoning_from_function_call_item() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"README.md\"}",
                    "reasoning_content": "Need to read a file."
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "Readme content"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[0]["reasoning_content"], "Need to read a file.");
        assert_eq!(messages[1]["role"], "tool");
    }

    #[test]
    fn responses_request_to_chat_injects_placeholder_reasoning_for_bare_tool_call() {
        // When history recovery misses, an assistant message with tool_calls has no reasoning
        // available and must get a placeholder, otherwise kimi/Moonshot thinking models reject
        // the whole request.
        let input = json!({
            "model": "kimi-k2-thinking",
            "input": [
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"README.md\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "Readme content"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[0]["reasoning_content"], "tool call");
        assert_eq!(messages[1]["role"], "tool");
    }

    #[test]
    fn responses_request_to_chat_attaches_trailing_reasoning_to_tool_call_message() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"README.md\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "Readme content"
                },
                {
                    "type": "reasoning",
                    "summary": "Need to read a file."
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[0]["reasoning_content"], "Need to read a file.");
        assert_eq!(messages[1]["role"], "tool");
    }

    #[test]
    fn responses_request_to_chat_attaches_reasoning_forward_to_following_assistant() {
        // Regression: reasoning must be attached forward to the following assistant message and
        // must not be spliced backward into the previous assistant. Previously in the multi-turn
        // sequence [r1, m1, r2, m2], r2 was spliced onto the end of m1 and m2 lost
        // reasoning_content, so thinking models (kimi etc.) "broke off" midway.
        let input = json!({
            "model": "kimi-k2-thinking",
            "input": [
                {
                    "type": "reasoning",
                    "summary": [{"type": "summary_text", "text": "first thought"}]
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": "First answer."
                },
                {
                    "type": "reasoning",
                    "summary": [{"type": "summary_text", "text": "second thought"}]
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": "Second answer."
                },
                {
                    "role": "user",
                    "content": "Continue"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["content"], "First answer.");
        assert_eq!(messages[0]["reasoning_content"], "first thought");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"], "Second answer.");
        assert_eq!(messages[1]["reasoning_content"], "second thought");
        assert_eq!(messages[2]["role"], "user");
        assert!(messages[2].get("reasoning_content").is_none());
    }

    #[test]
    fn responses_request_to_chat_keeps_reasoning_on_final_answer_after_tool_call() {
        // Regression (Kimi contract): [reasoning, function_call, output, reasoning, message]. The
        // last plain-text assistant must keep its own reasoning_content, and that reasoning must
        // not be spliced backward into the earlier tool-call message (otherwise the thinking of
        // the tool-call message in upstream history is contaminated and the final answer message
        // has no reasoning_content).
        let input = json!({
            "model": "kimi-k2-thinking",
            "input": [
                {
                    "type": "reasoning",
                    "summary": [{"type": "summary_text", "text": "need to read a file"}]
                },
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"README.md\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "Readme content"
                },
                {
                    "type": "reasoning",
                    "summary": [{"type": "summary_text", "text": "now I can answer"}]
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": "The file says hello."
                },
                {
                    "role": "user",
                    "content": "Continue"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[0]["reasoning_content"], "need to read a file");
        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[2]["content"], "The file says hello.");
        assert_eq!(messages[2]["reasoning_content"], "now I can answer");
        assert_eq!(messages[3]["role"], "user");
        assert!(messages[3].get("reasoning_content").is_none());
    }

    #[test]
    fn responses_request_to_chat_keeps_multiple_tool_calls_adjacent_to_outputs() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"README.md\"}"
                },
                {
                    "type": "function_call",
                    "call_id": "call_2",
                    "name": "list_files",
                    "arguments": "{\"path\":\"src\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "Readme content"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_2",
                    "output": ["main.rs", "lib.rs"]
                },
                {
                    "role": "user",
                    "content": "Continue"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[0]["tool_calls"][1]["id"], "call_2");
        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(messages[1]["tool_call_id"], "call_1");
        assert_eq!(messages[2]["role"], "tool");
        assert_eq!(messages[2]["tool_call_id"], "call_2");
        assert_eq!(messages[2]["content"], "[\"main.rs\",\"lib.rs\"]");
        assert_eq!(messages[3]["role"], "user");
    }

    #[test]
    fn responses_request_to_chat_canonicalizes_json_string_tool_payloads() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "lookup",
                    "arguments": "{ \"b\": 2, \"a\": 1 }"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "{ \"z\": true, \"a\": [2, 1] }"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(
            messages[0]["tool_calls"][0]["function"]["arguments"],
            r#"{"a":1,"b":2}"#
        );
        assert_eq!(messages[1]["content"], r#"{"a":[2,1],"z":true}"#);
    }

    #[test]
    fn responses_request_to_chat_preserves_plain_text_tool_output() {
        let input = json!({
            "model": "gpt-5.4",
            "input": [
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "not json"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "plain text result"
                }
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(
            messages[0]["tool_calls"][0]["function"]["arguments"],
            "not json"
        );
        assert_eq!(messages[1]["content"], "plain text result");
    }

    #[test]
    fn responses_request_to_chat_moves_tool_image_to_synthetic_user_message() {
        let data_url = large_test_image_data_url();
        let result = convert_test_input(vec![
            test_function_call("call_image"),
            test_function_output(
                "call_image",
                json!([
                    {"type": "input_text", "text": "screenshot follows"},
                    {"type": "input_image", "image_url": data_url.clone()}
                ]),
            ),
        ]);
        let messages = result_messages(&result);

        assert_eq!(message_roles(&result), vec!["assistant", "tool", "user"]);
        assert!(messages[1]["content"].is_string());
        let tool_content: Value =
            serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(tool_content[0]["text"], "screenshot follows");
        assert_eq!(tool_content[1]["type"], "text");
        assert_eq!(tool_content[1]["text"], TOOL_RESULT_MEDIA_MOVED_MARKER);
        assert!(!messages[1]["content"].as_str().unwrap().contains(&data_url));

        assert_eq!(
            messages[2]["content"][0]["text"],
            "[cc-switch: media output of tool call call_image]"
        );
        assert_eq!(messages[2]["content"][1]["type"], "image_url");
        assert_eq!(messages[2]["content"][1]["image_url"]["url"], data_url);
    }

    #[test]
    fn responses_request_to_chat_groups_parallel_media_after_all_tool_outputs() {
        let first_url = large_test_image_data_url();
        let second_payload = "MCP_TOOL_MEDIA_SENTINEL";
        let result = convert_test_input(vec![
            test_function_call("call_1"),
            test_function_call("call_2"),
            test_function_output(
                "call_1",
                json!({"type": "input_image", "image_url": first_url.clone()}),
            ),
            json!({
                "type": "reasoning",
                "summary": [{"type": "summary_text", "text": "keep outputs adjacent"}]
            }),
            test_function_output(
                "call_2",
                json!({
                    "type": "image",
                    "mimeType": "image/webp",
                    "data": second_payload
                }),
            ),
        ]);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec!["assistant", "tool", "tool", "user"]
        );
        assert_eq!(messages[0]["reasoning_content"], "keep outputs adjacent");
        assert_ne!(messages[0]["reasoning_content"], "tool call");
        assert_eq!(messages[1]["tool_call_id"], "call_1");
        assert_eq!(messages[2]["tool_call_id"], "call_2");
        assert!(messages[1]["content"].is_string());
        assert!(messages[2]["content"].is_string());
        assert!(!messages[1]["content"]
            .as_str()
            .unwrap()
            .contains(&first_url));
        assert!(!messages[2]["content"]
            .as_str()
            .unwrap()
            .contains(second_payload));
        assert_eq!(messages[3]["content"].as_array().unwrap().len(), 4);
        assert_eq!(
            messages[3]["content"][3]["image_url"]["url"],
            format!("data:image/webp;base64,{second_payload}")
        );
    }

    #[test]
    fn responses_request_to_chat_flushes_media_before_next_tool_call_batch() {
        let result = convert_test_input(vec![
            test_function_call("call_1"),
            test_function_output(
                "call_1",
                json!({
                    "type": "input_image",
                    "image_url": large_test_image_data_url()
                }),
            ),
            test_function_call("call_2"),
            test_function_output("call_2", json!("second result")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec!["assistant", "tool", "user", "assistant", "tool"]
        );
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[3]["tool_calls"][0]["id"], "call_2");
        assert_eq!(messages[4]["tool_call_id"], "call_2");
    }

    #[test]
    fn responses_request_to_chat_flushes_media_before_real_user_messages() {
        let boundaries = [
            json!({"type": "input_text", "text": "continue"}),
            json!({"type": "future_message", "role": "user", "content": "continue"}),
        ];

        for boundary in boundaries {
            let result = convert_test_input(vec![
                test_function_call("call_1"),
                test_function_output(
                    "call_1",
                    json!({
                        "type": "input_image",
                        "image_url": large_test_image_data_url()
                    }),
                ),
                boundary,
            ]);
            let messages = result_messages(&result);

            assert_eq!(
                message_roles(&result),
                vec!["assistant", "tool", "user", "user"]
            );
            assert!(messages[2]["content"].is_array());
            assert_eq!(messages[3]["role"], "user");
        }
    }

    #[test]
    fn responses_request_to_chat_handles_raw_data_url_thresholds() {
        let large = large_test_image_data_url();
        let large_result = convert_test_input(vec![
            test_function_call("call_large"),
            test_function_output("call_large", Value::String(large.clone())),
        ]);
        let large_messages = result_messages(&large_result);

        assert_eq!(
            message_roles(&large_result),
            vec!["assistant", "tool", "user"]
        );
        assert_eq!(large_messages[1]["content"], TOOL_RESULT_MEDIA_MOVED_MARKER);
        assert_eq!(large_messages[2]["content"][1]["image_url"]["url"], large);

        let small = "data:image/png;base64,YWJj";
        let small_result = convert_test_input(vec![
            test_function_call("call_small"),
            test_function_output("call_small", json!(small)),
        ]);
        assert_eq!(message_roles(&small_result), vec!["assistant", "tool"]);
        assert_eq!(small_result["messages"][1]["content"], small);
    }

    #[test]
    fn responses_request_to_chat_maps_supported_structured_image_shapes() {
        let cases = vec![
            (
                json!({
                    "type": "input_image",
                    "image_url": {"url": "https://example.com/input.png"},
                    "detail": "high"
                }),
                "https://example.com/input.png",
                Some("high"),
            ),
            (
                json!({
                    "type": "image_url",
                    "image_url": "https://example.com/chat-string.png"
                }),
                "https://example.com/chat-string.png",
                None,
            ),
            (
                json!({
                    "type": "image_url",
                    "image_url": {
                        "url": "https://example.com/chat-object.png",
                        "detail": "low"
                    }
                }),
                "https://example.com/chat-object.png",
                Some("low"),
            ),
            (
                json!({"image_url": "data:image/gif;base64,LOOSE_SENTINEL"}),
                "data:image/gif;base64,LOOSE_SENTINEL",
                None,
            ),
            (
                json!({
                    "type": "image",
                    "source": {
                        "media_type": "image/jpeg",
                        "data": "ANTHROPIC_SENTINEL"
                    }
                }),
                "data:image/jpeg;base64,ANTHROPIC_SENTINEL",
                None,
            ),
            (
                json!({
                    "type": "image",
                    "mimeType": "image/webp",
                    "data": "MCP_SENTINEL"
                }),
                "data:image/webp;base64,MCP_SENTINEL",
                None,
            ),
        ];

        for (index, (output, expected_url, expected_detail)) in cases.into_iter().enumerate() {
            let call_id = format!("call_shape_{index}");
            let result = convert_test_input(vec![
                test_function_call(&call_id),
                test_function_output(&call_id, output),
            ]);
            let image = &result["messages"][2]["content"][1];

            assert_eq!(message_roles(&result), vec!["assistant", "tool", "user"]);
            assert_eq!(image["type"], "image_url");
            assert_eq!(image["image_url"]["url"], expected_url);
            match expected_detail {
                Some(detail) => assert_eq!(image["image_url"]["detail"], detail),
                None => assert!(image["image_url"].get("detail").is_none()),
            }
        }
    }

    #[test]
    fn responses_request_to_chat_extracts_media_from_json_string_and_content_wrapper() {
        let output = json!({
            "content": [
                {"type": "input_text", "text": "MCP response"},
                {
                    "type": "image",
                    "mimeType": "image/png",
                    "data": "STRING_MCP_SENTINEL"
                }
            ]
        })
        .to_string();
        let result = convert_test_input(vec![
            test_function_call("call_string"),
            test_function_output("call_string", Value::String(output)),
        ]);
        let messages = result_messages(&result);

        assert_eq!(message_roles(&result), vec!["assistant", "tool", "user"]);
        let tool_content: Value =
            serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(tool_content["content"][0]["text"], "MCP response");
        assert_eq!(
            tool_content["content"][1]["text"],
            TOOL_RESULT_MEDIA_MOVED_MARKER
        );
        assert!(!messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("STRING_MCP_SENTINEL"));
        assert_eq!(
            messages[2]["content"][1]["image_url"]["url"],
            "data:image/png;base64,STRING_MCP_SENTINEL"
        );
    }

    #[test]
    fn responses_request_to_chat_extracts_tool_files_and_audio() {
        let result = convert_test_input(vec![
            test_function_call("call_media"),
            test_function_output(
                "call_media",
                json!({
                    "content": [
                        {
                            "type": "input_file",
                            "file_id": "file_123",
                            "filename": "report.pdf"
                        },
                        {
                            "type": "input_audio",
                            "input_audio": {"data": "AUDIO_SENTINEL", "format": "wav"}
                        }
                    ]
                }),
            ),
        ]);
        let messages = result_messages(&result);

        assert_eq!(message_roles(&result), vec!["assistant", "tool", "user"]);
        assert_eq!(messages[2]["content"][1]["type"], "file");
        assert_eq!(messages[2]["content"][1]["file"]["file_id"], "file_123");
        assert_eq!(messages[2]["content"][2]["type"], "input_audio");
        assert_eq!(
            messages[2]["content"][2]["input_audio"]["data"],
            "AUDIO_SENTINEL"
        );
    }

    #[test]
    fn responses_request_to_chat_extracts_custom_and_tool_search_output_media() {
        let cases = [
            (
                json!({
                    "type": "custom_tool_call",
                    "call_id": "call_custom",
                    "name": "render",
                    "input": "draw"
                }),
                json!({
                    "type": "custom_tool_call_output",
                    "call_id": "call_custom",
                    "status": "completed",
                    "output": {
                        "content": [{
                            "type": "input_image",
                            "image_url": "data:image/png;base64,CUSTOM_SENTINEL"
                        }]
                    }
                }),
            ),
            (
                json!({
                    "type": "tool_search_call",
                    "call_id": "call_search",
                    "arguments": {"query": "image tool"}
                }),
                json!({
                    "type": "tool_search_output",
                    "call_id": "call_search",
                    "status": "completed",
                    "output": {
                        "content": [{
                            "type": "image",
                            "mimeType": "image/png",
                            "data": "SEARCH_SENTINEL"
                        }]
                    }
                }),
            ),
        ];

        for (call, output) in cases {
            let expected_type = output["type"].as_str().unwrap().to_string();
            let result = convert_test_input(vec![call, output]);
            let messages = result_messages(&result);
            let tool_content: Value =
                serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();

            assert_eq!(message_roles(&result), vec!["assistant", "tool", "user"]);
            assert_eq!(tool_content["type"], expected_type);
            assert_eq!(tool_content["status"], "completed");
            assert_eq!(
                tool_content["output"]["content"][0]["text"],
                TOOL_RESULT_MEDIA_MOVED_MARKER
            );
        }
    }

    #[test]
    fn responses_request_to_chat_clamps_stringified_custom_output_residual_base64() {
        let encoded_output = json!({
            "content": [
                {
                    "type": "input_image",
                    "image_url": "data:image/png;base64,CUSTOM_STRING_IMAGE_SENTINEL"
                },
                {
                    "type": "video",
                    "data": "A".repeat(20_000)
                }
            ]
        })
        .to_string();
        let result = convert_test_input(vec![
            json!({
                "type": "custom_tool_call",
                "call_id": "call_custom_string",
                "name": "render",
                "input": "draw"
            }),
            json!({
                "type": "custom_tool_call_output",
                "call_id": "call_custom_string",
                "status": "completed",
                "output": encoded_output
            }),
        ]);
        let messages = result_messages(&result);
        let tool_item: Value =
            serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
        let rewritten = tool_item["output"].as_str().unwrap();

        assert!(rewritten.contains("[cc-switch: omitted 20000 bytes]"));
        assert!(!rewritten.contains(&"A".repeat(64)));
        assert!(!rewritten.contains("CUSTOM_STRING_IMAGE_SENTINEL"));
        assert_eq!(messages[2]["content"][1]["type"], "image_url");
    }

    #[test]
    fn responses_request_to_chat_rejects_false_positive_media_shapes() {
        let outputs = [
            json!({"type": "image", "name": "business metadata"}),
            json!({
                "type": "image",
                "mimeType": "text/plain",
                "data": "NOT_AN_IMAGE"
            }),
            json!({
                "image_url": {
                    "url": "https://example.com/search-thumbnail.png"
                }
            }),
        ];

        for (index, output) in outputs.into_iter().enumerate() {
            let call_id = format!("call_false_positive_{index}");
            let expected = canonical_json_string(&output);
            let result = convert_test_input(vec![
                test_function_call(&call_id),
                test_function_output(&call_id, output),
            ]);

            assert_eq!(message_roles(&result), vec!["assistant", "tool"]);
            assert_eq!(result["messages"][1]["content"], expected);
        }
    }

    #[test]
    fn responses_request_to_chat_keeps_no_media_tool_output_bytes_stable() {
        let cases = [
            (Some(json!("plain text")), "plain text".to_string()),
            (
                Some(json!("{ \"z\": true, \"a\": [2, 1] }")),
                r#"{"a":[2,1],"z":true}"#.to_string(),
            ),
            (
                Some(json!(["main.rs", "lib.rs"])),
                r#"["main.rs","lib.rs"]"#.to_string(),
            ),
            (
                Some(json!({"z": true, "a": [2, 1]})),
                r#"{"a":[2,1],"z":true}"#.to_string(),
            ),
            (Some(json!([])), "[]".to_string()),
            (None, String::new()),
        ];

        for (index, (output, expected)) in cases.into_iter().enumerate() {
            let call_id = format!("call_stable_{index}");
            let mut item = json!({
                "type": "function_call_output",
                "call_id": call_id
            });
            if let Some(output) = output {
                item["output"] = output;
            }
            let result = convert_test_input(vec![test_function_call(&call_id), item]);

            assert_eq!(message_roles(&result), vec!["assistant", "tool"]);
            assert_eq!(result["messages"][1]["content"], expected);
        }

        // The output must be paired with a preceding call, otherwise it is downgraded to a user
        // message (orphan cleanup).
        for (call, item) in [
            (
                json!({
                    "type": "custom_tool_call",
                    "call_id": "call_custom",
                    "name": "render",
                    "input": "draw"
                }),
                json!({
                    "type": "custom_tool_call_output",
                    "call_id": "call_custom",
                    "status": "completed",
                    "output": {"text": "unchanged"}
                }),
            ),
            (
                json!({
                    "type": "tool_search_call",
                    "call_id": "call_search",
                    "arguments": {"query": "noop"}
                }),
                json!({
                    "type": "tool_search_output",
                    "call_id": "call_search",
                    "status": "completed",
                    "output": []
                }),
            ),
        ] {
            let expected = canonical_json_string(&item);
            let result = convert_test_input(vec![call, item]);
            let messages = result_messages(&result);
            assert_eq!(message_roles(&result), vec!["assistant", "tool"]);
            assert_eq!(messages[1]["content"], expected);
        }
    }

    #[test]
    fn responses_request_to_chat_preserves_legacy_unknown_item_batch_boundary_without_media() {
        let result = convert_test_input(vec![
            test_function_call("call_1"),
            json!({"type": "future_metadata", "value": 1}),
            json!({
                "type": "reasoning",
                "summary": [{"type": "summary_text", "text": "second batch reasoning"}]
            }),
            test_function_call("call_2"),
            test_function_output("call_1", json!("first result")),
            test_function_output("call_2", json!("second result")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec!["assistant", "assistant", "tool", "tool"]
        );
        assert_eq!(messages[0]["tool_calls"].as_array().unwrap().len(), 1);
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[0]["reasoning_content"], "tool call");
        assert_eq!(messages[1]["tool_calls"].as_array().unwrap().len(), 1);
        assert_eq!(messages[1]["tool_calls"][0]["id"], "call_2");
        assert_eq!(messages[1]["reasoning_content"], "second batch reasoning");
    }

    #[test]
    fn responses_request_to_chat_coalesces_adjacent_commentary_with_tool_calls() {
        let mut call = test_function_call("call_1");
        call["reasoning_content"] = json!("need to update the file");

        let result = convert_test_input(vec![
            json!({
                "type": "reasoning",
                "summary": [
                    {"type": "summary_text", "text": "need to update the file"}
                ]
            }),
            json!({
                "type": "message",
                "role": "assistant",
                "content": [
                    {"type": "output_text", "text": "Part 1 written. Appending sections 4-5."}
                ]
            }),
            call,
            test_function_output("call_1", json!("Success")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(message_roles(&result), vec!["assistant", "tool"]);
        assert_eq!(
            messages[0]["content"],
            "Part 1 written. Appending sections 4-5."
        );
        let calls = messages[0]["tool_calls"].as_array().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["id"], "call_1");
        assert_eq!(messages[0]["reasoning_content"], "need to update the file");
        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(messages[1]["tool_call_id"], "call_1");
    }

    #[test]
    fn responses_request_to_chat_deduplicates_repeated_call_reasoning_segments() {
        let mut call_1 = test_function_call("call_1");
        call_1["reasoning_content"] = json!("need to update the file");
        let mut call_2 = test_function_call("call_2");
        call_2["reasoning_content"] = json!("second section planning");

        let result = convert_test_input(vec![
            json!({
                "type": "reasoning",
                "summary": [
                    {"type": "summary_text", "text": "need to update the file"}
                ]
            }),
            json!({
                "type": "message",
                "role": "assistant",
                "content": [
                    {"type": "output_text", "text": "Part 1 written. Appending sections 4-5."}
                ]
            }),
            call_1,
            call_2,
            test_function_output("call_1", json!("Success 1")),
            test_function_output("call_2", json!("Success 2")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(message_roles(&result), vec!["assistant", "tool", "tool"]);
        assert_eq!(
            messages[0]["reasoning_content"],
            "need to update the file\n\nsecond section planning"
        );
    }

    #[test]
    fn responses_request_to_chat_keeps_user_boundary_before_tool_call_turn() {
        let result = convert_test_input(vec![
            json!({
                "type": "message",
                "role": "assistant",
                "content": [
                    {"type": "output_text", "text": "Done for now."}
                ]
            }),
            json!({
                "type": "message",
                "role": "user",
                "content": "Continue with the next file."
            }),
            test_function_call("call_next"),
            test_function_output("call_next", json!("Next result")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec!["assistant", "user", "assistant", "tool"]
        );
        assert!(messages[0].get("tool_calls").is_none());
        assert_eq!(messages[0]["content"], "Done for now.");
        assert_eq!(messages[2]["content"], Value::Null);
        assert_eq!(messages[2]["tool_calls"][0]["id"], "call_next");
    }

    #[test]
    fn responses_request_to_chat_coalesces_when_reasoning_sits_between_commentary_and_call() {
        let mut call = test_function_call("call_1");
        call["reasoning_content"] = json!("need to update the file");

        let result = convert_test_input(vec![
            json!({
                "type": "message",
                "role": "assistant",
                "content": [
                    {"type": "output_text", "text": "Part 1 written. Appending sections 4-5."}
                ]
            }),
            json!({
                "type": "reasoning",
                "summary": [
                    {"type": "summary_text", "text": "need to update the file"}
                ]
            }),
            call,
            test_function_output("call_1", json!("Success")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(message_roles(&result), vec!["assistant", "tool"]);
        assert_eq!(
            messages[0]["content"],
            "Part 1 written. Appending sections 4-5."
        );
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[0]["reasoning_content"], "need to update the file");
    }

    #[test]
    fn responses_request_to_chat_backfills_reasoning_placeholder_for_coalesced_call() {
        let result = convert_test_input(vec![
            json!({
                "type": "message",
                "role": "assistant",
                "content": [
                    {"type": "output_text", "text": "Running the build now."}
                ]
            }),
            test_function_call("call_build"),
            test_function_output("call_build", json!("Build succeeded")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(message_roles(&result), vec!["assistant", "tool"]);
        assert_eq!(messages[0]["content"], "Running the build now.");
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_build");
        assert_eq!(messages[0]["reasoning_content"], "tool call");
    }

    #[test]
    fn responses_request_to_chat_coalesces_custom_tool_call_with_commentary() {
        let input = json!({
            "model": "kimi-k3",
            "tools": [{
                "type": "custom",
                "name": "apply_patch",
                "description": "Apply a patch to files."
            }],
            "input": [
                json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [
                        {"type": "output_text", "text": "Applying the next patch."}
                    ]
                }),
                json!({
                    "type": "custom_tool_call",
                    "id": "ctc_1",
                    "call_id": "call_patch",
                    "name": "apply_patch",
                    "input": "*** Begin Patch\n*** End Patch"
                }),
                json!({
                    "type": "custom_tool_call_output",
                    "call_id": "call_patch",
                    "output": {"text": "Success"}
                })
            ]
        });

        let result = responses_to_chat_completions(input).unwrap();
        let messages = result["messages"].as_array().unwrap();

        assert_eq!(message_roles(&result), vec!["assistant", "tool"]);
        assert_eq!(messages[0]["content"], "Applying the next patch.");
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_patch");
        assert_eq!(messages[1]["tool_call_id"], "call_patch");
    }

    #[test]
    fn responses_request_to_chat_keeps_media_before_coalesced_commentary_tool_call() {
        let data_url = large_test_image_data_url();
        let result = convert_test_input(vec![
            test_function_call("call_media"),
            test_function_output(
                "call_media",
                json!({
                    "content": [{
                        "type": "input_image",
                        "image_url": data_url
                    }]
                }),
            ),
            json!({
                "type": "message",
                "role": "assistant",
                "content": [
                    {"type": "output_text", "text": "Viewing the image now."}
                ]
            }),
            test_function_call("call_next"),
            test_function_output("call_next", json!("Next result")),
        ]);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec!["assistant", "tool", "user", "assistant", "tool"]
        );
        assert_eq!(messages[0]["tool_calls"][0]["id"], "call_media");
        let media_content = messages[2]["content"].as_array().unwrap();
        assert!(media_content.iter().any(|part| part
            .get("image_url")
            .and_then(|value| value.get("url"))
            .and_then(Value::as_str)
            .is_some_and(|url| url == data_url)));
        assert_eq!(messages[3]["content"], "Viewing the image now.");
        assert_eq!(messages[3]["tool_calls"][0]["id"], "call_next");
        assert_eq!(messages[4]["tool_call_id"], "call_next");
    }

    #[test]
    fn responses_request_to_chat_multi_round_history_has_no_text_only_assistant_turns() {
        let mut items = vec![json!({
            "type": "message",
            "role": "user",
            "content": "Fix the failing build."
        })];
        for index in 1..=3 {
            let call_id = format!("call_round_{index}");
            items.push(json!({
                "type": "reasoning",
                "summary": [
                    {"type": "summary_text", "text": format!("round {index} reasoning")}
                ]
            }));
            items.push(json!({
                "type": "message",
                "role": "assistant",
                "content": [
                    {"type": "output_text", "text": format!("Step {index}: checking the logs.")}
                ]
            }));
            let mut call = test_function_call(&call_id);
            call["reasoning_content"] = json!(format!("round {index} reasoning"));
            items.push(call);
            items.push(test_function_output(
                &call_id,
                json!(format!("round {index} result")),
            ));
        }
        items.push(json!({
            "type": "message",
            "role": "assistant",
            "content": [
                {"type": "output_text", "text": "Build fixed."}
            ]
        }));

        let result = convert_test_input(items);
        let messages = result_messages(&result);

        assert_eq!(
            message_roles(&result),
            vec![
                "user",
                "assistant",
                "tool",
                "assistant",
                "tool",
                "assistant",
                "tool",
                "assistant"
            ]
        );
        for (index, message) in messages.iter().enumerate() {
            if message["role"] == "assistant" && index + 1 < messages.len() {
                assert!(
                    message["tool_calls"]
                        .as_array()
                        .is_some_and(|calls| !calls.is_empty()),
                    "assistant at index {index} must carry tool calls"
                );
            }
        }
        assert_eq!(messages[1]["content"], "Step 1: checking the logs.");
        assert_eq!(messages[1]["tool_calls"][0]["id"], "call_round_1");
        assert_eq!(messages[1]["reasoning_content"], "round 1 reasoning");
        assert_eq!(messages[7]["content"], "Build fixed.");
        assert!(messages[7].get("tool_calls").is_none());
    }

    #[test]
    fn responses_request_to_chat_clamps_only_residual_base64ish_strings() {
        let data_url = large_test_image_data_url();
        let long_text = format!("{}end", "ordinary OCR text with spaces. ".repeat(3_500));
        let residual_base64 = "A".repeat(20_000);
        let encoded_output = json!([
            {"type": "input_image", "image_url": data_url.clone()},
            {"type": "text", "text": long_text.clone()},
            {"type": "video", "data": residual_base64}
        ])
        .to_string();
        let result = convert_test_input(vec![
            test_function_call("call_clamp"),
            test_function_output("call_clamp", json!(encoded_output)),
        ]);
        let tool_content_text = result["messages"][1]["content"].as_str().unwrap();
        let tool_content: Value = serde_json::from_str(tool_content_text).unwrap();

        assert_eq!(tool_content[1]["text"], long_text);
        assert!(tool_content[2]["data"]
            .as_str()
            .unwrap()
            .starts_with("[cc-switch: omitted 20000 bytes]"));
        assert!(!tool_content_text.contains(&data_url));
        assert!(!tool_content_text.contains("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"));
    }

    #[test]
    fn responses_request_to_chat_media_conversion_is_deterministic() {
        let input = json!({
            "model": "kimi-k3",
            "input": [
                test_function_call("call_repeat"),
                test_function_output(
                    "call_repeat",
                    json!({
                        "content": [{
                            "type": "input_image",
                            "image_url": large_test_image_data_url()
                        }]
                    })
                )
            ]
        });

        let first = responses_to_chat_completions(input.clone()).unwrap();
        let second = responses_to_chat_completions(input).unwrap();

        assert_eq!(first, second);
    }

    #[test]
    fn chat_usage_to_responses_includes_required_input_token_details() {
        let usage = json!({
            "prompt_tokens": 13,
            "completion_tokens": 245,
            "total_tokens": 258,
            "prompt_tokens_details": { "cached_tokens": 0 }
        });

        let converted = chat_usage_to_responses_usage(Some(&usage));
        assert_eq!(
            converted["input_tokens_details"],
            json!({ "cached_tokens": 0 })
        );

        let fallback = chat_usage_to_responses_usage(None);
        assert_eq!(
            fallback["input_tokens_details"],
            json!({ "cached_tokens": 0 })
        );
    }

    #[test]
    fn chat_usage_to_responses_resolves_cache_read_precedence() {
        let direct_cache_usage = json!({
            "prompt_tokens": 100,
            "completion_tokens": 5,
            "prompt_tokens_details": { "cached_tokens": 0 },
            "cache_read_input_tokens": 40
        });
        let converted = chat_usage_to_responses_usage(Some(&direct_cache_usage));
        assert_eq!(converted["input_tokens_details"]["cached_tokens"], 40);
        assert_eq!(converted["cache_read_input_tokens"], 40);

        // #8041 behavior reversal: an explicit 0 is treated as "not reported" and yields to the
        // nested standard field (same rule as usage/parser.rs and the streaming
        // extract_cache_read_tokens); the rebuilt object only mirrors non-zero direct fields, and
        // a stub 0 is no longer propagated.
        let direct_zero = json!({
            "prompt_tokens_details": { "cached_tokens": 12 },
            "cache_read_input_tokens": 0
        });
        let converted = chat_usage_to_responses_usage(Some(&direct_zero));
        assert_eq!(converted["input_tokens_details"]["cached_tokens"], 12);
        assert!(converted.get("cache_read_input_tokens").is_none());

        let invalid_direct = json!({
            "prompt_tokens_details": { "cached_tokens": 12 },
            "cache_read_input_tokens": "invalid"
        });
        let converted = chat_usage_to_responses_usage(Some(&invalid_direct));
        assert_eq!(converted["input_tokens_details"]["cached_tokens"], 12);
        assert!(converted.get("cache_read_input_tokens").is_none());

        let invalid_prompt_details = json!({
            "prompt_tokens_details": { "cached_tokens": "invalid" },
            "input_tokens_details": { "cached_tokens": 7 }
        });
        let converted = chat_usage_to_responses_usage(Some(&invalid_prompt_details));
        assert_eq!(converted["input_tokens_details"]["cached_tokens"], 7);
    }

    #[test]
    fn chat_response_to_responses_maps_text_tool_calls_and_usage() {
        let input = json!({
            "id": "chatcmpl_1",
            "object": "chat.completion",
            "created": 123,
            "model": "gpt-5.4",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "reasoning_content": "I should check the weather before answering.",
                    "content": "Let me check.",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "get_weather",
                            "arguments": "{\"city\":\"Tokyo\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 5,
                "total_tokens": 15,
                "prompt_tokens_details": {"cached_tokens": 3, "cache_write_tokens": 2}
            }
        });

        let result = chat_completion_to_response(input).unwrap();

        assert_eq!(result["id"], "resp_chatcmpl_1");
        assert_eq!(result["status"], "completed");
        assert_eq!(result["output"][0]["type"], "reasoning");
        assert_eq!(
            result["output"][0]["summary"][0]["text"],
            "I should check the weather before answering."
        );
        assert_eq!(result["output"][1]["type"], "message");
        assert_eq!(result["output"][1]["content"][0]["text"], "Let me check.");
        assert_eq!(result["output"][2]["type"], "function_call");
        assert_eq!(result["output"][2]["call_id"], "call_1");
        assert_eq!(
            result["output"][2]["reasoning_content"],
            "I should check the weather before answering."
        );
        assert_eq!(result["usage"]["input_tokens"], 10);
        assert_eq!(result["usage"]["output_tokens"], 5);
        assert_eq!(result["usage"]["input_tokens_details"]["cached_tokens"], 3);
        assert_eq!(
            result["usage"]["input_tokens_details"]["cache_write_tokens"],
            2
        );
    }

    #[test]
    fn chat_response_to_responses_restores_loaded_namespace_tool_call() {
        let request = json!({
            "model": "gpt-5.4",
            "tools": [{"type": "tool_search"}],
            "input": [{
                "type": "tool_search_output",
                "call_id": "call_tool_search_1",
                "status": "completed",
                "execution": "client",
                "tools": [{
                    "type": "namespace",
                    "name": "mcp__codex_apps__gmail",
                    "description": "Find and reference emails from your inbox.",
                    "tools": [{
                        "type": "function",
                        "name": "_search_emails",
                        "description": "Search Gmail for emails matching a query.",
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "query": {"type": "string"},
                                "label_ids": {"type": "array", "items": {"type": "string"}},
                                "max_results": {"type": "integer"}
                            }
                        }
                    }]
                }]
            }]
        });
        let context = build_codex_tool_context_from_request(&request);
        let chat = json!({
            "id": "chatcmpl_gmail",
            "object": "chat.completion",
            "created": 123,
            "model": "gpt-5.4",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_gmail",
                        "type": "function",
                        "function": {
                            "name": "mcp__codex_apps__gmail___search_emails",
                            "arguments": "{\"query\":\"-in:spam -in:trash\",\"label_ids\":[\"UNREAD\"],\"max_results\":5}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });

        let result = chat_completion_to_response_with_context(chat, &context).unwrap();

        assert_eq!(result["output"][0]["type"], "function_call");
        assert_eq!(result["output"][0]["call_id"], "call_gmail");
        assert_eq!(result["output"][0]["namespace"], "mcp__codex_apps__gmail");
        assert_eq!(result["output"][0]["name"], "_search_emails");
        assert_eq!(
            result["output"][0]["arguments"],
            r#"{"label_ids":["UNREAD"],"max_results":5,"query":"-in:spam -in:trash"}"#
        );
    }

    #[test]
    fn chat_response_to_responses_restores_tool_search_call() {
        let request = json!({
            "model": "gpt-5.4",
            "tools": [{"type": "tool_search"}],
            "input": "Find tools."
        });
        let context = build_codex_tool_context_from_request(&request);
        let chat = json!({
            "id": "chatcmpl_tool_search",
            "object": "chat.completion",
            "created": 123,
            "model": "gpt-5.4",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_tool_search_1",
                        "type": "function",
                        "function": {
                            "name": "tool_search",
                            "arguments": "{\"query\":\"Gmail search emails\",\"limit\":10}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });

        let result = chat_completion_to_response_with_context(chat, &context).unwrap();

        assert_eq!(result["output"][0]["type"], "tool_search_call");
        assert_eq!(result["output"][0]["call_id"], "call_tool_search_1");
        assert_eq!(result["output"][0]["execution"], "client");
        assert_eq!(
            result["output"][0]["arguments"]["query"],
            "Gmail search emails"
        );
        assert_eq!(result["output"][0]["arguments"]["limit"], 10);
    }

    #[test]
    fn chat_response_to_responses_restores_custom_tool_call() {
        let request = json!({
            "model": "gpt-5.4",
            "tools": [{"type": "custom", "name": "apply_patch"}],
            "input": "Patch it."
        });
        let context = build_codex_tool_context_from_request(&request);
        let chat = json!({
            "id": "chatcmpl_custom",
            "object": "chat.completion",
            "created": 123,
            "model": "gpt-5.4",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_patch",
                        "type": "function",
                        "function": {
                            "name": "apply_patch",
                            "arguments": "{\"input\":\"*** Begin Patch\\n*** End Patch\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });

        let result = chat_completion_to_response_with_context(chat, &context).unwrap();

        assert_eq!(result["output"][0]["type"], "custom_tool_call");
        assert_eq!(result["output"][0]["id"], "ctc_call_patch");
        assert_eq!(result["output"][0]["call_id"], "call_patch");
        assert_eq!(result["output"][0]["name"], "apply_patch");
        assert_eq!(
            result["output"][0]["input"],
            "*** Begin Patch\n*** End Patch"
        );
    }

    /// #4341 (non-streaming path): when no tool call remains after dropping, the error must be
    /// reported truthfully, instead of returning an empty turn that Codex would treat as normal
    /// completion.
    #[test]
    fn chat_response_with_only_unnamed_tool_call_is_an_error() {
        let chat = json!({
            "id": "chatcmpl_drop",
            "object": "chat.completion",
            "created": 123,
            "model": "kimi-k3",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "让我继续处理这个文件",
                    "tool_calls": [{
                        "id": "call_bad",
                        "type": "function",
                        "function": {"arguments": "{}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });

        let err = chat_completion_to_response_with_context(chat, &CodexToolContext::default())
            .unwrap_err();
        assert!(matches!(err, ProxyError::TransformError(_)));
        assert!(err.to_string().contains("without a function name"));
    }

    /// As long as one legal tool call remains, Codex continues anyway, and behavior is unchanged.
    #[test]
    fn chat_response_keeps_valid_tool_call_beside_unnamed_one() {
        let chat = json!({
            "id": "chatcmpl_mixed",
            "object": "chat.completion",
            "created": 123,
            "model": "kimi-k3",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [
                        {"id": "call_bad", "type": "function", "function": {"arguments": "{}"}},
                        {
                            "id": "call_good",
                            "type": "function",
                            "function": {"name": "exec_command", "arguments": "{\"cmd\":\"ls\"}"}
                        }
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        });

        let result =
            chat_completion_to_response_with_context(chat, &CodexToolContext::default()).unwrap();
        let output = result["output"].as_array().unwrap();

        assert_eq!(output.len(), 1);
        assert_eq!(output[0]["name"], "exec_command");
        assert_eq!(output[0]["call_id"], "call_good");
        assert_eq!(result["status"], "completed");
    }

    /// The legacy `function_call` shape is protected by the same criterion.
    #[test]
    fn chat_response_with_unnamed_legacy_function_call_is_an_error() {
        let chat = json!({
            "id": "chatcmpl_legacy",
            "object": "chat.completion",
            "created": 123,
            "model": "kimi-k3",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "function_call": {"id": "call_legacy", "arguments": "{}"}
                },
                "finish_reason": "function_call"
            }]
        });

        let err = chat_completion_to_response_with_context(chat, &CodexToolContext::default())
            .unwrap_err();
        assert!(matches!(err, ProxyError::TransformError(_)));
    }

    /// `finish_reason=length` is truncation, not "upstream sent malformed data": the attribution
    /// must remain incomplete and must not be reported as tool_call_dropped.
    #[test]
    fn chat_response_truncated_stays_incomplete_instead_of_error() {
        let chat = json!({
            "id": "chatcmpl_trunc",
            "object": "chat.completion",
            "created": 123,
            "model": "kimi-k3",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "我来看看",
                    "tool_calls": [{
                        "id": "call_cut",
                        "type": "function",
                        "function": {"arguments": "{\"pa"}
                    }]
                },
                "finish_reason": "length"
            }]
        });

        let result =
            chat_completion_to_response_with_context(chat, &CodexToolContext::default()).unwrap();
        assert_eq!(result["status"], "incomplete");
        assert_eq!(result["incomplete_details"]["reason"], "max_output_tokens");
    }

    /// A whitespace-only function name must be treated the same as an empty name, otherwise it
    /// would pose as "this turn still has tool calls".
    #[test]
    fn chat_response_whitespace_only_tool_name_is_an_error() {
        let chat = json!({
            "id": "chatcmpl_ws",
            "object": "chat.completion",
            "created": 123,
            "model": "kimi-k3",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_ws",
                        "type": "function",
                        "function": {"name": "   ", "arguments": "{}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });

        let err = chat_completion_to_response_with_context(chat, &CodexToolContext::default())
            .unwrap_err();
        assert!(matches!(err, ProxyError::TransformError(_)));
    }

    /// A plain-text turn (no tool call ever appeared) is not affected by the criterion.
    #[test]
    fn chat_response_text_only_still_completes() {
        let chat = json!({
            "id": "chatcmpl_text",
            "object": "chat.completion",
            "created": 123,
            "model": "kimi-k3",
            "choices": [{
                "message": {"role": "assistant", "content": "完成了"},
                "finish_reason": "stop"
            }]
        });

        let result =
            chat_completion_to_response_with_context(chat, &CodexToolContext::default()).unwrap();
        assert_eq!(result["status"], "completed");
    }

    #[test]
    fn chat_response_to_responses_canonicalizes_json_string_tool_arguments() {
        let input = json!({
            "id": "chatcmpl_args",
            "object": "chat.completion",
            "created": 123,
            "model": "gpt-5.4",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "lookup",
                            "arguments": "{ \"b\": 2, \"a\": 1 }"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });

        let result = chat_completion_to_response(input).unwrap();

        assert_eq!(result["output"][0]["type"], "function_call");
        assert_eq!(result["output"][0]["arguments"], r#"{"a":1,"b":2}"#);
    }

    #[test]
    fn chat_response_to_responses_splits_inline_think_content() {
        let input = json!({
            "id": "chatcmpl_think",
            "object": "chat.completion",
            "created": 123,
            "model": "MiniMax-M2.7",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "<think>\nI should answer with pong.\n</think>\n\npong"
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 20,
                "total_tokens": 30,
                "completion_tokens_details": {"reasoning_tokens": 18}
            }
        });

        let result = chat_completion_to_response(input).unwrap();

        assert_eq!(result["output"][0]["type"], "reasoning");
        assert_eq!(
            result["output"][0]["summary"][0]["text"],
            "I should answer with pong."
        );
        assert_eq!(result["output"][1]["type"], "message");
        assert_eq!(result["output"][1]["content"][0]["text"], "pong");
        assert_eq!(
            result["usage"]["output_tokens_details"]["reasoning_tokens"],
            18
        );
    }

    #[test]
    fn chat_response_length_maps_to_incomplete_response() {
        let input = json!({
            "id": "chatcmpl_2",
            "model": "gpt-5.4",
            "choices": [{
                "message": {"role": "assistant", "content": "partial"},
                "finish_reason": "length"
            }]
        });

        let result = chat_completion_to_response(input).unwrap();

        assert_eq!(result["status"], "incomplete");
        assert_eq!(result["incomplete_details"]["reason"], "max_output_tokens");
    }

    #[test]
    fn chat_error_to_response_error_normalizes_standard_openai_shape() {
        let input = json!({
            "error": {
                "message": "Invalid API key",
                "type": "invalid_request_error",
                "code": "invalid_api_key",
                "param": "api_key"
            }
        });

        let result = chat_error_to_response_error(Some(&input));

        assert_eq!(result["error"]["message"], "Invalid API key");
        assert_eq!(result["error"]["type"], "invalid_request_error");
        assert_eq!(result["error"]["code"], "invalid_api_key");
        assert_eq!(result["error"]["param"], "api_key");
    }

    #[test]
    fn chat_error_to_response_error_normalizes_minimax_base_resp() {
        // MiniMax puts the error inside base_resp, and code is a number rather than a string
        let input = json!({
            "base_resp": {
                "status_code": 2013,
                "status_msg": "invalid params, chat content has invalid message role: system"
            }
        });

        let result = chat_error_to_response_error(Some(&input));

        assert_eq!(
            result["error"]["message"],
            "invalid params, chat content has invalid message role: system"
        );
        assert_eq!(result["error"]["code"], 2013);
        // type is not given explicitly, so it should fall back to upstream_error
        assert_eq!(result["error"]["type"], "upstream_error");
    }

    #[test]
    fn chat_error_to_response_error_handles_plain_text_body() {
        let input = json!("Upstream timeout");

        let result = chat_error_to_response_error(Some(&input));

        assert_eq!(result["error"]["message"], "Upstream timeout");
        assert_eq!(result["error"]["type"], "upstream_error");
        assert!(result["error"]["code"].is_null());
        assert!(result["error"]["param"].is_null());
    }

    #[test]
    fn chat_error_to_response_error_handles_missing_body() {
        let result = chat_error_to_response_error(None);

        assert_eq!(
            result["error"]["message"],
            "Upstream returned an empty error response"
        );
        assert_eq!(result["error"]["type"], "upstream_error");
    }

    #[test]
    fn chat_error_to_response_error_falls_back_to_detail_field() {
        // Some relays put the error in a top-level detail field (common in OpenAI compatibility
        // layers)
        let input = json!({
            "detail": "rate limit exceeded"
        });

        let result = chat_error_to_response_error(Some(&input));

        assert_eq!(result["error"]["message"], "rate limit exceeded");
        assert_eq!(result["error"]["type"], "upstream_error");
    }
    // Regression tests for tool_choice without tools guard
    // https://github.com/farion1231/cc-switch/issues/3557

    #[test]
    fn responses_request_to_chat_drops_tool_choice_when_no_tools() {
        // When tools is absent from the request, tool_choice must be dropped
        // to avoid 503/400 from strict OpenAI-compatible upstreams.
        let input = json!({
            "model": "qwen3-7-max",
            "tool_choice": "auto",
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_none(),
            "tool_choice should be dropped when tools is absent"
        );
        assert!(result.get("tools").is_none(), "tools should be absent");
        assert_eq!(result["model"], "qwen3-7-max");
    }

    #[test]
    fn responses_request_to_chat_drops_tool_choice_when_tools_empty_array() {
        // When tools is an empty array, tool_choice must be dropped.
        let input = json!({
            "model": "gpt-5.4",
            "tools": [],
            "tool_choice": "auto",
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_none(),
            "tool_choice should be dropped when tools is empty"
        );
        assert!(
            result.get("tools").is_none(),
            "tools should be absent when input tools was empty"
        );
    }

    #[test]
    fn responses_request_to_chat_drops_parallel_tool_calls_when_no_tools() {
        // parallel_tool_calls must also be dropped when tools is absent,
        // as it is part of EXTRA_CHAT_PASSTHROUGH_FIELDS.
        let input = json!({
            "model": "gpt-5.4",
            "tool_choice": "auto",
            "parallel_tool_calls": true,
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_none(),
            "tool_choice should be dropped"
        );
        assert!(
            result.get("parallel_tool_calls").is_none(),
            "parallel_tool_calls should be dropped"
        );
        assert!(result.get("tools").is_none(), "tools should be absent");
    }

    #[test]
    fn responses_request_to_chat_drops_tool_choice_when_all_tools_filtered() {
        // When all tools are filtered out (e.g., missing name), tool_choice must be dropped.
        let input = json!({
            "model": "gpt-5.4",
            "tools": [
                {"type": "function"}
            ],
            "tool_choice": "auto",
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_none(),
            "tool_choice should be dropped when all tools filtered"
        );
        assert!(
            result.get("tools").is_none(),
            "tools should be absent when all filtered"
        );
    }

    #[test]
    fn responses_request_to_chat_keeps_tool_choice_when_tools_present() {
        // When tools is present and non-empty, tool_choice must be preserved.
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "function",
                "name": "get_weather",
                "description": "Get weather",
                "parameters": {"type": "object"}
            }],
            "tool_choice": "auto",
            "parallel_tool_calls": true,
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_some(),
            "tool_choice should be kept when tools present"
        );
        assert_eq!(result["tool_choice"], "auto");
        assert!(
            result.get("parallel_tool_calls").is_some(),
            "parallel_tool_calls should be kept"
        );
        assert_eq!(result["parallel_tool_calls"], true);
        assert!(
            result
                .get("tools")
                .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty())),
            "tools should be present"
        );
        assert_eq!(result["tools"][0]["function"]["name"], "get_weather");
    }

    #[test]
    fn responses_request_to_chat_keeps_tool_choice_function_when_tools_present() {
        // When tools is present, function-type tool_choice must be preserved and mapped.
        let input = json!({
            "model": "gpt-5.4",
            "tools": [{
                "type": "function",
                "name": "get_weather",
                "description": "Get weather",
                "parameters": {"type": "object"}
            }],
            "tool_choice": {"type": "function", "name": "get_weather"},
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_some(),
            "tool_choice should be kept"
        );
        assert_eq!(result["tool_choice"]["type"], "function");
        assert_eq!(result["tool_choice"]["function"]["name"], "get_weather");
    }

    #[test]
    fn responses_request_to_chat_no_tool_choice_no_tools_stays_clean() {
        // When neither tool_choice nor tools are present, the output should be clean.
        let input = json!({
            "model": "gpt-5.4",
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_none(),
            "tool_choice should be absent"
        );
        assert!(result.get("tools").is_none(), "tools should be absent");
        assert!(
            result.get("parallel_tool_calls").is_none(),
            "parallel_tool_calls should be absent"
        );
    }

    #[test]
    fn responses_request_to_chat_tool_choice_none_dropped_when_no_tools() {
        // Even tool_choice: "none" should be dropped when tools is absent,
        // because strict upstreams reject the combination regardless of value.
        let input = json!({
            "model": "gpt-5.4",
            "tool_choice": "none",
            "input": "hi"
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_none(),
            "tool_choice 'none' should be dropped when no tools"
        );
    }

    #[test]
    fn responses_request_to_chat_tool_search_output_provides_tools_keeps_tool_choice() {
        // When tool_search_output in input provides tools, tool_choice should be kept.
        let input = json!({
            "model": "gpt-5.4",
            "tool_choice": "auto",
            "input": [{
                "type": "tool_search_output",
                "call_id": "call_ts_1",
                "status": "completed",
                "execution": "client",
                "tools": [{
                    "type": "function",
                    "name": "search_docs",
                    "description": "Search documentation.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "query": {"type": "string"}
                        }
                    }
                }]
            }]
        });

        let result = responses_to_chat_completions(input).unwrap();

        assert!(
            result.get("tool_choice").is_some(),
            "tool_choice should be kept when tool_search_output provides tools"
        );
        assert_eq!(result["tool_choice"], "auto");
        assert!(
            result
                .get("tools")
                .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty())),
            "tools should be present from tool_search_output"
        );
        assert_eq!(result["tools"][0]["function"]["name"], "search_docs");
    }

    #[test]
    fn compaction_request_becomes_tool_free_summary_turn() {
        let own_summary = codex_compaction::encode_compaction_summary("earlier progress");
        let body = json!({
            "model": "kimi-k3",
            "stream": true,
            "input": [
                { "type": "compaction", "id": "cmp_1", "encrypted_content": own_summary },
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "fix bug" }] },
                { "type": "function_call", "call_id": "call_1", "name": "shell", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "call_1", "output": "ok" },
                { "type": "compaction_trigger" }
            ],
            "tools": [{ "type": "function", "name": "shell", "parameters": { "type": "object" } }],
            "tool_choice": "auto",
            "parallel_tool_calls": true
        });
        let result = responses_to_chat_completions(body).unwrap();
        assert!(result.get("tools").is_none());
        assert!(result.get("tool_choice").is_none());
        assert!(result.get("parallel_tool_calls").is_none());

        let messages = result["messages"].as_array().unwrap();
        let first = serde_json::to_string(&messages[0]["content"]).unwrap();
        assert!(first.contains("earlier progress"));
        assert!(first.contains("Another language model started to solve this problem"));
        let last = messages.last().unwrap();
        assert_eq!(last["role"], "user");
        assert!(serde_json::to_string(&last["content"])
            .unwrap()
            .contains("CONTEXT CHECKPOINT COMPACTION"));
        // The tool call history is kept as usual (same shape as a Codex local compaction
        // request).
        assert!(messages.iter().any(|message| message["role"] == "tool"));
    }

    #[test]
    fn foreign_compaction_blob_becomes_readable_note_instead_of_vanishing() {
        let body = json!({
            "model": "kimi-k3",
            "input": [
                { "type": "compaction", "encrypted_content": "gAAAAB-openai-blob" },
                { "type": "context_compaction" },
                { "type": "message", "role": "user", "content": "continue" }
            ]
        });
        let result = responses_to_chat_completions(body).unwrap();
        let rendered = serde_json::to_string(&result["messages"]).unwrap();
        assert!(rendered.contains(codex_compaction::OPAQUE_COMPACTION_NOTE));
        assert!(!rendered.contains("gAAAAB-openai-blob"));
    }
}

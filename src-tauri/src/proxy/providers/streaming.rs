//! Streaming response conversion module
//!
//! Implements the OpenAI SSE → Anthropic SSE format conversion

use super::inline_think::InlineThinkSplitter;
use crate::proxy::sse::{strip_sse_field, take_sse_block};
use bytes::Bytes;
use futures::stream::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Data structures of the OpenAI streaming response
#[derive(Debug, Deserialize)]
struct OpenAIStreamChunk {
    #[serde(default)]
    id: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    delta: Delta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    // OpenRouter/Kimi/others use reasoning, DeepSeek uses reasoning_content
    #[serde(default, alias = "reasoning_content")]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<DeltaToolCall>>,
}

#[derive(Debug, Deserialize, Serialize)]
struct DeltaToolCall {
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "type", default)]
    call_type: Option<String>,
    #[serde(default)]
    function: Option<DeltaFunction>,
}

#[derive(Debug, Deserialize, Serialize)]
struct DeltaFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// Usage information of the OpenAI streaming response (complete version)
#[derive(Debug, Deserialize)]
struct Usage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    /// Some compatible servers return Anthropic-style cache fields directly
    #[serde(default)]
    cache_read_input_tokens: Option<u32>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u32>,
    /// DeepSeek-style documented cache hit field (some relays hard-code the standard fields to a
    /// stub 0 and put the real value only here, #8041)
    #[serde(default)]
    prompt_cache_hit_tokens: Option<u32>,
}

/// Nested token details from OpenAI format
#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: u32,
    #[serde(default)]
    cache_write_tokens: u32,
}

#[derive(Debug, Clone)]
struct ToolBlockState {
    anthropic_index: u32,
    id: String,
    name: String,
    started: bool,
    pending_args: String,
    /// Consecutive whitespace character count — used to detect the Copilot infinite newline bug.
    /// When the consecutive whitespace characters in function call arguments reach the threshold,
    /// the stream is forcibly terminated
    consecutive_whitespace: usize,
    /// Whether it has been aborted because of the infinite whitespace bug
    aborted: bool,
}

/// Consecutive whitespace character threshold for the infinite whitespace bug
const INFINITE_WHITESPACE_THRESHOLD: usize = 500;

fn build_anthropic_usage_json(usage: &Usage) -> Value {
    // OpenAI prompt_tokens includes cache and Anthropic input_tokens does not, so cache_read and
    // cache_creation must be subtracted (the three buckets are mutually exclusive, and input +
    // cache_read + cache_creation == prompt_tokens always holds).
    let cached = extract_cache_read_tokens(usage).unwrap_or(0);
    let cache_creation = extract_cache_write_tokens(usage).unwrap_or(0);
    let input_tokens = usage
        .prompt_tokens
        .saturating_sub(cached)
        .saturating_sub(cache_creation);
    let mut usage_json = json!({
        "input_tokens": input_tokens,
        "output_tokens": usage.completion_tokens
    });
    if cached > 0 {
        usage_json["cache_read_input_tokens"] = json!(cached);
    }
    if cache_creation > 0 {
        usage_json["cache_creation_input_tokens"] = json!(cache_creation);
    }
    usage_json
}

fn default_anthropic_usage_json() -> Value {
    json!({
        "input_tokens": 0,
        "output_tokens": 0
    })
}

fn build_message_delta_event(stop_reason: Option<String>, usage_json: Option<Value>) -> Value {
    let usage = usage_json
        .filter(|usage| usage.is_object())
        .unwrap_or_else(default_anthropic_usage_json);

    json!({
        "type": "message_delta",
        "delta": {
            "stop_reason": stop_reason,
            "stop_sequence": null
        },
        "usage": usage
    })
}

fn sse_event_string(event: Value) -> String {
    format!(
        "event: {}\ndata: {}\n\n",
        event.get("type").and_then(|v| v.as_str()).unwrap_or(""),
        serde_json::to_string(&event).unwrap_or_default()
    )
}

/// Generate the Anthropic SSE event sequence needed for one thinking/text delta (closing the
/// current block first if necessary: content_block_stop? + content_block_start +
/// content_block_delta).
fn non_tool_block_events(
    block_type: &'static str,
    delta: &str,
    next_content_index: &mut u32,
    current_type: &mut Option<&'static str>,
    current_index: &mut Option<u32>,
) -> Vec<String> {
    let mut events = Vec::new();

    if *current_type != Some(block_type) {
        if let Some(index) = current_index.take() {
            events.push(sse_event_string(json!({
                "type": "content_block_stop",
                "index": index
            })));
        }
        let index = *next_content_index;
        *next_content_index += 1;
        let content_block = if block_type == "thinking" {
            json!({"type": "thinking", "thinking": ""})
        } else {
            json!({"type": "text", "text": ""})
        };
        events.push(sse_event_string(json!({
            "type": "content_block_start",
            "index": index,
            "content_block": content_block
        })));
        *current_type = Some(block_type);
        *current_index = Some(index);
    }

    if let Some(index) = *current_index {
        let delta_payload = if block_type == "thinking" {
            json!({"type": "thinking_delta", "thinking": delta})
        } else {
            json!({"type": "text_delta", "text": delta})
        };
        events.push(sse_event_string(json!({
            "type": "content_block_delta",
            "index": index,
            "delta": delta_payload
        })));
    }

    events
}

/// At a terminating boundary ([DONE] / before emitting the terminal events at end of stream),
/// generate the matching content_block_stop for blocks still open: one for the current non-tool
/// block + all tool blocks still open (sorted by index).
/// When finish_reason arrives normally, these blocks have already been closed on that path and
/// this is a no-op; when finish is missing or late deltas arrive after it, this restores the
/// Anthropic protocol invariant that "every content_block_start has a matching
/// content_block_stop".
fn open_block_stop_events(
    current_non_tool_block_index: &mut Option<u32>,
    current_non_tool_block_type: &mut Option<&'static str>,
    open_tool_block_indices: &mut HashSet<u32>,
) -> Vec<String> {
    let mut events = Vec::new();
    if let Some(index) = current_non_tool_block_index.take() {
        events.push(sse_event_string(json!({
            "type": "content_block_stop",
            "index": index
        })));
    }
    *current_non_tool_block_type = None;
    let mut tool_indices: Vec<u32> = open_tool_block_indices.iter().copied().collect();
    tool_indices.sort_unstable();
    for index in tool_indices {
        events.push(sse_event_string(json!({
            "type": "content_block_stop",
            "index": index
        })));
    }
    open_tool_block_indices.clear();
    events
}

/// Create the Anthropic SSE stream
pub fn create_anthropic_sse_stream<E: std::error::Error + Send + 'static>(
    stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send {
    async_stream::stream! {
        let mut buffer = String::new();
        let mut utf8_remainder: Vec<u8> = Vec::new();
        let mut message_id = None;
        let mut current_model = None;
        let mut next_content_index: u32 = 0;
        let mut has_sent_message_start = false;
        // Some upstream providers (such as kimi-k2.6 on OpenRouter) send several SSE chunks
        // carrying finish_reason after tool_use. The Anthropic protocol requires exactly one
        // message_delta per message stream; duplicates make Claude Code abort the connection.
        // Therefore we need:
        // 1) has_emitted_message_delta: deduplicate and handle only the first finish_reason
        // 2) pending_message_delta: cache it and defer sending until [DONE], so that usage is
        // complete
        let mut has_emitted_message_delta = false;
        let mut pending_message_delta: Option<(Option<String>, Option<Value>)> = None;
        let mut has_sent_message_stop = false;
        let mut stream_ended_with_error = false;
        let mut latest_usage: Option<Value> = None;
        let mut current_non_tool_block_type: Option<&'static str> = None;
        let mut current_non_tool_block_index: Option<u32> = None;
        let mut inline_think = InlineThinkSplitter::default();
        let mut tool_blocks_by_index: HashMap<usize, ToolBlockState> = HashMap::new();
        let mut open_tool_block_indices: HashSet<u32> = HashSet::new();

        tokio::pin!(stream);

        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(bytes) => {
                    crate::proxy::sse::append_utf8_safe(&mut buffer, &mut utf8_remainder, &bytes);

                    while let Some(line) = take_sse_block(&mut buffer) {
                        if line.trim().is_empty() {
                            continue;
                        }

                        for l in line.lines() {
                            if let Some(data) = strip_sse_field(l, "data") {
                                if data.trim() == "[DONE]" {
                                    log::debug!("[Claude/OpenRouter] <<< OpenAI SSE: [DONE]");

                                    // End-of-stream boundary: flush the inline think leftovers
                                    // (idempotent; usually already flushed at the earlier
                                    // finish_reason boundary).
                                    let (thinking, text) = inline_think.flush();
                                    for (block_type, delta) in
                                        [("thinking", thinking), ("text", text)]
                                    {
                                        if let Some(delta) = &delta {
                                            for sse_data in non_tool_block_events(
                                                block_type,
                                                delta,
                                                &mut next_content_index,
                                                &mut current_non_tool_block_type,
                                                &mut current_non_tool_block_index,
                                            ) {
                                                yield Ok(Bytes::from(sse_data));
                                            }
                                        }
                                    }

                                    // [DONE] boundary: close blocks still open. When
                                    // finish_reason is missing (some upstreams send only [DONE])
                                    // or late deltas reopened a block after it, there must be a
                                    // matching content_block_stop before the terminal events.
                                    for sse_data in open_block_stop_events(
                                        &mut current_non_tool_block_index,
                                        &mut current_non_tool_block_type,
                                        &mut open_tool_block_indices,
                                    ) {
                                        yield Ok(Bytes::from(sse_data));
                                    }

                                    // The stream ended normally; emit the cached message_delta
                                    // (with complete usage).
                                    if let Some((stop_reason, usage_json)) = pending_message_delta.take() {
                                        let event = build_message_delta_event(stop_reason, usage_json);
                                        let sse_data = format!("event: message_delta\ndata: {}\n\n",
                                            serde_json::to_string(&event).unwrap_or_default());
                                        log::debug!("[Claude/OpenRouter] >>> Anthropic SSE: message_delta (from pending)");
                                        yield Ok(Bytes::from(sse_data));
                                    }

                                    let event = json!({"type": "message_stop"});
                                    let sse_data = format!("event: message_stop\ndata: {}\n\n",
                                        serde_json::to_string(&event).unwrap_or_default());
                                    log::debug!("[Claude/OpenRouter] >>> Anthropic SSE: message_stop");
                                    yield Ok(Bytes::from(sse_data));
                                    has_sent_message_stop = true;
                                    continue;
                                }

                                if let Ok(chunk) = serde_json::from_str::<OpenAIStreamChunk>(data) {
                                    log::debug!("[Claude/OpenRouter] <<< SSE chunk received");

                                    if message_id.is_none() && !chunk.id.is_empty() {
                                        message_id = Some(chunk.id.clone());
                                    }
                                    if current_model.is_none() && !chunk.model.is_empty() {
                                        current_model = Some(chunk.model.clone());
                                    }

                                    let chunk_usage_json =
                                        chunk.usage.as_ref().map(build_anthropic_usage_json);
                                    if let Some(usage_json) = &chunk_usage_json {
                                        latest_usage = Some(usage_json.clone());
                                        if let Some((_, pending_usage)) = pending_message_delta.as_mut() {
                                            *pending_usage = Some(usage_json.clone());
                                        }
                                    }

                                    if let Some(choice) = chunk.choices.first() {
                                        if !has_sent_message_start {
                                            // Build usage with cache tokens if available from first chunk
                                            let mut start_usage = json!({
                                                "input_tokens": 0,
                                                "output_tokens": 0
                                            });
                                            if let Some(u) = &chunk.usage {
                                                let cached = extract_cache_read_tokens(u).unwrap_or(0);
                                                let cache_creation =
                                                    extract_cache_write_tokens(u).unwrap_or(0);
                                                let input = u
                                                    .prompt_tokens
                                                    .saturating_sub(cached)
                                                    .saturating_sub(cache_creation);
                                                start_usage["input_tokens"] = json!(input);
                                                if cached > 0 {
                                                    start_usage["cache_read_input_tokens"] = json!(cached);
                                                }
                                                if cache_creation > 0 {
                                                    start_usage["cache_creation_input_tokens"] =
                                                        json!(cache_creation);
                                                }
                                            }

                                            let event = json!({
                                                "type": "message_start",
                                                "message": {
                                                    "id": message_id.clone().unwrap_or_default(),
                                                    "type": "message",
                                                    "role": "assistant",
                                                    "model": current_model.clone().unwrap_or_default(),
                                                    "usage": start_usage
                                                }
                                            });
                                            let sse_data = format!("event: message_start\ndata: {}\n\n",
                                                serde_json::to_string(&event).unwrap_or_default());
                                            yield Ok(Bytes::from(sse_data));
                                            has_sent_message_start = true;
                                        }

                                        // Handle reasoning (thinking)
                                        // Some upstreams always populate reasoning_content,
                                        // carrying an empty string even while emitting body text.
                                        // An empty value would match Some("") and enter this
                                        // branch, rewriting current_non_tool_block_type in turns
                                        // with the content branch below, so that within a single
                                        // chunk the text/thinking blocks are repeatedly closed
                                        // and reopened and the body text is fragmented.
                                        // The non-streaming path openai_to_anthropic already
                                        // applies the same empty-value filter to
                                        // reasoning_content, and this stays consistent with it
                                        // (and also symmetric with !content.is_empty() in the
                                        // content branch below).
                                        if let Some(reasoning) = choice
                                            .delta
                                            .reasoning
                                            .as_ref()
                                            .filter(|r| !r.is_empty())
                                        {
                                            for sse_data in non_tool_block_events(
                                                "thinking",
                                                reasoning,
                                                &mut next_content_index,
                                                &mut current_non_tool_block_type,
                                                &mut current_non_tool_block_index,
                                            ) {
                                                yield Ok(Bytes::from(sse_data));
                                            }
                                        }

                                        // Handle text content. A <think>/<thinking> block inlined
                                        // at the start of the stream in content (Chat-compatible
                                        // upstreams such as the DeepSeek family and MiniMax M3)
                                        // is first stripped out as thinking, and the remaining
                                        // body is emitted by the original logic.
                                        if let Some(content) = &choice.delta.content {
                                            if !content.is_empty() {
                                                let (thinking, text) = inline_think.push(content);
                                                for (block_type, delta) in
                                                    [("thinking", thinking), ("text", text)]
                                                {
                                                    if let Some(delta) = &delta {
                                                        for sse_data in non_tool_block_events(
                                                            block_type,
                                                            delta,
                                                            &mut next_content_index,
                                                            &mut current_non_tool_block_type,
                                                            &mut current_non_tool_block_index,
                                                        ) {
                                                            yield Ok(Bytes::from(sse_data));
                                                        }
                                                    }
                                                }
                                            }
                                        }

                                        // Handle tool calls
                                        if let Some(tool_calls) = &choice.delta.tool_calls {
                                            if !tool_calls.is_empty() {
                                                // Tool call boundary: flush the inline think
                                                // leftovers before closing blocks.
                                                // If they were only emitted at finish_reason,
                                                // this content would open its block after the
                                                // tool block had been opened, reversing the order
                                                // and overlapping blocks.
                                                let (thinking, text) = inline_think.flush();
                                                for (block_type, delta) in
                                                    [("thinking", thinking), ("text", text)]
                                                {
                                                    if let Some(delta) = &delta {
                                                        for sse_data in non_tool_block_events(
                                                            block_type,
                                                            delta,
                                                            &mut next_content_index,
                                                            &mut current_non_tool_block_type,
                                                            &mut current_non_tool_block_index,
                                                        ) {
                                                            yield Ok(Bytes::from(sse_data));
                                                        }
                                                    }
                                                }

                                                if let Some(index) = current_non_tool_block_index.take() {
                                                    let event = json!({
                                                        "type": "content_block_stop",
                                                        "index": index
                                                    });
                                                    let sse_data = format!("event: content_block_stop\ndata: {}\n\n",
                                                        serde_json::to_string(&event).unwrap_or_default());
                                                    yield Ok(Bytes::from(sse_data));
                                                }
                                                current_non_tool_block_type = None;

                                                for tool_call in tool_calls {
                                                    let (
                                                        anthropic_index,
                                                        id,
                                                        name,
                                                        should_start,
                                                        pending_after_start,
                                                        immediate_delta,
                                                    ) = {
                                                        let state = tool_blocks_by_index
                                                            .entry(tool_call.index)
                                                            .or_insert_with(|| {
                                                                let index = next_content_index;
                                                                next_content_index += 1;
                                                                ToolBlockState {
                                                                    anthropic_index: index,
                                                                    id: String::new(),
                                                                    name: String::new(),
                                                                    started: false,
                                                                    pending_args: String::new(),
                                                                    consecutive_whitespace: 0,
                                                                    aborted: false,
                                                                }
                                                            });

                                                        // If this tool call has already been
                                                        // aborted (infinite whitespace bug), skip
                                                        // the rest of the processing
                                                        if state.aborted {
                                                            continue;
                                                        }

                                                        if let Some(id) = &tool_call.id {
                                                            state.id = id.clone();
                                                        }
                                                        if let Some(function) = &tool_call.function {
                                                            if let Some(name) = &function.name {
                                                                state.name = name.clone();
                                                            }
                                                        }

                                                        let should_start =
                                                            !state.started
                                                                && !state.id.is_empty()
                                                                && !state.name.is_empty();
                                                        if should_start {
                                                            state.started = true;
                                                        }
                                                        let pending_after_start = if should_start
                                                            && !state.pending_args.is_empty()
                                                        {
                                                            Some(std::mem::take(&mut state.pending_args))
                                                        } else {
                                                            None
                                                        };
                                                        let args_delta = tool_call
                                                            .function
                                                            .as_ref()
                                                            .and_then(|f| f.arguments.clone());
                                                        let immediate_delta = if let Some(args) = args_delta {
                                                            // Infinite whitespace bug detection: track
                                                            // consecutive whitespace characters
                                                            for ch in args.chars() {
                                                                if ch.is_whitespace() {
                                                                    state.consecutive_whitespace += 1;
                                                                } else {
                                                                    state.consecutive_whitespace = 0;
                                                                }
                                                            }
                                                            if state.consecutive_whitespace >= INFINITE_WHITESPACE_THRESHOLD {
                                                                log::warn!(
                                                                    "[Copilot] 检测到无限空白 bug (tool: {}), 中止此 tool call 流",
                                                                    state.name
                                                                );
                                                                state.aborted = true;
                                                                None
                                                            } else if state.started {
                                                                Some(args)
                                                            } else {
                                                                state.pending_args.push_str(&args);
                                                                None
                                                            }
                                                        } else {
                                                            None
                                                        };
                                                        (
                                                            state.anthropic_index,
                                                            state.id.clone(),
                                                            state.name.clone(),
                                                            should_start,
                                                            pending_after_start,
                                                            immediate_delta,
                                                        )
                                                    };

                                                    if should_start {
                                                        let event = json!({
                                                            "type": "content_block_start",
                                                            "index": anthropic_index,
                                                            "content_block": {
                                                                "type": "tool_use",
                                                                "id": id,
                                                                "name": name
                                                            }
                                                        });
                                                        let sse_data = format!("event: content_block_start\ndata: {}\n\n",
                                                            serde_json::to_string(&event).unwrap_or_default());
                                                        yield Ok(Bytes::from(sse_data));
                                                        open_tool_block_indices.insert(anthropic_index);
                                                    }

                                                    if let Some(args) = pending_after_start {
                                                        let event = json!({
                                                            "type": "content_block_delta",
                                                            "index": anthropic_index,
                                                            "delta": {
                                                                "type": "input_json_delta",
                                                                "partial_json": args
                                                            }
                                                        });
                                                        let sse_data = format!("event: content_block_delta\ndata: {}\n\n",
                                                            serde_json::to_string(&event).unwrap_or_default());
                                                        yield Ok(Bytes::from(sse_data));
                                                    }

                                                    if let Some(args) = immediate_delta {
                                                        let event = json!({
                                                            "type": "content_block_delta",
                                                            "index": anthropic_index,
                                                            "delta": {
                                                                "type": "input_json_delta",
                                                                "partial_json": args
                                                            }
                                                        });
                                                        let sse_data = format!("event: content_block_delta\ndata: {}\n\n",
                                                            serde_json::to_string(&event).unwrap_or_default());
                                                        yield Ok(Bytes::from(sse_data));
                                                    }
                                                }
                                            }
                                        }

                                        // Handle finish_reason.
                                        // Note: some OpenRouter providers send several chunks
                                        // carrying finish_reason (the first has null usage, and
                                        // it is only filled in later). Here we only cache it
                                        // without sending immediately, and emit it once at [DONE]
                                        // or at end of stream, ensuring that usage is complete
                                        // and sent only once.
                                        if let Some(finish_reason) = &choice.finish_reason {
                                            let stop_reason = map_stop_reason(Some(finish_reason));
                                            let usage_json =
                                                chunk_usage_json.clone().or_else(|| latest_usage.clone());

                                            if has_emitted_message_delta {
                                                // Update the usage of the cached message_delta
                                                // (if there is more complete usage)
                                                if let (Some((_, ref mut usage)), Some(uj)) = (&mut pending_message_delta, usage_json) {
                                                    *usage = Some(uj);
                                                }
                                                continue;
                                            }
                                            has_emitted_message_delta = true;

                                            // finish_reason boundary: flush the inline think
                                            // leftovers (an unclosed think block is emitted as
                                            // thinking content), then close all blocks together.
                                            let (thinking, text) = inline_think.flush();
                                            for (block_type, delta) in
                                                [("thinking", thinking), ("text", text)]
                                            {
                                                if let Some(delta) = &delta {
                                                    for sse_data in non_tool_block_events(
                                                        block_type,
                                                        delta,
                                                        &mut next_content_index,
                                                        &mut current_non_tool_block_type,
                                                        &mut current_non_tool_block_index,
                                                    ) {
                                                        yield Ok(Bytes::from(sse_data));
                                                    }
                                                }
                                            }

                                            if let Some(index) = current_non_tool_block_index.take() {
                                                let event = json!({
                                                    "type": "content_block_stop",
                                                    "index": index
                                                });
                                                let sse_data = format!("event: content_block_stop\ndata: {}\n\n",
                                                    serde_json::to_string(&event).unwrap_or_default());
                                                yield Ok(Bytes::from(sse_data));
                                            }
                                            current_non_tool_block_type = None;

                                            // Late start for blocks that accumulated args before id/name arrived.
                                            let mut late_tool_starts: Vec<(u32, String, String, String)> =
                                                Vec::new();
                                            for (tool_idx, state) in tool_blocks_by_index.iter_mut() {
                                                if state.started {
                                                    continue;
                                                }
                                                let has_payload = !state.pending_args.is_empty()
                                                    || !state.id.is_empty()
                                                    || !state.name.is_empty();
                                                if !has_payload {
                                                    continue;
                                                }
                                                let fallback_id = if state.id.is_empty() {
                                                    format!("tool_call_{tool_idx}")
                                                } else {
                                                    state.id.clone()
                                                };
                                                let fallback_name = if state.name.is_empty() {
                                                    "unknown_tool".to_string()
                                                } else {
                                                    state.name.clone()
                                                };
                                                state.started = true;
                                                let pending = std::mem::take(&mut state.pending_args);
                                                late_tool_starts.push((
                                                    state.anthropic_index,
                                                    fallback_id,
                                                    fallback_name,
                                                    pending,
                                                ));
                                            }
                                            late_tool_starts.sort_unstable_by_key(|(index, _, _, _)| *index);
                                            for (index, id, name, pending) in late_tool_starts {
                                                let event = json!({
                                                    "type": "content_block_start",
                                                    "index": index,
                                                    "content_block": {
                                                        "type": "tool_use",
                                                        "id": id,
                                                        "name": name
                                                    }
                                                });
                                                let sse_data = format!("event: content_block_start\ndata: {}\n\n",
                                                    serde_json::to_string(&event).unwrap_or_default());
                                                yield Ok(Bytes::from(sse_data));
                                                open_tool_block_indices.insert(index);
                                                if !pending.is_empty() {
                                                    let delta_event = json!({
                                                        "type": "content_block_delta",
                                                        "index": index,
                                                        "delta": {
                                                            "type": "input_json_delta",
                                                            "partial_json": pending
                                                        }
                                                    });
                                                    let delta_sse = format!("event: content_block_delta\ndata: {}\n\n",
                                                        serde_json::to_string(&delta_event).unwrap_or_default());
                                                    yield Ok(Bytes::from(delta_sse));
                                                }
                                            }

                                            if !open_tool_block_indices.is_empty() {
                                                let mut tool_indices: Vec<u32> =
                                                    open_tool_block_indices.iter().copied().collect();
                                                tool_indices.sort_unstable();
                                                for index in tool_indices {
                                                    let event = json!({
                                                        "type": "content_block_stop",
                                                        "index": index
                                                    });
                                                    let sse_data = format!("event: content_block_stop\ndata: {}\n\n",
                                                        serde_json::to_string(&event).unwrap_or_default());
                                                    yield Ok(Bytes::from(sse_data));
                                                }
                                                open_tool_block_indices.clear();
                                            }

                                            // Cache message_delta and send it at [DONE] (to
                                            // collect the complete usage)
                                            pending_message_delta = Some((stop_reason, usage_json));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    log::error!("Stream error: {e}");
                    stream_ended_with_error = true;
                    // The error path flushes the inline think leftovers too: first emit the
                    // payload already received, then finish with an error event, without faking a
                    // successful terminal event.
                    let (thinking, text) = inline_think.flush();
                    for (block_type, delta) in [("thinking", thinking), ("text", text)] {
                        if let Some(delta) = &delta {
                            for sse_data in non_tool_block_events(
                                block_type,
                                delta,
                                &mut next_content_index,
                                &mut current_non_tool_block_type,
                                &mut current_non_tool_block_index,
                            ) {
                                yield Ok(Bytes::from(sse_data));
                            }
                        }
                    }
                    let error_event = json!({
                        "type": "error",
                        "error": {
                            "type": "stream_error",
                            "message": format!("Stream error: {e}")
                        }
                    });
                    let sse_data = format!("event: error\ndata: {}\n\n",
                        serde_json::to_string(&error_event).unwrap_or_default());
                    yield Ok(Bytes::from(sse_data));
                    break;
                }
            }
        }

        // A natural end of stream (including upstream truncation with no finish_reason/[DONE])
        // also flushes the inline think leftovers: content already received must be emitted and
        // must not be left in the buffer and discarded as a whole.
        let (thinking, text) = inline_think.flush();
        for (block_type, delta) in [("thinking", thinking), ("text", text)] {
            if let Some(delta) = &delta {
                for sse_data in non_tool_block_events(
                    block_type,
                    delta,
                    &mut next_content_index,
                    &mut current_non_tool_block_type,
                    &mut current_non_tool_block_index,
                ) {
                    yield Ok(Bytes::from(sse_data));
                }
            }
        }

        // When the stream ends naturally without receiving [DONE], make sure the cached
        // message_delta and message_stop are sent.
        // If the upstream has explicitly reported an error, keep only the error event, to avoid
        // disguising a failure as a successful completion.
        // A pure truncation without finish_reason sends no terminal events (the existing
        // approach) and does not close blocks here either.
        if !stream_ended_with_error {
            let emitted_pending_message_delta = if let Some((stop_reason, usage_json)) =
                pending_message_delta.take()
            {
                // Close blocks still open before emitting the terminal events (the case where
                // late deltas reopen a block after finish has been handled).
                for sse_data in open_block_stop_events(
                    &mut current_non_tool_block_index,
                    &mut current_non_tool_block_type,
                    &mut open_tool_block_indices,
                ) {
                    yield Ok(Bytes::from(sse_data));
                }
                let event = build_message_delta_event(stop_reason, usage_json);
                let sse_data = format!("event: message_delta\ndata: {}\n\n",
                    serde_json::to_string(&event).unwrap_or_default());
                log::debug!("[Claude/OpenRouter] >>> Anthropic SSE: message_delta (at stream end)");
                yield Ok(Bytes::from(sse_data));
                true
            } else {
                false
            };

            if emitted_pending_message_delta && !has_sent_message_stop {
                let event = json!({"type": "message_stop"});
                let sse_data = format!("event: message_stop\ndata: {}\n\n",
                    serde_json::to_string(&event).unwrap_or_default());
                log::debug!("[Claude/OpenRouter] >>> Anthropic SSE: message_stop (at stream end)");
                yield Ok(Bytes::from(sse_data));
            }
        }
    }
}

/// Extract cache_read tokens from Usage, checking both direct field and nested details.
/// Each link requires "present and non-zero": an explicit 0 is treated as not reported and the
/// search continues (#8041: some relays hard-code the earlier fields to a stub 0 and the real
/// value is only in a lower-priority field); if all are 0/missing, the result is still 0.
fn extract_cache_read_tokens(usage: &Usage) -> Option<u32> {
    fn provided_nonzero(value: Option<u32>) -> Option<u32> {
        value.filter(|&tokens| tokens > 0)
    }
    // Direct field takes priority (compatible servers), then the OpenAI standard
    // nested details, then the documented DeepSeek cache-hit field as last fallback.
    provided_nonzero(usage.cache_read_input_tokens)
        .or_else(|| {
            usage
                .prompt_tokens_details
                .as_ref()
                .and_then(|details| provided_nonzero(Some(details.cached_tokens)))
        })
        .or_else(|| provided_nonzero(usage.prompt_cache_hit_tokens))
}

/// Extract cache-write tokens from direct compatibility fields or OpenAI details.
fn extract_cache_write_tokens(usage: &Usage) -> Option<u32> {
    if let Some(value) = usage.cache_creation_input_tokens {
        return Some(value);
    }
    usage
        .prompt_tokens_details
        .as_ref()
        .map(|details| details.cache_write_tokens)
        .filter(|value| *value > 0)
}

/// Map the stop reason
fn map_stop_reason(finish_reason: Option<&str>) -> Option<String> {
    finish_reason.map(|r| {
        match r {
            "tool_calls" | "function_call" => "tool_use",
            "stop" => "end_turn",
            "length" => "max_tokens",
            "content_filter" => "end_turn",
            other => {
                log::warn!("[Claude/OpenRouter] Unknown finish_reason in streaming: {other}");
                "end_turn"
            }
        }
        .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::stream;
    use futures::StreamExt;
    use serde_json::Value;
    use std::collections::HashMap;

    async fn collect_anthropic_events(input: &str) -> Vec<Value> {
        let upstream = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            input.as_bytes().to_vec(),
        ))]);
        let converted = create_anthropic_sse_stream(upstream);
        let chunks: Vec<_> = converted.collect().await;
        let merged = chunks
            .into_iter()
            .map(|chunk| String::from_utf8_lossy(chunk.unwrap().as_ref()).to_string())
            .collect::<String>();

        merged
            .split("\n\n")
            .filter_map(|block| {
                let data = block
                    .lines()
                    .find_map(|line| strip_sse_field(line, "data"))?;
                serde_json::from_str::<Value>(data).ok()
            })
            .collect()
    }

    fn event_type(event: &Value) -> Option<&str> {
        event.get("type").and_then(|v| v.as_str())
    }

    /// Collect and concatenate the text field of one kind of content_block_delta, used to assert
    /// the final content of the streamed deltas.
    fn collect_delta_text(events: &[Value], delta_type: &str, field: &str) -> String {
        events
            .iter()
            .filter(|event| {
                event_type(event) == Some("content_block_delta")
                    && event.pointer("/delta/type").and_then(|v| v.as_str()) == Some(delta_type)
            })
            .map(|event| {
                event
                    .pointer(field)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    }

    #[tokio::test]
    async fn test_tool_call_with_mixed_sse_line_endings() {
        let input = concat!(
            "data: {\"id\":\"chatcmpl_mixed\",\"model\":\"test-model\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"README.md\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        for delimiter in ["\n\r\n", "\r\n\n"] {
            let input = input.replace("\n\n", delimiter);
            for parts in [
                vec![input.clone()],
                input.chars().map(|c| c.to_string()).collect(),
            ] {
                let events = collect_events(parts).await;
                let tool_start = events.iter().find(|event| {
                    event_type(event) == Some("content_block_start")
                        && event["content_block"]["type"] == "tool_use"
                });
                let tool_start = tool_start.expect("mixed delimiters must preserve the tool call");
                assert_eq!(tool_start["content_block"]["id"], "call_0");
                assert_eq!(tool_start["content_block"]["name"], "read_file");
                let arguments =
                    collect_delta_text(&events, "input_json_delta", "/delta/partial_json");
                assert_eq!(
                    serde_json::from_str::<Value>(&arguments).unwrap(),
                    json!({"path": "README.md"})
                );
                assert!(events.iter().any(|event| {
                    event_type(event) == Some("message_delta")
                        && event["delta"]["stop_reason"] == "tool_use"
                }));
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| event_type(event) == Some("message_stop"))
                        .count(),
                    1
                );
            }
        }
    }

    #[test]
    fn test_map_stop_reason_legacy_and_filtered_values() {
        assert_eq!(
            map_stop_reason(Some("function_call")),
            Some("tool_use".to_string())
        );
        assert_eq!(
            map_stop_reason(Some("content_filter")),
            Some("end_turn".to_string())
        );
    }

    #[tokio::test]
    async fn test_streaming_tool_calls_routed_by_index() {
        let input = concat!(
            "data: {\"id\":\"chatcmpl_1\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"first_tool\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_1\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"second_tool\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_1\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"{\\\"b\\\":2}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_1\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"a\\\":1}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_1\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":4}}\n\n",
            "data: [DONE]\n\n"
        );

        let upstream = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            input.as_bytes().to_vec(),
        ))]);
        let converted = create_anthropic_sse_stream(upstream);
        let chunks: Vec<_> = converted.collect().await;

        let merged = chunks
            .into_iter()
            .map(|chunk| String::from_utf8_lossy(chunk.unwrap().as_ref()).to_string())
            .collect::<String>();

        let events: Vec<Value> = merged
            .split("\n\n")
            .filter_map(|block| {
                let data = block
                    .lines()
                    .find_map(|line| strip_sse_field(line, "data"))?;
                serde_json::from_str::<Value>(data).ok()
            })
            .collect();

        let mut tool_index_by_call: HashMap<String, u64> = HashMap::new();
        for event in &events {
            if event.get("type").and_then(|v| v.as_str()) == Some("content_block_start")
                && event
                    .pointer("/content_block/type")
                    .and_then(|v| v.as_str())
                    == Some("tool_use")
            {
                if let (Some(call_id), Some(index)) = (
                    event.pointer("/content_block/id").and_then(|v| v.as_str()),
                    event.get("index").and_then(|v| v.as_u64()),
                ) {
                    tool_index_by_call.insert(call_id.to_string(), index);
                }
            }
        }

        assert_eq!(tool_index_by_call.len(), 2);
        assert_ne!(
            tool_index_by_call.get("call_0"),
            tool_index_by_call.get("call_1")
        );

        let deltas: Vec<(u64, String)> = events
            .iter()
            .filter(|event| {
                event.get("type").and_then(|v| v.as_str()) == Some("content_block_delta")
                    && event.pointer("/delta/type").and_then(|v| v.as_str())
                        == Some("input_json_delta")
            })
            .filter_map(|event| {
                let index = event.get("index").and_then(|v| v.as_u64())?;
                let partial_json = event
                    .pointer("/delta/partial_json")
                    .and_then(|v| v.as_str())?
                    .to_string();
                Some((index, partial_json))
            })
            .collect();

        assert_eq!(deltas.len(), 2);
        let second_idx = deltas
            .iter()
            .find_map(|(index, payload)| (payload == "{\"b\":2}").then_some(*index))
            .unwrap();
        let first_idx = deltas
            .iter()
            .find_map(|(index, payload)| (payload == "{\"a\":1}").then_some(*index))
            .unwrap();

        assert_eq!(second_idx, *tool_index_by_call.get("call_1").unwrap());
        assert_eq!(first_idx, *tool_index_by_call.get("call_0").unwrap());

        assert!(events.iter().any(|event| {
            event.get("type").and_then(|v| v.as_str()) == Some("message_delta")
                && event.pointer("/delta/stop_reason").and_then(|v| v.as_str()) == Some("tool_use")
        }));
    }

    #[tokio::test]
    async fn test_streaming_delays_tool_start_until_id_and_name_ready() {
        let input = concat!(
            "data: {\"id\":\"chatcmpl_2\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"a\\\":\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_2\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"first_tool\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_2\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"1}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_2\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );

        let upstream = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            input.as_bytes().to_vec(),
        ))]);
        let converted = create_anthropic_sse_stream(upstream);
        let chunks: Vec<_> = converted.collect().await;
        let merged = chunks
            .into_iter()
            .map(|chunk| String::from_utf8_lossy(chunk.unwrap().as_ref()).to_string())
            .collect::<String>();

        let events: Vec<Value> = merged
            .split("\n\n")
            .filter_map(|block| {
                let data = block
                    .lines()
                    .find_map(|line| strip_sse_field(line, "data"))?;
                serde_json::from_str::<Value>(data).ok()
            })
            .collect();

        let starts: Vec<&Value> = events
            .iter()
            .filter(|event| {
                event.get("type").and_then(|v| v.as_str()) == Some("content_block_start")
                    && event
                        .pointer("/content_block/type")
                        .and_then(|v| v.as_str())
                        == Some("tool_use")
            })
            .collect();
        assert_eq!(starts.len(), 1);
        assert_eq!(
            starts[0]
                .pointer("/content_block/id")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
            "call_0"
        );
        assert_eq!(
            starts[0]
                .pointer("/content_block/name")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
            "first_tool"
        );

        let deltas: Vec<&str> = events
            .iter()
            .filter(|event| {
                event.get("type").and_then(|v| v.as_str()) == Some("content_block_delta")
                    && event.pointer("/delta/type").and_then(|v| v.as_str())
                        == Some("input_json_delta")
            })
            .filter_map(|event| {
                event
                    .pointer("/delta/partial_json")
                    .and_then(|v| v.as_str())
            })
            .collect();
        assert!(deltas.contains(&"{\"a\":"));
        assert!(deltas.contains(&"1}"));
    }

    #[tokio::test]
    async fn test_streaming_chinese_split_across_chunks_no_replacement_chars() {
        // "你好" (hello) split across two TCP chunks inside a streaming text delta.
        // Before the fix, from_utf8_lossy would produce U+FFFD for each half.
        let full = concat!(
            "data: {\"id\":\"chatcmpl_3\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_3\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );
        let bytes = full.as_bytes();

        // Find "你" (you) in the byte stream and split inside it
        let ni_start = bytes.windows(3).position(|w| w == "你".as_bytes()).unwrap();
        let split_point = ni_start + 1; // split after first byte of "你" (you)

        let chunk1 = Bytes::from(bytes[..split_point].to_vec());
        let chunk2 = Bytes::from(bytes[split_point..].to_vec());

        let upstream = stream::iter(vec![
            Ok::<_, std::io::Error>(chunk1),
            Ok::<_, std::io::Error>(chunk2),
        ]);
        let converted = create_anthropic_sse_stream(upstream);
        let chunks: Vec<_> = converted.collect().await;

        let merged = chunks
            .into_iter()
            .map(|chunk| String::from_utf8_lossy(chunk.unwrap().as_ref()).to_string())
            .collect::<String>();

        // Must contain the original Chinese characters, not replacement chars
        assert!(
            merged.contains("你好"),
            "expected '你好' in output, got replacement chars (U+FFFD)"
        );
        assert!(
            !merged.contains('\u{FFFD}'),
            "output must not contain U+FFFD replacement characters"
        );
    }

    #[tokio::test]
    async fn test_duplicate_finish_reason_emits_only_one_message_delta() {
        // Simulates OpenRouter behavior where two chunks carry finish_reason:
        // first with null usage, second with populated usage.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_dup\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"id\":\"chatcmpl_dup\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
            "data: [DONE]\n\n"
        );

        let upstream = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            input.as_bytes().to_vec(),
        ))]);
        let converted = create_anthropic_sse_stream(upstream);
        let chunks: Vec<_> = converted.collect().await;

        let merged = chunks
            .into_iter()
            .map(|chunk| String::from_utf8_lossy(chunk.unwrap().as_ref()).to_string())
            .collect::<String>();

        let events: Vec<Value> = merged
            .split("\n\n")
            .filter_map(|block| {
                let data = block
                    .lines()
                    .find_map(|line| strip_sse_field(line, "data"))?;
                serde_json::from_str::<Value>(data).ok()
            })
            .collect();

        let message_deltas: Vec<&Value> = events
            .iter()
            .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("message_delta"))
            .collect();

        assert_eq!(
            message_deltas.len(),
            1,
            "duplicate finish_reason chunks must produce exactly one message_delta, got {}: {:?}",
            message_deltas.len(),
            message_deltas
        );

        assert_eq!(message_deltas[0]["usage"]["input_tokens"], 10);
        assert_eq!(message_deltas[0]["usage"]["output_tokens"], 5);

        let message_stops = events
            .iter()
            .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("message_stop"))
            .count();
        assert_eq!(message_stops, 1, "message_stop must only be emitted once");
    }

    #[tokio::test]
    async fn test_usage_only_chunk_after_finish_reason_updates_message_delta_usage() {
        let input = concat!(
            "data: {\"id\":\"chatcmpl_split\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tool-0924\",\"type\":\"function\",\"function\":{\"name\":\"Bash\",\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_split\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":13312,\"completion_tokens\":79,\"prompt_tokens_details\":{\"cached_tokens\":100}}}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;
        let message_deltas: Vec<&Value> = events
            .iter()
            .filter(|event| event_type(event) == Some("message_delta"))
            .collect();
        let message_stops = events
            .iter()
            .filter(|event| event_type(event) == Some("message_stop"))
            .count();

        assert_eq!(message_deltas.len(), 1);
        assert_eq!(message_stops, 1);

        let message_delta = message_deltas[0];
        assert_eq!(
            message_delta
                .pointer("/delta/stop_reason")
                .and_then(|v| v.as_str()),
            Some("tool_use")
        );
        assert_eq!(
            message_delta
                .pointer("/usage/input_tokens")
                .and_then(|v| v.as_u64()),
            Some(13212)
        );
        assert_eq!(
            message_delta
                .pointer("/usage/output_tokens")
                .and_then(|v| v.as_u64()),
            Some(79)
        );
        assert_eq!(
            message_delta
                .pointer("/usage/cache_read_input_tokens")
                .and_then(|v| v.as_u64()),
            Some(100)
        );
    }

    #[tokio::test]
    async fn test_usage_chunk_subtracts_cache_read_and_creation_from_input() {
        // prompt_tokens(1000) includes cache_read(600) and cache_creation(300); after conversion
        // to Anthropic, input should be fresh, with conservation: input(100) + cache_read(600) +
        // cache_creation(300) == prompt(1000).
        let input = concat!(
            "data: {\"id\":\"chatcmpl_cc\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tool-1\",\"type\":\"function\",\"function\":{\"name\":\"Bash\",\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_cc\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":50,\"prompt_tokens_details\":{\"cached_tokens\":600,\"cache_write_tokens\":300}}}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;
        let message_delta = events
            .iter()
            .find(|event| event_type(event) == Some("message_delta"))
            .expect("should emit message_delta with usage");

        // fresh input = 1000 - 600 - 300 = 100
        assert_eq!(
            message_delta
                .pointer("/usage/input_tokens")
                .and_then(|v| v.as_u64()),
            Some(100)
        );
        assert_eq!(
            message_delta
                .pointer("/usage/cache_read_input_tokens")
                .and_then(|v| v.as_u64()),
            Some(600)
        );
        assert_eq!(
            message_delta
                .pointer("/usage/cache_creation_input_tokens")
                .and_then(|v| v.as_u64()),
            Some(300)
        );
    }

    #[tokio::test]
    async fn test_usage_chunk_stub_zero_cache_read_falls_through_to_deepseek_hit_tokens() {
        // #8041 reporter's payload: the relay hard-codes the first link cache_read_input_tokens
        // to a stub 0, and the real value is only in prompt_cache_hit_tokens. An explicit 0 is
        // treated as "not reported" and the search continues; Some(0) must not short-circuit the
        // candidate chain. With cache_read corrected, fresh input = 6650 - 6400 = 250.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_stub0\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tool-1\",\"type\":\"function\",\"function\":{\"name\":\"Bash\",\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_stub0\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":6650,\"completion_tokens\":16,\"cache_read_input_tokens\":0,\"prompt_cache_hit_tokens\":6400}}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;
        let message_delta = events
            .iter()
            .find(|event| event_type(event) == Some("message_delta"))
            .expect("should emit message_delta with usage");

        assert_eq!(
            message_delta
                .pointer("/usage/cache_read_input_tokens")
                .and_then(|v| v.as_u64()),
            Some(6400)
        );
        // fresh input = 6650 - 6400 - 0 = 250
        assert_eq!(
            message_delta
                .pointer("/usage/input_tokens")
                .and_then(|v| v.as_u64()),
            Some(250)
        );
    }

    #[tokio::test]
    async fn test_usage_chunk_clamps_input_to_zero_when_cache_exceeds_prompt() {
        // prompt(100) < cache_read(80)+cache_creation(50)=130: saturating clamps to 0, preventing
        // underflow.
        // A pinning test: stops a future change from mistakenly turning saturating_sub into plain
        // subtraction (debug panic / release wrap).
        let input = concat!(
            "data: {\"id\":\"chatcmpl_uf\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tool-1\",\"type\":\"function\",\"function\":{\"name\":\"Bash\",\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_uf\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":50,\"prompt_tokens_details\":{\"cached_tokens\":80},\"cache_creation_input_tokens\":50}}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;
        let message_delta = events
            .iter()
            .find(|event| event_type(event) == Some("message_delta"))
            .expect("should emit message_delta with usage");

        assert_eq!(
            message_delta
                .pointer("/usage/input_tokens")
                .and_then(|v| v.as_u64()),
            Some(0)
        );
        assert_eq!(
            message_delta
                .pointer("/usage/cache_read_input_tokens")
                .and_then(|v| v.as_u64()),
            Some(80)
        );
        assert_eq!(
            message_delta
                .pointer("/usage/cache_creation_input_tokens")
                .and_then(|v| v.as_u64()),
            Some(50)
        );
    }

    #[tokio::test]
    async fn test_message_delta_includes_zero_usage_when_stream_has_no_usage() {
        let input = concat!(
            "data: {\"id\":\"chatcmpl_no_usage\",\"model\":\"gpt-5.5\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"get_time\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl_no_usage\",\"model\":\"gpt-5.5\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;
        let message_deltas: Vec<&Value> = events
            .iter()
            .filter(|event| event_type(event) == Some("message_delta"))
            .collect();

        assert_eq!(message_deltas.len(), 1);
        let message_delta = message_deltas[0];
        assert_eq!(
            message_delta
                .pointer("/delta/stop_reason")
                .and_then(|v| v.as_str()),
            Some("tool_use")
        );
        assert_eq!(
            message_delta
                .pointer("/usage/input_tokens")
                .and_then(|v| v.as_u64()),
            Some(0)
        );
        assert_eq!(
            message_delta
                .pointer("/usage/output_tokens")
                .and_then(|v| v.as_u64()),
            Some(0)
        );
    }

    #[tokio::test]
    async fn test_streaming_finalizes_after_finish_when_done_is_missing() {
        let input = concat!(
            "data: {\"id\":\"chatcmpl_no_done\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_no_done\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert!(events.iter().any(|event| {
            event_type(event) == Some("message_delta")
                && event.pointer("/delta/stop_reason").and_then(|v| v.as_str()) == Some("end_turn")
        }));
        assert_eq!(
            events.last().and_then(|event| event_type(event)),
            Some("message_stop")
        );
    }

    #[tokio::test]
    async fn test_stream_end_without_finish_reason_does_not_emit_success_terminal_events() {
        let input = "data: {\"id\":\"chatcmpl_truncated\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n";

        let events = collect_anthropic_events(input).await;

        assert!(!events
            .iter()
            .any(|event| event_type(event) == Some("message_delta")));
        assert!(!events
            .iter()
            .any(|event| event_type(event) == Some("message_stop")));
    }

    #[tokio::test]
    async fn test_stream_error_does_not_emit_success_terminal_events() {
        let upstream = stream::iter(vec![Err::<Bytes, _>(std::io::Error::other(
            "upstream disconnected",
        ))]);
        let converted = create_anthropic_sse_stream(upstream);
        let chunks: Vec<_> = converted.collect().await;

        let merged = chunks
            .into_iter()
            .map(|chunk| String::from_utf8_lossy(chunk.unwrap().as_ref()).to_string())
            .collect::<String>();

        let events: Vec<Value> = merged
            .split("\n\n")
            .filter_map(|block| {
                let data = block
                    .lines()
                    .find_map(|line| strip_sse_field(line, "data"))?;
                serde_json::from_str::<Value>(data).ok()
            })
            .collect();

        assert!(events
            .iter()
            .any(|e| e.get("type").and_then(|v| v.as_str()) == Some("error")));
        assert!(!events
            .iter()
            .any(|e| e.get("type").and_then(|v| v.as_str()) == Some("message_delta")));
        assert!(!events
            .iter()
            .any(|e| e.get("type").and_then(|v| v.as_str()) == Some("message_stop")));
    }

    #[tokio::test]
    async fn test_empty_reasoning_alongside_content_does_not_fragment_blocks() {
        // Regression: some upstreams still populate the reasoning_content field (with an empty
        // string) while emitting body text.
        // Before the fix the reasoning branch had no empty-value guard, so the empty string
        // entered the branch and rewrote current_non_tool_block_type in turns with the content
        // branch, causing text/thinking blocks to be repeatedly closed and reopened, the body cut
        // into many fragments with empty thinking blocks mixed in. After the fix there should be
        // exactly one text block and no thinking block at all.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_frag\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"content\":\"某个历史\",\"reasoning_content\":\"\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_frag\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"content\":\"？\",\"reasoning_content\":\"\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_frag\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        // Lock down the block index, type and order: the whole stream should have only one text
        // block, at index 0.
        let block_starts: Vec<(Option<u64>, &str)> = events
            .iter()
            .filter(|event| event_type(event) == Some("content_block_start"))
            .map(|event| {
                (
                    event.get("index").and_then(|v| v.as_u64()),
                    event
                        .pointer("/content_block/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            block_starts,
            vec![(Some(0), "text")],
            "empty reasoning_content must not open any thinking block, and all content \
             chunks must append to a single text block"
        );

        // No thinking_delta should be produced (including empty ones)
        let thinking: String = collect_delta_text(&events, "thinking_delta", "/delta/thinking");
        assert!(
            thinking.is_empty(),
            "no thinking_delta should be emitted, got: {:?}",
            thinking
        );

        // All text_delta should land on the same block and concatenate into a complete sentence
        assert_eq!(
            collect_delta_text(&events, "text_delta", "/delta/text"),
            "某个历史？"
        );
    }

    #[tokio::test]
    async fn test_non_empty_reasoning_still_creates_thinking_block() {
        // Protective test: make sure the fix above does not cause false positives -- reasoning
        // that really has content should still produce a thinking block. The assertions also lock
        // down the block index, type, order and thinking content.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_think\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{\"reasoning_content\":\"让我想想\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_think\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{\"content\":\"答案是 42\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_think\",\"model\":\"glm-5.1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        let block_starts: Vec<(Option<u64>, &str)> = events
            .iter()
            .filter(|event| event_type(event) == Some("content_block_start"))
            .map(|event| {
                (
                    event.get("index").and_then(|v| v.as_u64()),
                    event
                        .pointer("/content_block/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            block_starts,
            vec![(Some(0), "thinking"), (Some(1), "text")],
            "real reasoning must yield exactly one thinking block followed by one text block"
        );

        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            "让我想想"
        );
        assert_eq!(
            collect_delta_text(&events, "text_delta", "/delta/text"),
            "答案是 42"
        );
    }

    #[tokio::test]
    async fn test_streaming_inline_thinking_split_across_chunks() {
        // Regression (#7722): DeepSeek-family openai_chat upstreams inline thinking content into
        // content as <thinking>...</thinking>, and the opening and closing tags can be cut
        // arbitrarily by SSE chunk boundaries. Before the fix the whole thing, tags included,
        // leaked as body text (a text block); after the fix the thinking goes into a thinking
        // block and the body into a text block.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_ith\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\"<thi\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_ith\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\"nking>tool call</thin\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_ith\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\"king>\\n日志很大。我先看当前配置。\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_ith\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":4}}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            "tool call"
        );
        assert_eq!(
            collect_delta_text(&events, "text_delta", "/delta/text"),
            "日志很大。我先看当前配置。"
        );

        // Block order: the thinking block first and the text block after, exactly one of each
        let block_types: Vec<&str> = events
            .iter()
            .filter(|event| event_type(event) == Some("content_block_start"))
            .filter_map(|event| {
                event
                    .pointer("/content_block/type")
                    .and_then(|v| v.as_str())
            })
            .collect();
        assert_eq!(block_types, vec!["thinking", "text"]);
    }

    #[tokio::test]
    async fn test_streaming_inline_think_block_single_chunk() {
        // The <think> variant (MiniMax M3 and others) is stripped likewise when it appears
        // complete within a single content delta.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_ith1\",\"model\":\"minimax-m3\",\"choices\":[{\"delta\":{\"content\":\"<think>the ball costs 0.05</think>The ball is $0.05\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_ith1\",\"model\":\"minimax-m3\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            "the ball costs 0.05"
        );
        assert_eq!(
            collect_delta_text(&events, "text_delta", "/delta/text"),
            "The ball is $0.05"
        );
    }

    #[tokio::test]
    async fn test_streaming_unclosed_thinking_flushed_as_thinking() {
        // <thinking> is not closed when the stream ends: the buffered content is emitted as
        // thinking content and the tag itself no longer leaks.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_ithu\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\"<thinking>partial reasoning\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_ithu\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            "partial reasoning"
        );
        assert_eq!(collect_delta_text(&events, "text_delta", "/delta/text"), "");
    }

    #[tokio::test]
    async fn test_streaming_prose_containing_thinking_tag_not_stripped() {
        // The text "<thinking>" appearing in a body that does not start with <thinking> stays as
        // is, not stripped (only a block at the start of the stream is recognized, the same
        // semantics as the Codex Chat path).
        let input = concat!(
            "data: {\"id\":\"chatcmpl_ithp\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"content\":\"a <thinking> looks like \"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_ithp\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{\"content\":\"a tag in prose\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_ithp\",\"model\":\"gpt-4o\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            collect_delta_text(&events, "text_delta", "/delta/text"),
            "a <thinking> looks like a tag in prose"
        );
        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            ""
        );
    }

    #[tokio::test]
    async fn test_streaming_mismatched_think_tag_pairs_still_split() {
        // Upstreams occasionally end with an unpaired tag (opened with <think>, closed with
        // </thinking>).
        // Accepting only the matching closer would swallow the whole thing, body text included,
        // as reasoning; take whichever closing tag appears earliest.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_ithm\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\"<think>checking</thinking>Done\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_ithm\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            "checking"
        );
        assert_eq!(
            collect_delta_text(&events, "text_delta", "/delta/text"),
            "Done"
        );
    }

    fn content_chunk(id: &str, content: &str) -> String {
        format!(
            "data: {{\"id\":\"{id}\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\n",
            serde_json::to_string(content).unwrap()
        )
    }

    /// A single yield of the converted stream is one complete SSE event; parse out the data JSON.
    fn parse_event(chunk: &Bytes) -> Value {
        let text = String::from_utf8_lossy(chunk.as_ref());
        let data = text
            .lines()
            .find_map(|line| strip_sse_field(line, "data"))
            .unwrap_or_default();
        serde_json::from_str(data).expect("valid SSE data JSON")
    }

    async fn collect_events(parts: Vec<String>) -> Vec<Value> {
        let upstream = stream::iter(
            parts
                .into_iter()
                .map(|part| Ok::<_, std::io::Error>(Bytes::from(part))),
        );
        let converted = create_anthropic_sse_stream(upstream);
        let chunks: Vec<_> = converted.collect().await;
        chunks
            .into_iter()
            .map(|chunk| parse_event(&chunk.unwrap()))
            .collect()
    }

    #[tokio::test]
    async fn review_progress_during_continuous_reasoning() {
        // P1 regression: the Reasoning state must emit thinking content delta by delta. While the
        // closing tag has not arrived, every delta the upstream keeps pushing should make the
        // converted stream produce output immediately; before the fix it was buffered in full,
        // and the outer failover, timing next() on the converted stream, would wrongly judge it
        // idle and interrupt an active stream.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
        let upstream = async_stream::stream! {
            while let Some(item) = rx.recv().await {
                yield item;
            }
        };
        let converted = create_anthropic_sse_stream(upstream);
        tokio::pin!(converted);

        // The opening tag at the start of the stream: establishes the Reasoning state and
        // produces no output itself.
        tx.send(Ok(Bytes::from(content_chunk("progress", "<think>"))))
            .await
            .unwrap();

        // The upstream sends only reasoning deltas and the closing tag never arrives (simulating
        // long reasoning far beyond the idle threshold).
        for i in 0..20u32 {
            let expected = format!("step {i} ");
            tx.send(Ok(Bytes::from(content_chunk("progress", &expected))))
                .await
                .unwrap();

            // Every delta must produce thinking output within a generous time limit: only "there
            // is progress" is verified, latency is not measured, to avoid flakiness from Windows
            // timer granularity.
            loop {
                let item =
                    tokio::time::timeout(std::time::Duration::from_secs(2), converted.next())
                        .await
                        .unwrap_or_else(|_| {
                            panic!("上游持续推送时转换流在第 {i} 条增量处停摆（假空闲）")
                        })
                        .expect("converted stream ended unexpectedly");
                let event = parse_event(&item.unwrap());
                if event_type(&event) == Some("content_block_delta")
                    && event.pointer("/delta/type").and_then(|v| v.as_str())
                        == Some("thinking_delta")
                {
                    assert_eq!(
                        event.pointer("/delta/thinking").and_then(|v| v.as_str()),
                        Some(expected.as_str())
                    );
                    break;
                }
            }
        }

        // The upstream sends nothing more after this (the closing tag still has not come), and
        // the converted stream must not fake a successful terminal event.
        drop(tx);
        let chunks: Vec<_> = converted.collect().await;
        let events: Vec<Value> = chunks
            .into_iter()
            .map(|chunk| parse_event(&chunk.unwrap()))
            .collect();
        assert!(!events
            .iter()
            .any(|event| event_type(event) == Some("message_delta")));
        assert!(!events
            .iter()
            .any(|event| event_type(event) == Some("message_stop")));
    }

    #[tokio::test]
    async fn review_answer_independent_of_content_chunk_partition() {
        // P2 regression: the body output of the same logical response must be byte-for-byte
        // identical however SSE chunks it.
        // Before the fix, when the closing tag and the body were in the same delta,
        // trim_start_matches stripped the body indentation, but when the closing tag was at the
        // end of a delta it was kept as is, so the answer changed with the chunking.
        let thinking_expect = "reason";
        let answer_expect = "    return 42\n";
        let partitions: Vec<Vec<&str>> = vec![
            vec!["<think>reason</think>    return 42\n"], // The old implementation stripped the indentation here
            vec!["<think>reason</think>", "    return 42\n"], // The old implementation kept the indentation here
            vec!["<think>", "reason", "</th", "ink>", "    return 42\n"], // Closing tag split across deltas
            vec!["<think>reason</think>    ", "return 42\n"],
        ];

        for parts in partitions {
            let events = collect_events(
                parts
                    .iter()
                    .map(|content| content_chunk("partition", content))
                    .collect(),
            )
            .await;
            assert_eq!(
                collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
                thinking_expect,
                "thinking differs under partition {parts:?}"
            );
            assert_eq!(
                collect_delta_text(&events, "text_delta", "/delta/text"),
                answer_expect,
                "answer whitespace must not depend on chunk partition {parts:?}"
            );
        }
    }

    #[tokio::test]
    async fn review_eof_keeps_received_partial_payload() {
        // P1 regression: when unclosed reasoning hits EOF directly through upstream truncation
        // (no finish_reason, no [DONE]), the content already received must be emitted. Before the
        // fix the whole buffer was discarded and the client was left with only message_start.
        let events = collect_events(vec![content_chunk("eof", "<think>partial reas</th")]).await;

        // All received payload is emitted (including the held-back, pending closing-tag short
        // tail), classified as thinking content.
        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            "partial reas</th"
        );
        assert!(events
            .iter()
            .any(|event| event_type(event) == Some("message_start")));
        // A truncated stream must not fake a successful terminal event.
        assert!(!events
            .iter()
            .any(|event| event_type(event) == Some("message_delta")));
        assert!(!events
            .iter()
            .any(|event| event_type(event) == Some("message_stop")));
    }

    #[tokio::test]
    async fn test_stream_error_keeps_received_partial_payload() {
        // The error path flushes the leftovers too: first emit the payload already received, then
        // finish with an error event, without faking a successful terminal event.
        let upstream = stream::iter(vec![
            Ok::<_, std::io::Error>(Bytes::from(content_chunk("err", "<think>partial reas</th"))),
            Err(std::io::Error::other("upstream disconnected")),
        ]);
        let converted = create_anthropic_sse_stream(upstream);
        let chunks: Vec<_> = converted.collect().await;
        let events: Vec<Value> = chunks
            .into_iter()
            .map(|chunk| parse_event(&chunk.unwrap()))
            .collect();

        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            "partial reas</th"
        );
        assert!(events
            .iter()
            .any(|event| event_type(event) == Some("error")));
        assert!(!events
            .iter()
            .any(|event| event_type(event) == Some("message_delta")));
        assert!(!events
            .iter()
            .any(|event| event_type(event) == Some("message_stop")));
    }

    /// The order of content_block_start / content_block_stop, in a form like "start:0:text".
    fn block_boundaries(events: &[Value]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| {
                let index = event.get("index").and_then(|v| v.as_u64())?;
                match event_type(event)? {
                    "content_block_start" => Some(format!(
                        "start:{index}:{}",
                        event
                            .pointer("/content_block/type")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                    )),
                    "content_block_stop" => Some(format!("stop:{index}")),
                    _ => None,
                }
            })
            .collect()
    }

    #[tokio::test]
    async fn test_tool_call_flushes_held_content_before_the_tool_block_opens() {
        // Content held by the state machine (pure whitespace, a half opening tag, a closing-tag
        // short tail) must be emitted and its block closed before the tool block opens. If it
        // were only flushed at finish_reason, the text block would be opened while the tool block
        // is not closed, and it would also be ordered after the tool block.
        let tool_call = "data: {\"id\":\"tool\",\"model\":\"m\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"Bash\",\"arguments\":\"{}\"}}]}}]}\n\n";
        let finish = "data: {\"id\":\"tool\",\"model\":\"m\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n";

        let cases = [
            ("\n\n", "text_delta", "/delta/text", "\n\n", "text"),
            ("<thi", "text_delta", "/delta/text", "<thi", "text"),
            (
                "<thinking>plan</thin",
                "thinking_delta",
                "/delta/thinking",
                "plan</thin",
                "thinking",
            ),
        ];

        for (content, delta_type, field, expected, block_type) in cases {
            let events = collect_events(vec![
                content_chunk("tool", content),
                tool_call.to_string(),
                finish.to_string(),
            ])
            .await;

            assert_eq!(
                collect_delta_text(&events, delta_type, field),
                expected,
                "content {content:?}"
            );
            assert_eq!(
                block_boundaries(&events),
                vec![
                    format!("start:0:{block_type}"),
                    "stop:0".to_string(),
                    "start:1:tool_use".to_string(),
                    "stop:1".to_string(),
                ],
                "content {content:?}"
            );
        }
    }

    /// Assert that the first content_block_stop with index N appears before the first event of the
    /// specified type.
    fn assert_block_stop_precedes_event(events: &[Value], index: u64, later_event: &str) {
        let stop_position = events
            .iter()
            .position(|event| {
                event_type(event) == Some("content_block_stop")
                    && event.get("index").and_then(|v| v.as_u64()) == Some(index)
            })
            .unwrap_or_else(|| panic!("content_block_stop for index {index} must be emitted"));
        let later_position = events
            .iter()
            .position(|event| event_type(event) == Some(later_event))
            .unwrap_or_else(|| panic!("{later_event} must be emitted"));
        assert!(
            stop_position < later_position,
            "content_block_stop for index {index} must precede {later_event}"
        );
    }

    #[tokio::test]
    async fn test_done_without_finish_reason_still_closes_open_text_block() {
        // When the upstream sends no finish_reason and only [DONE], the block-closing logic of
        // the finish path does not run, and the text block still open must get its matching
        // content_block_stop at the [DONE] boundary -- the Anthropic protocol requires a stop for
        // every start, otherwise the client SDK discards the unclosed block.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_nofin\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking hard\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_nofin\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            collect_delta_text(&events, "thinking_delta", "/delta/thinking"),
            "thinking hard"
        );
        assert_eq!(
            collect_delta_text(&events, "text_delta", "/delta/text"),
            "hello"
        );
        assert_eq!(
            block_boundaries(&events),
            vec![
                "start:0:thinking".to_string(),
                "stop:0".to_string(),
                "start:1:text".to_string(),
                "stop:1".to_string(),
            ]
        );
        assert!(events
            .iter()
            .any(|event| event_type(event) == Some("message_stop")));
    }

    #[tokio::test]
    async fn test_late_content_after_finish_reason_reopened_block_closed_at_done() {
        // After finish_reason has been handled, the upstream adds one more body delta (the ending
        // shape of some relays): the late delta reopens a text block, and the [DONE] boundary
        // must close it, before the terminal events.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_late\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_late\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\"main text\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_late\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"chatcmpl_late\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\" trailing\"}}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            collect_delta_text(&events, "text_delta", "/delta/text"),
            "main text trailing"
        );
        assert_eq!(
            block_boundaries(&events),
            vec![
                "start:0:thinking".to_string(),
                "stop:0".to_string(),
                "start:1:text".to_string(),
                "stop:1".to_string(),
                "start:2:text".to_string(),
                "stop:2".to_string(),
            ]
        );
        assert_block_stop_precedes_event(&events, 2, "message_delta");
        assert_block_stop_precedes_event(&events, 2, "message_stop");
    }

    #[tokio::test]
    async fn test_reasoning_then_text_with_finish_pairs_all_block_stops() {
        // The regular shape (reasoning→body→finish→[DONE]) already stops both blocks; this locks
        // in the pairing invariant and also verifies that closing at the [DONE] boundary does not
        // send a duplicate stop after the finish path has closed the blocks.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_pair\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_pair\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl_pair\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            block_boundaries(&events),
            vec![
                "start:0:thinking".to_string(),
                "stop:0".to_string(),
                "start:1:text".to_string(),
                "stop:1".to_string(),
            ]
        );
        assert_block_stop_precedes_event(&events, 1, "message_delta");
        assert_block_stop_precedes_event(&events, 1, "message_stop");
    }

    #[tokio::test]
    async fn test_done_without_finish_reason_still_closes_open_tool_block() {
        // Tool blocks likewise: when finish_reason is missing, a tool block can also only be
        // closed at the [DONE] boundary.
        let input = concat!(
            "data: {\"id\":\"chatcmpl_tool\",\"model\":\"m\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"Bash\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: [DONE]\n\n"
        );

        let events = collect_anthropic_events(input).await;

        assert_eq!(
            block_boundaries(&events),
            vec!["start:0:tool_use".to_string(), "stop:0".to_string()]
        );
    }
}

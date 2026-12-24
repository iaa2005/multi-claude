//! Bridge between Codex remote compaction (Responses compaction V2) and third-party models.
//!
//! Codex decides by provider name whether it can compact remotely: a provider named "OpenAI" uses
//! V2. In Stack mode the mirror table of the official card is named "OpenAI", so every third-party
//! model hung under it also receives V2 compaction requests: an ordinary `/responses` streaming
//! request whose input ends with `{"type":"compaction_trigger"}`. `collect_compaction_output` in
//! codex-rs requires the response to contain **exactly one**
//! `{"type":"compaction","encrypted_content":...}` item, otherwise it is Fatal right away.
//!
//! Third-party models cannot produce OpenAI's ciphertext, so here they are used as ordinary
//! summarization models: new tool calls are forbidden (the tool definitions are kept, as the call
//! items in the history still reference them), Codex's own compaction prompt is appended at the
//! end, and the summary text is then wrapped as `ccswitch-compaction-v1:` + base64 and placed in
//! `encrypted_content`. Later, when Codex replays this item in the history:
//! - Sent to Chat / Anthropic conversion: decoded back to the summary text and sent as a user
//!   message; one that cannot be decoded (someone else's ciphertext) does not fit in the converted
//!   format, so it is replaced with a one-line note instead of being silently dropped.
//! - Sent to native Responses (official and third-party): summaries wrapped by MultiClaude are
//!   turned into user messages; the origin of other ciphertext cannot be told (it may well have
//!   been issued by this very provider), so it is sent as is, and `opaque_state_rectifier`
//!   replaces it after the upstream explicitly rejects it.

use crate::proxy::sse::{append_utf8_safe, strip_sse_field, take_sse_block};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use bytes::Bytes;
use futures::stream::{Stream, StreamExt};
use serde_json::{json, Value};

pub(crate) const CCSWITCH_COMPACTION_PREFIX: &str = "ccswitch-compaction-v1:";

/// Everything MultiClaude itself wraps into `encrypted_content` starts with this, and the official
/// backend can never decrypt it.
const CCSWITCH_ENVELOPE_PREFIX: &str = "ccswitch-";

/// Matches codex-rs `prompts/templates/compact/prompt.md` (the prompt Codex uses for local
/// compaction).
pub(crate) const COMPACT_PROMPT: &str = "You are performing a CONTEXT CHECKPOINT COMPACTION. Create a handoff summary for another LLM that will resume the task.

Include:
- Current progress and key decisions made
- Important context, constraints, or user preferences
- What remains to be done (clear next steps)
- Any critical data, examples, or references needed to continue

Be concise, structured, and focused on helping the next LLM seamlessly continue the work.
";

/// Matches codex-rs `prompts/templates/compact/summary_prefix.md`; Codex local compaction writes
/// the summary as a `{SUMMARY_PREFIX}\n{summary}` user message, and the same shape is kept here.
pub(crate) const SUMMARY_PREFIX: &str = "Another language model started to solve this problem and produced a summary of its thinking process. You also have access to the state of the tools that were used by that language model. Use this to build on the work that has already been done and avoid duplicating work. Here is the summary produced by the other language model, use the information in this summary to assist with your own analysis:";

/// Placeholder sentence used when a compaction item in the history is someone else's ciphertext
/// that the current model cannot read.
pub(crate) const OPAQUE_COMPACTION_NOTE: &str =
    "[earlier conversation was compacted; the summary is stored in a format this model cannot read]";

/// Types of compaction items that Codex replays in the history (`compaction_summary` is an alias
/// of `compaction`).
pub(crate) fn is_compaction_item(item: &Value) -> bool {
    matches!(
        item.get("type").and_then(Value::as_str),
        Some("compaction" | "compaction_summary" | "context_compaction")
    )
}

pub(crate) fn is_compaction_trigger(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("compaction_trigger")
}

/// Whether this Responses request is a V2 compaction.
pub(crate) fn is_compaction_request(body: &Value) -> bool {
    body.get("input")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(is_compaction_trigger))
}

pub(crate) fn encode_compaction_summary(summary: &str) -> String {
    format!(
        "{CCSWITCH_COMPACTION_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(summary.as_bytes())
    )
}

/// Decode a summary wrapped by MultiClaude; returns None for someone else's ciphertext or
/// corrupted content.
pub(crate) fn decode_compaction_summary(encrypted_content: &str) -> Option<String> {
    let encoded = encrypted_content.strip_prefix(CCSWITCH_COMPACTION_PREFIX)?;
    let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    String::from_utf8(bytes).ok()
}

fn is_ccswitch_envelope(encrypted_content: &str) -> bool {
    encrypted_content.starts_with(CCSWITCH_ENVELOPE_PREFIX)
}

fn compaction_encrypted_content(item: &Value) -> Option<&str> {
    item.get("encrypted_content")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// For a compaction item wrapped by MultiClaude, decode it back to the summary text; returns None
/// for other items.
fn own_compaction_summary(item: &Value) -> Option<String> {
    if !is_compaction_item(item) {
        return None;
    }
    compaction_encrypted_content(item).and_then(decode_compaction_summary)
}

/// A compaction item of unknown origin: ciphertext issued by someone else, or a marker with no
/// payload.
pub(crate) fn is_unrecognized_compaction_item(item: &Value) -> bool {
    is_compaction_item(item) && own_compaction_summary(item).is_none()
}

fn own_compaction_message(summary: &str) -> Value {
    user_message_item(&format!("{SUMMARY_PREFIX}\n{summary}"))
}

/// The text of a compaction item when it is replayed to a third-party model. A
/// `context_compaction` without payload is only a marker; returns None.
pub(crate) fn compaction_item_replay_text(item: &Value) -> Option<String> {
    let encrypted_content = compaction_encrypted_content(item)?;
    Some(match decode_compaction_summary(encrypted_content) {
        Some(summary) => format!("{SUMMARY_PREFIX}\n{summary}"),
        None => OPAQUE_COMPACTION_NOTE.to_string(),
    })
}

pub(crate) fn user_message_item(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "user",
        "content": [{ "type": "input_text", "text": text }]
    })
}

/// The user message that takes the place of `compaction_trigger` in a compaction request.
pub(crate) fn compaction_prompt_item() -> Value {
    user_message_item(COMPACT_PROMPT)
}

/// The single compaction item that a compaction turn must hand back to Codex.
pub(crate) fn compaction_output_item(summary: &str) -> Value {
    json!({
        "type": "compaction",
        "id": format!("cmp_{}", uuid::Uuid::new_v4().simple()),
        "encrypted_content": encode_compaction_summary(summary)
    })
}

/// Take the summary text from the output items of this turn: the text of all assistant messages
/// concatenated in order.
pub(crate) fn summary_from_output_items<'a>(items: impl IntoIterator<Item = &'a Value>) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(content) = item.get("content").and_then(Value::as_array) else {
            continue;
        };
        for part in content {
            if part.get("type").and_then(Value::as_str) != Some("output_text") {
                continue;
            }
            if let Some(text) = part
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
            {
                parts.push(text);
            }
        }
    }
    parts.join("\n\n")
}

/// Whether a converted compaction turn (Chat `finish_reason`, Anthropic `stop_reason`) may hand
/// back a compaction item: returns None if the summary was written completely, otherwise the
/// reason that `response.incomplete` should carry.
///
/// Ordinary turns treat abnormal endings such as content filtering as completed, at the cost of at
/// most a missing part of one answer; once a compaction turn counts as completed, Codex overwrites
/// the whole history with that summary, so only the few forms of normal stopping are accepted and
/// everything else is reported as incomplete (Codex will retry). When there is no finish reason it
/// is treated as completed, consistent with ordinary turns (early stream disconnects are
/// synthesized as truncation by each stream handler).
pub(crate) fn compaction_incomplete_reason(finish_reason: Option<&str>) -> Option<String> {
    let reason = finish_reason.map(str::trim).filter(|r| !r.is_empty())?;
    match reason.to_ascii_lowercase().as_str() {
        "stop" | "end_turn" | "stop_sequence" => None,
        "length" | "max_tokens" | "model_context_window_exceeded" => {
            Some("max_output_tokens".to_string())
        }
        // OpenAI's content_filter, Zhipu's sensitive, Anthropic's refusal.
        "content_filter" | "sensitive" | "refusal" => Some("content_filter".to_string()),
        _ => Some(reason.to_string()),
    }
}

/// Third-party upstreams in the native Responses format: the compaction trigger is a Codex private
/// protocol, and an ordinary Responses gateway receiving it would only reply with an ordinary
/// message (Codex is Fatal all the same), so here it is turned into the same summarization turn as
/// in the Chat / Anthropic conversion; compaction summaries wrapped by MultiClaude cannot be
/// decrypted by anyone and are turned into user messages.
///
/// The origin of other compaction items cannot be told; they may well have been issued by this
/// very provider and be decryptable normally, so they are sent as is; after the upstream
/// explicitly rejects them, `opaque_state_rectifier` replaces them with text and retries. When the
/// request contains neither of the first two kinds of items, not a single byte is changed.
pub(crate) fn prepare_native_third_party_request(body: &mut Value) -> bool {
    let Some(items) = body.get("input").and_then(Value::as_array) else {
        return false;
    };
    if !items
        .iter()
        .any(|item| is_compaction_trigger(item) || own_compaction_summary(item).is_some())
    {
        return false;
    }

    let mut compaction = false;
    let rewritten: Vec<Value> = items
        .iter()
        .map(|item| {
            if is_compaction_trigger(item) {
                compaction = true;
                compaction_prompt_item()
            } else if let Some(summary) = own_compaction_summary(item) {
                own_compaction_message(&summary)
            } else {
                item.clone()
            }
        })
        .collect();
    body["input"] = Value::Array(rewritten);

    if compaction {
        shape_summary_turn_request(body);
    }
    true
}

/// A compaction turn only wants a summary: force `tool_choice: "none"` so no new tool calls are
/// made, and remove structured output, keeping the same "text only" shape as Codex's local
/// compaction request (the Prompt in codex-rs `compact.rs` carries no tools). The tool definitions
/// are kept: items such as `web_search_call` and `function_call` replayed in the history reference
/// these definitions, and some upstreams reject outright a request that has "call history but no
/// tool definitions" (#7976).
fn shape_summary_turn_request(body: &mut Value) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    if obj.contains_key("tools") {
        obj.insert("tool_choice".to_string(), json!("none"));
    } else {
        obj.remove("tool_choice");
        obj.remove("parallel_tool_calls");
    }
    let text_is_empty = obj
        .get_mut("text")
        .and_then(Value::as_object_mut)
        .map(|text| {
            text.remove("format");
            text.is_empty()
        })
        .unwrap_or(false);
    if text_is_empty {
        obj.remove("text");
    }
}

/// The type → id prefix mapping in codex-rs `ResponseItem::id_prefix` that was verified to match
/// OpenAI's validation.
fn expected_item_id_prefix(item_type: &str) -> Option<&'static str> {
    Some(match item_type {
        "message" => "msg_",
        "agent_message" => "amsg_",
        "reasoning" => "rs_",
        "function_call" => "fc_",
        "custom_tool_call" => "ctc_",
        "tool_search_call" => "tsc_",
        "web_search_call" => "ws_",
        _ => return None,
    })
}

/// If the id prefix does not match the item type (produced by a converter, or issued by someone
/// else), remove the id; returns whether it was removed. The id can be omitted in input, as calls
/// and results are matched by `call_id`.
pub(crate) fn strip_mismatched_item_id(item: &mut Value, item_type: &str) -> bool {
    let Some(prefix) = expected_item_id_prefix(item_type) else {
        return false;
    };
    let bad_id = item
        .get("id")
        .is_some_and(|id| !id.as_str().is_some_and(|id| id.starts_with(prefix)));
    bad_id
        && item
            .as_object_mut()
            .is_some_and(|obj| obj.remove("id").is_some())
}

/// Before sending to official (ChatGPT login passthrough), clean up what third-party turns in the
/// same thread left behind that official is certain to reject:
/// - Compaction summaries wrapped by MultiClaude: turned into user messages (official cannot
///   verify this "ciphertext");
/// - Reasoning items carrying content wrapped by MultiClaude (Anthropic thinking signatures), or
///   having no encrypted_content at all (produced by Chat conversion): under `store:false`
///   official can only restore reasoning from the ciphertext, so such items either fail signature
///   verification or are not found by id (404); the whole item is removed;
/// - Id prefixes that do not match the item type (`resp_…_msg` etc. produced by converters):
///   remove the id.
///
/// None of these occur in a purely official thread, and the request is unchanged to the byte (the
/// prompt cache prefix is unaffected); the same stretch of mixed history is cleaned up identically
/// every turn, so the cache prefix is stable as well.
pub(crate) fn scrub_ccswitch_state_for_official(body: &mut Value) -> bool {
    let stored = body.get("store").and_then(Value::as_bool) == Some(true);
    let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return false;
    };

    let mut changed = false;
    let mut scrubbed = Vec::with_capacity(items.len());
    for mut item in std::mem::take(items) {
        let item_type = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();

        if let Some(summary) = own_compaction_summary(&item) {
            changed = true;
            scrubbed.push(own_compaction_message(&summary));
            continue;
        }

        if item_type == "reasoning" {
            let foreign = match compaction_encrypted_content(&item) {
                Some(encrypted_content) => is_ccswitch_envelope(encrypted_content),
                None => !stored,
            };
            if foreign {
                changed = true;
                continue;
            }
        }

        changed |= strip_mismatched_item_id(&mut item, &item_type);

        scrubbed.push(item);
    }
    *items = scrubbed;
    changed
}

/// Compaction turn for a native Responses third-party upstream: the upstream only replied with an
/// ordinary message, so add the single compaction item before `response.completed`. When the
/// upstream truncates (incomplete), report `response.incomplete` truthfully; Codex treats it as a
/// retryable error instead of installing half a summary.
pub(crate) fn create_native_compaction_sse_stream<E>(
    stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    E: std::error::Error + Send + 'static,
{
    async_stream::stream! {
        let mut buffer = String::new();
        let mut utf8_remainder: Vec<u8> = Vec::new();
        let mut state = NativeCompactionState::default();

        tokio::pin!(stream);

        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(bytes) => {
                    append_utf8_safe(&mut buffer, &mut utf8_remainder, &bytes);
                    while let Some(block) = take_sse_block(&mut buffer) {
                        if block.trim().is_empty() {
                            continue;
                        }
                        for event in state.handle_block(&block) {
                            yield Ok(event);
                        }
                    }
                }
                Err(e) => {
                    yield Err(std::io::Error::other(e.to_string()));
                    return;
                }
            }
        }

        if !utf8_remainder.is_empty() {
            buffer.push_str(&String::from_utf8_lossy(&utf8_remainder));
        }
        let tail = std::mem::take(&mut buffer);
        if !tail.trim().is_empty() {
            for event in state.handle_block(&tail) {
                yield Ok(event);
            }
        }
    }
}

#[derive(Default)]
struct NativeCompactionState {
    done_items: Vec<Value>,
    next_output_index: u64,
}

impl NativeCompactionState {
    fn handle_block(&mut self, block: &str) -> Vec<Bytes> {
        let passthrough = || vec![Bytes::from(format!("{block}\n\n"))];
        let data = block
            .lines()
            .filter_map(|line| strip_sse_field(line, "data"))
            .collect::<Vec<_>>()
            .join("\n");
        let Ok(event) = serde_json::from_str::<Value>(&data) else {
            return passthrough();
        };

        match event.get("type").and_then(Value::as_str) {
            Some("response.output_item.done") => {
                if let Some(index) = event.get("output_index").and_then(Value::as_u64) {
                    self.next_output_index = self.next_output_index.max(index + 1);
                }
                if let Some(item) = event.get("item") {
                    self.done_items.push(item.clone());
                }
                passthrough()
            }
            Some("response.completed") => self.finish(event),
            _ => passthrough(),
        }
    }

    fn finish(&mut self, event: Value) -> Vec<Bytes> {
        let mut response = event.get("response").cloned().unwrap_or_else(|| json!({}));
        let status = response
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("completed");
        if status == "incomplete" {
            return vec![response_event("response.incomplete", response)];
        }

        let mut summary = summary_from_output_items(&self.done_items);
        if summary.is_empty() {
            if let Some(output) = response.get("output").and_then(Value::as_array) {
                summary = summary_from_output_items(output);
            }
        }
        if summary.is_empty() {
            response["status"] = json!("failed");
            response["error"] = json!({
                "type": "compaction_summary_empty",
                "message": "Upstream returned no summary text for the compaction turn"
            });
            return vec![response_event("response.failed", response)];
        }

        let item = compaction_output_item(&summary);
        let output_index = response
            .get("output")
            .and_then(Value::as_array)
            .map(|output| output.len() as u64)
            .unwrap_or(0)
            .max(self.next_output_index);
        let item_done = response_event_with(
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": output_index,
                "item": item
            }),
        );
        match response.get_mut("output").and_then(Value::as_array_mut) {
            Some(output) => output.push(item),
            None => response["output"] = json!([item]),
        }
        vec![item_done, response_event("response.completed", response)]
    }
}

fn response_event(event: &str, response: Value) -> Bytes {
    response_event_with(event, json!({ "type": event, "response": response }))
}

fn response_event_with(event: &str, data: Value) -> Bytes {
    Bytes::from(format!(
        "event: {event}\ndata: {}\n\n",
        serde_json::to_string(&data).unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_events(output: &str) -> Vec<Value> {
        output
            .split("\n\n")
            .filter_map(|block| {
                block
                    .lines()
                    .find_map(|line| line.strip_prefix("data: "))
                    .and_then(|data| serde_json::from_str(data).ok())
            })
            .collect()
    }

    async fn run_native(input: &str) -> Vec<Value> {
        let upstream = futures::stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            input.to_string(),
        ))]);
        let chunks: Vec<_> = create_native_compaction_sse_stream(upstream)
            .collect()
            .await;
        let merged = chunks
            .into_iter()
            .map(|chunk| String::from_utf8(chunk.unwrap().to_vec()).unwrap())
            .collect::<String>();
        parse_events(&merged)
    }

    #[test]
    fn summary_envelope_round_trips_and_rejects_foreign_blobs() {
        let encoded = encode_compaction_summary("进度：修好了压缩\nnext: test");
        assert!(encoded.starts_with(CCSWITCH_COMPACTION_PREFIX));
        assert_eq!(
            decode_compaction_summary(&encoded).as_deref(),
            Some("进度：修好了压缩\nnext: test")
        );
        assert_eq!(decode_compaction_summary("gAAAAABopenai-blob"), None);
    }

    #[test]
    fn replay_text_decodes_own_summary_and_notes_foreign_blob() {
        let own = json!({
            "type": "compaction",
            "encrypted_content": encode_compaction_summary("the summary")
        });
        assert_eq!(
            compaction_item_replay_text(&own).as_deref(),
            Some(format!("{SUMMARY_PREFIX}\nthe summary").as_str())
        );
        let foreign = json!({ "type": "compaction_summary", "encrypted_content": "gAAAA" });
        assert_eq!(
            compaction_item_replay_text(&foreign).as_deref(),
            Some(OPAQUE_COMPACTION_NOTE)
        );
        let marker = json!({ "type": "context_compaction" });
        assert_eq!(compaction_item_replay_text(&marker), None);
    }

    #[test]
    fn native_request_without_compaction_items_is_untouched() {
        let mut body = json!({
            "model": "kimi-k3",
            "input": [{ "type": "message", "role": "user", "content": "hi" }],
            "tools": [{ "type": "function", "name": "shell" }]
        });
        let before = body.clone();
        assert!(!prepare_native_third_party_request(&mut body));
        assert_eq!(body, before);
    }

    #[test]
    fn native_request_keeps_unrecognized_compaction_blobs_byte_identical() {
        // Compaction ciphertext issued by this same native Responses upstream: its origin cannot
        // be told, so it is sent as is, and opaque_state_rectifier handles it after it is
        // rejected.
        let mut body = json!({
            "model": "gpt-5.5",
            "input": [
                { "type": "message", "role": "user", "content": "hi" },
                { "type": "compaction", "id": "cmp_1", "encrypted_content": "gAAAA-issued-here" },
                { "type": "context_compaction" },
                { "type": "message", "role": "user", "content": "go on" }
            ],
            "tools": [{ "type": "function", "name": "shell" }]
        });
        let before = body.clone();
        assert!(!prepare_native_third_party_request(&mut body));
        assert_eq!(body, before);
    }

    #[test]
    fn native_compaction_request_becomes_summary_turn() {
        let mut body = json!({
            "model": "kimi-k3",
            "input": [
                { "type": "message", "role": "user", "content": "hi" },
                { "type": "compaction", "encrypted_content": "gAAAA-openai" },
                { "type": "context_compaction" },
                { "type": "compaction", "encrypted_content": encode_compaction_summary("prior work") },
                { "type": "compaction_trigger" }
            ],
            "tools": [{ "type": "function", "name": "shell" }],
            "tool_choice": "auto",
            "parallel_tool_calls": true,
            "text": { "format": { "type": "json_schema" }, "verbosity": "low" }
        });
        assert!(prepare_native_third_party_request(&mut body));
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 5);
        assert_eq!(
            input[1],
            json!({ "type": "compaction", "encrypted_content": "gAAAA-openai" })
        );
        assert_eq!(input[2], json!({ "type": "context_compaction" }));
        assert_eq!(
            input[3]["content"][0]["text"],
            format!("{SUMMARY_PREFIX}\nprior work")
        );
        assert_eq!(input[4]["content"][0]["text"], COMPACT_PROMPT);
        assert_eq!(
            body["tools"],
            json!([{ "type": "function", "name": "shell" }])
        );
        assert_eq!(body["tool_choice"], "none");
        assert_eq!(body["parallel_tool_calls"], true);
        assert_eq!(body["text"], json!({ "verbosity": "low" }));
    }

    #[test]
    fn compaction_summary_turn_keeps_tools_referenced_by_search_history() {
        // #7976: a `web_search_call` replayed in the history references the `web_search` tool
        // definition, and deleting the definition in the summarization turn makes some upstreams
        // reject the whole compaction request. The definition is kept, and `tool_choice: "none"`
        // guarantees that the summarization turn makes no new calls (it must also be added when
        // the original request had no `tool_choice`).
        let mut body = json!({
            "model": "gpt-6.1-sol",
            "stream": true,
            "store": false,
            "input": [
                { "type": "message", "role": "user", "content": [
                    { "type": "input_text", "text": "This is a transport diagnostic. Reply with exactly OK." }
                ]},
                { "type": "web_search_call", "id": "ws_diagnostic_1", "status": "completed",
                  "action": { "type": "search", "query": "Codex documentation" } },
                { "type": "compaction_trigger" }
            ],
            "tools": [{ "type": "web_search" }]
        });
        assert!(prepare_native_third_party_request(&mut body));
        assert_eq!(body["tools"], json!([{ "type": "web_search" }]));
        assert_eq!(body["tool_choice"], "none");
        let input = body["input"].as_array().unwrap();
        assert_eq!(input[1]["type"], "web_search_call");
        assert_eq!(input[2]["content"][0]["text"], COMPACT_PROMPT);
    }

    #[test]
    fn summary_turn_without_tools_drops_stale_tool_fields() {
        // A request without tools keeps the original behavior: do not introduce tool_choice, and
        // clear stale call-related fields.
        let mut body = json!({
            "model": "kimi-k3",
            "input": [
                { "type": "message", "role": "user", "content": "hi" },
                { "type": "compaction_trigger" }
            ],
            "tool_choice": "auto",
            "parallel_tool_calls": true
        });
        assert!(prepare_native_third_party_request(&mut body));
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
        assert!(body.get("parallel_tool_calls").is_none());
    }

    #[test]
    fn official_scrub_leaves_native_history_byte_identical() {
        let mut body = json!({
            "store": false,
            "input": [
                { "type": "message", "id": "msg_1", "role": "assistant", "content": [] },
                { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAAA" },
                { "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "shell", "arguments": "{}" },
                { "type": "compaction", "id": "cmp_1", "encrypted_content": "gAAAA-openai" },
                { "type": "message", "role": "user", "content": "go" }
            ]
        });
        let before = body.clone();
        assert!(!scrub_ccswitch_state_for_official(&mut body));
        assert_eq!(body, before);
    }

    #[test]
    fn official_scrub_removes_third_party_state() {
        let mut body = json!({
            "store": false,
            "input": [
                { "type": "reasoning", "id": "rs_resp_chat", "summary": [{ "type": "summary_text", "text": "t" }] },
                { "type": "reasoning", "id": "rs_resp_msg_0", "summary": [],
                  "encrypted_content": "ccswitch-anthropic-thinking-v1:abc" },
                { "type": "message", "id": "resp_msg_01_msg_0", "role": "assistant",
                  "content": [{ "type": "output_text", "text": "hi" }] },
                { "type": "compaction", "id": "cmp_2", "encrypted_content": encode_compaction_summary("done so far") },
                { "type": "message", "role": "user", "content": "next" }
            ]
        });
        assert!(scrub_ccswitch_state_for_official(&mut body));
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 3);
        assert!(input[0].get("id").is_none());
        assert_eq!(input[0]["content"][0]["text"], "hi");
        assert_eq!(
            input[1]["content"][0]["text"],
            format!("{SUMMARY_PREFIX}\ndone so far")
        );
        assert_eq!(input[2]["content"], "next");
    }

    #[test]
    fn compaction_turn_only_completes_on_a_normal_stop() {
        for normal in [
            None,
            Some("stop"),
            Some("end_turn"),
            Some("stop_sequence"),
            Some("STOP"),
        ] {
            assert_eq!(compaction_incomplete_reason(normal), None, "{normal:?}");
        }
        for (reason, expected) in [
            ("length", "max_output_tokens"),
            ("max_tokens", "max_output_tokens"),
            ("content_filter", "content_filter"),
            ("sensitive", "content_filter"),
            ("refusal", "content_filter"),
            (
                "insufficient_system_resource",
                "insufficient_system_resource",
            ),
            ("tool_calls", "tool_calls"),
        ] {
            assert_eq!(
                compaction_incomplete_reason(Some(reason)).as_deref(),
                Some(expected),
                "{reason}"
            );
        }
    }

    #[tokio::test]
    async fn native_stream_appends_single_compaction_item_before_completed() {
        let events = run_native(concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"sum\"}\n\n",
            "event: response.output_item.done\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"summary text\"}]}}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[{\"type\":\"message\"}]}}\n\n"
        ))
        .await;
        let types: Vec<&str> = events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            types,
            [
                "response.output_text.delta",
                "response.output_item.done",
                "response.output_item.done",
                "response.completed"
            ]
        );
        let item = &events[2]["item"];
        assert_eq!(item["type"], "compaction");
        assert_eq!(events[2]["output_index"], 1);
        assert_eq!(
            decode_compaction_summary(item["encrypted_content"].as_str().unwrap()).as_deref(),
            Some("summary text")
        );
        let output = events[3]["response"]["output"].as_array().unwrap();
        assert_eq!(
            output
                .iter()
                .filter(|item| item["type"] == "compaction")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn native_stream_reports_truncated_or_empty_summary_as_retryable() {
        let incomplete = run_native(
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"incomplete\",\"output\":[]}}\n\n",
        )
        .await;
        assert_eq!(incomplete.last().unwrap()["type"], "response.incomplete");

        let empty = run_native(
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n",
        )
        .await;
        assert_eq!(empty.last().unwrap()["type"], "response.failed");
    }
}

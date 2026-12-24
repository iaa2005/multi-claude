//! Responses ciphertext rectifier
//!
//! The same Codex thread can switch back and forth between official and third-party, and each
//! Responses backend only recognizes ciphertext it issued itself: the `encrypted_content` of
//! reasoning items, compaction items, and encrypted fragments in function output. The cleanup
//! before sending (`providers::codex_compaction`) only recognizes content wrapped by MultiClaude
//! itself; the origin of ciphertext issued by other native Responses upstreams can't be seen, so
//! we can only wait until the upstream explicitly says "cannot verify", then remove the reasoning
//! items and encrypted fragments from the request and resend once to the same provider (precedent:
//! the thinking signature rectifier).
//!
//! Reasoning items may also carry no ciphertext and put the thinking text directly in `content`
//! (MiniMax); OpenAI-family upstreams don't accept that either, so the reasoning items are removed
//! and resent by the same rule.
//!
//! Mainly relies on the upstream's self-evident errors (error codes or fixed wording, taken from
//! real measurements of opencodex). The only exception is third parties with Codex's native
//! Responses: how they report unrecognized compaction items can't be enumerated, so when the
//! request carries a compaction item of unknown origin, 400 / 422 also retry once, replacing only
//! the compaction items.
//!
//! Subagent tasks are an exception: Codex's new collaboration tools hand the task assigned by the
//! main agent to the main agent's backend for encryption and put it in the `agent_message` at the
//! end of the request. Removing it would leave the subagent without a task, so this one is left
//! alone; when the upstream can't decrypt it, return an error explaining why
//! ([`unreadable_agent_task_error`]) rather than letting the subagent work on an empty task.

use super::error::ProxyError;
use super::providers::codex_compaction::{
    compaction_item_replay_text, is_compaction_item, is_unrecognized_compaction_item,
    strip_mismatched_item_id, user_message_item,
};
use super::types::RectifierConfig;
use serde_json::{json, Value};

/// The ChatGPT backend's exact words when it can't decrypt the encrypted fragment in function
/// output (HTTP 502).
const ENCRYPTED_FUNCTION_OUTPUT_REJECTION: &str =
    "Encrypted function output content could not be decrypted or decoded.";

/// Encrypted fragments removed from function output and agent_message are replaced with this
/// sentence.
const ENCRYPTED_PART_PLACEHOLDER: &str = "[encrypted content omitted]";

/// The error code returned to Codex when a subagent can't read its task (same as opencodex's error
/// of the same name).
const UNREADABLE_AGENT_TASK_CODE: &str = "unreadable_encrypted_agent_task";

/// The explanation returned to Codex when a subagent can't read its task.
const UNREADABLE_AGENT_TASK_MESSAGE: &str = "子 agent 的任务由主 agent 那家供应商加密，当前供应商解不开（主、子 agent 不在同一家）。可以在 MultiClaude 设置 → 应用配置 → Codex 里打开「聚合模式下子 agent 用经典工具」后重启 Codex，或让子 agent 用和主 agent 同一家的模型。 (The sub-agent task was encrypted by the main agent's provider and this provider cannot read it. Turn on \"Classic sub-agent tools in aggregation\" under MultiClaude Settings > App config > Codex and restart Codex, or give the sub-agent a model from the main agent's provider.)";

/// The upstream rejected the ciphertext in the request; which state to remove before retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpaqueStateRejection {
    /// Clear the state left by another provider's turns: remove reasoning items, replace encrypted
    /// fragments in function output and agent_message with placeholder text, and drop ids whose
    /// prefix doesn't match the item type.
    pub reasoning: bool,
    /// Replace compaction items with text (markers without a payload are removed outright). A
    /// compaction item is the only carrier of the whole earlier conversation:
    /// - Official: replace only when the error explicitly names compaction. Third-party turns'
    ///   compaction is wrapped by MultiClaude and already turned into text before sending, so
    ///   compaction ciphertext that reaches the official backend was all issued by the official
    ///   backend itself.
    /// - Third-party: replace as soon as it is rejected. The compaction ciphertext it receives was
    ///   most likely issued by the official backend (switched over in Stack mode).
    pub compaction: bool,
}

/// Rectification result
#[derive(Debug, Clone, Default)]
pub struct OpaqueStateRectifyResult {
    /// Whether rectification was applied
    pub applied: bool,
    /// Number of reasoning items removed
    pub removed_reasoning_items: usize,
    /// Number of compaction items replaced with text or removed
    pub replaced_compaction_items: usize,
    /// Number of encrypted fragments replaced with placeholder text
    pub replaced_encrypted_parts: usize,
    /// Number of other-format item ids removed
    pub removed_foreign_ids: usize,
}

/// Whether the upstream rejected because it couldn't verify the ciphertext in the request.
/// Governed by the rectifier master switch.
///
/// `codex_third_party`: Codex forwarded as is to a non-official native Responses upstream.
pub fn detect_opaque_state_rejection(
    error: &ProxyError,
    config: &RectifierConfig,
    request: &Value,
    codex_third_party: bool,
) -> Option<OpaqueStateRejection> {
    if !config.enabled {
        return None;
    }
    let ProxyError::UpstreamError { status, body } = error else {
        return None;
    };

    if let Some(body) = body {
        let payload = serde_json::from_str::<Value>(body).ok();
        let messages = payload.as_ref().map(error_messages).unwrap_or_default();
        let rejected = match *status {
            400..=499 => is_self_identified_rejection(body, payload.as_ref(), &messages, request),
            // The ChatGPT backend returns 502 when it can't decrypt the encrypted fragment in
            // function output; only this one is recognized.
            502 => is_encrypted_function_output_rejection(body, &messages),
            _ => false,
        };
        if rejected {
            return Some(OpaqueStateRejection {
                reasoning: true,
                compaction: codex_third_party
                    || messages
                        .iter()
                        .any(|message| message.contains("compaction")),
            });
        }
    }

    // When a non-official gateway doesn't recognize the official compaction item, the error
    // wording varies between vendors and may not even be JSON. You only get here when the request
    // carries a compaction item of unknown origin (after switching providers and compacting), at
    // most one extra time per request; only the compaction items are replaced, reasoning items
    // are sent as usual, so this provider's own reasoning continuity isn't thrown away for
    // nothing.
    let unrecognized_compaction = request
        .get("input")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(is_unrecognized_compaction_item));
    (codex_third_party && matches!(*status, 400 | 422) && unrecognized_compaction).then_some(
        OpaqueStateRejection {
            reasoning: false,
            compaction: true,
        },
    )
}

/// Whether the upstream's error body is self-evidently unable to verify the ciphertext in the
/// request (error code or fixed wording).
fn is_self_identified_rejection(
    body: &str,
    payload: Option<&Value>,
    messages: &[&str],
    request: &Value,
) -> bool {
    is_encrypted_function_output_rejection(body, messages)
        || payload.is_some_and(is_coded_rejection)
        || messages.iter().any(|message| is_rejection_message(message))
        || (messages
            .iter()
            .any(|message| is_content_array_rejection(message))
            && carries_plaintext_reasoning(request))
}

/// A failure event that arrives before any output in the stream: whether its `error` object is
/// self-evidently unable to verify the ciphertext in the request. If so, return an upstream error
/// treated as HTTP 400, handed to [`detect_opaque_state_rejection`] to go through the same
/// rectification as an HTTP error; if not, return `None` and the stream is handed to the client as
/// usual.
pub fn in_stream_rejection(error: &Value, request: &Value) -> Option<ProxyError> {
    let payload = json!({ "error": error });
    let body = payload.to_string();
    let messages = error_messages(&payload);
    is_self_identified_rejection(&body, Some(&payload), &messages, request).then(|| {
        ProxyError::UpstreamError {
            status: 400,
            body: Some(body.clone()),
        }
    })
}

/// Items at the end of the request: Codex puts this turn's new input last, and only additional
/// items such as the compaction trigger and tool list can follow it (same rule as opencodex's
/// `findEnvelope`).
fn current_input_index(items: &[Value]) -> Option<usize> {
    items.iter().rposition(|item| {
        !matches!(
            item.get("type").and_then(Value::as_str),
            Some("compaction_trigger" | "additional_tools")
        )
    })
}

/// Whether this turn's new input is an `agent_message` with ciphertext: a task dispatched to a
/// subagent by Codex's new collaboration tools, which only the main agent's backend can decrypt.
pub fn carries_encrypted_agent_task(request: &Value) -> bool {
    let Some(items) = request.get("input").and_then(Value::as_array) else {
        return false;
    };
    current_input_index(items).is_some_and(|index| {
        let item = &items[index];
        item.get("type").and_then(Value::as_str) == Some("agent_message")
            && item
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|parts| parts.iter().any(is_encrypted_part))
    })
}

/// Subagent can't read its task: the upstream can't decrypt the ciphertext of the task at the end
/// of the request. HTTP 400, Codex won't retry.
pub fn unreadable_agent_task_error() -> ProxyError {
    ProxyError::UpstreamError {
        status: 400,
        body: Some(
            json!({
                "error": {
                    "type": "invalid_request_error",
                    "code": UNREADABLE_AGENT_TASK_CODE,
                    "message": UNREADABLE_AGENT_TASK_MESSAGE,
                }
            })
            .to_string(),
        ),
    }
}

/// The places in the error body where the original error text may be: `error.message`, a flat
/// `message`, a string-form `error` (xAI), `detail`.
fn error_messages(payload: &Value) -> Vec<&str> {
    [
        payload.pointer("/error/message"),
        payload.get("message"),
        payload.get("error"),
        payload.get("detail"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect()
}

fn is_encrypted_function_output_rejection(body: &str, messages: &[&str]) -> bool {
    body.trim() == ENCRYPTED_FUNCTION_OUTPUT_REJECTION
        || messages.contains(&ENCRYPTED_FUNCTION_OUTPUT_REJECTION)
}

fn is_coded_rejection(payload: &Value) -> bool {
    // OpenAI：{"error":{"type":"invalid_request_error","code":"invalid_encrypted_content",...}}
    if payload.pointer("/error/code").and_then(Value::as_str) == Some("invalid_encrypted_content") {
        return true;
    }
    // xAI：{"code":"invalid-argument","error":"Could not decrypt the provided encrypted_content ..."}
    payload.get("code").and_then(Value::as_str) == Some("invalid-argument")
        && payload
            .get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| {
                error.starts_with("Could not decode the compaction blob")
                    || error.starts_with("Could not decrypt the provided encrypted_content")
            })
}

fn is_rejection_message(message: &str) -> bool {
    // The ChatGPT backend's exact words without an error code: "The encrypted content ... could
    // not be verified. ..."
    (message.starts_with("The encrypted content") && message.contains("could not be verified"))
        // Reasoning ciphertext issued by another identity: "reasoning `encrypted_content` was not
        // issued to this caller"
        || (message.contains("was not issued to this caller")
            && (message.contains("encrypted_content") || message.contains("reasoning")))
        // Another provider's item id has the wrong format: "Invalid 'input[19].id': '…_msg_35'.
        // Expected an ID that begins with 'msg'."
        || (message.contains("Invalid 'input[") && message.contains("Expected an ID that begins with"))
        // Looking up a reasoning item by id with store:false: "Item with id 'rs_…' not found.
        // Items are not persisted when `store` is set to false. ..."
        || (message.contains("not found") && message.contains("Items are not persisted when"))
}

/// OpenAI doesn't accept reasoning items with content: "Invalid 'input[N].content': array too
/// long. Expected an array with maximum length 0, ..." (error code `array_above_max_length`).
fn is_content_array_rejection(message: &str) -> bool {
    message.contains("Invalid 'input[")
        && message.contains(".content': array too long")
        && message.contains("maximum length 0")
}

/// The request contains a reasoning item with the thinking text in `content` (MiniMax native
/// Responses issues them this way).
fn carries_plaintext_reasoning(request: &Value) -> bool {
    request
        .get("input")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.get("type").and_then(Value::as_str) == Some("reasoning")
                    && item
                        .get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|content| !content.is_empty())
            })
        })
}

/// Remove the state in the request that the upstream may be unable to verify (according to the two
/// switches of `rejection`):
/// - Reasoning items are removed entirely. They only carry ciphertext (or an id to look up), and
///   on rejection you can't tell which one is another provider's; after removal, the same history
///   rectifies to the same result every time, so the cached prefix is stable across retries.
/// - Encrypted fragments in function output and agent_message are replaced with placeholder text;
///   the agent_message at the end of the request (the task assigned to the subagent this turn) is
///   left alone.
/// - Ids of messages and function calls that aren't in OpenAI format (issued by others) are
///   removed, on the same switch as reasoning items: both come from other providers' turns, so
///   deal with them in one go on rejection and one retry is enough.
/// - Compaction items are replaced with text (MultiClaude's summary is decoded back to its body,
///   another provider's becomes an explanatory sentence); markers without a payload are removed
///   outright.
///
/// Only items in `input` are touched; other items such as the compaction trigger are kept as is
/// and left to the usual handling at forwarding time.
pub fn rectify_opaque_state(
    body: &mut Value,
    rejection: OpaqueStateRejection,
) -> OpaqueStateRectifyResult {
    let mut result = OpaqueStateRectifyResult::default();
    let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return result;
    };

    let current = current_input_index(items);
    let mut rectified = Vec::with_capacity(items.len());
    for (index, mut item) in std::mem::take(items).into_iter().enumerate() {
        let item_type = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        match item_type.as_str() {
            // The task assigned to the subagent this turn: replacing the ciphertext would leave
            // it without a task, so keep it as is (see the module description).
            "agent_message" if Some(index) == current => {}
            "reasoning" if rejection.reasoning => {
                result.removed_reasoning_items += 1;
                continue;
            }
            "function_call_output" | "custom_tool_call_output" if rejection.reasoning => {
                result.replaced_encrypted_parts += replace_encrypted_parts(item.get_mut("output"));
            }
            "agent_message" if rejection.reasoning => {
                result.replaced_encrypted_parts += replace_encrypted_parts(item.get_mut("content"));
            }
            _ if rejection.compaction && is_compaction_item(&item) => {
                result.replaced_compaction_items += 1;
                if let Some(text) = compaction_item_replay_text(&item) {
                    rectified.push(user_message_item(&text));
                }
                continue;
            }
            _ => {}
        }
        // Ids issued by others (MiniMax's `<hex>_msg_N`, `<hex>_fc_N`) fail OpenAI's prefix
        // validation
        if rejection.reasoning && strip_mismatched_item_id(&mut item, &item_type) {
            result.removed_foreign_ids += 1;
        }
        rectified.push(item);
    }
    *items = rectified;

    result.applied = result.removed_reasoning_items
        + result.replaced_compaction_items
        + result.replaced_encrypted_parts
        + result.removed_foreign_ids
        > 0;
    result
}

fn is_encrypted_part(part: &Value) -> bool {
    part.get("type").and_then(Value::as_str) == Some("encrypted_content")
        && part
            .get("encrypted_content")
            .and_then(Value::as_str)
            .is_some_and(|content| !content.is_empty())
}

fn replace_encrypted_parts(parts: Option<&mut Value>) -> usize {
    let Some(parts) = parts.and_then(Value::as_array_mut) else {
        return 0;
    };
    let mut replaced = 0;
    for part in parts {
        if is_encrypted_part(part) {
            *part = json!({ "type": "input_text", "text": ENCRYPTED_PART_PLACEHOLDER });
            replaced += 1;
        }
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::providers::codex_compaction::{
        encode_compaction_summary, OPAQUE_COMPACTION_NOTE, SUMMARY_PREFIX,
    };

    const OFFICIAL: bool = false;
    const THIRD_PARTY: bool = true;

    const ALL_STATE: OpaqueStateRejection = OpaqueStateRejection {
        reasoning: true,
        compaction: true,
    };
    const REASONING_ONLY: OpaqueStateRejection = OpaqueStateRejection {
        reasoning: true,
        compaction: false,
    };
    const COMPACTION_ONLY: OpaqueStateRejection = OpaqueStateRejection {
        reasoning: false,
        compaction: true,
    };

    fn upstream(status: u16, body: Value) -> ProxyError {
        ProxyError::UpstreamError {
            status,
            body: Some(body.to_string()),
        }
    }

    fn detect(error: &ProxyError) -> Option<OpaqueStateRejection> {
        detect_opaque_state_rejection(error, &RectifierConfig::default(), &json!({}), OFFICIAL)
    }

    fn detect_with(
        error: &ProxyError,
        request: &Value,
        codex_third_party: bool,
    ) -> Option<OpaqueStateRejection> {
        detect_opaque_state_rejection(
            error,
            &RectifierConfig::default(),
            request,
            codex_third_party,
        )
    }

    #[test]
    fn detects_self_identified_rejections() {
        let coded = upstream(
            400,
            json!({ "error": { "type": "invalid_request_error", "code": "invalid_encrypted_content",
                               "message": "Encrypted content is invalid." } }),
        );
        assert_eq!(detect(&coded), Some(REASONING_ONLY));

        let unverifiable = upstream(
            400,
            json!({ "error": { "type": "invalid_request_error", "code": null,
                               "message": "The encrypted content gAAA could not be verified. Reason: Encrypted content could not be decrypted or parsed." } }),
        );
        assert!(detect(&unverifiable).is_some());

        let caller = upstream(
            400,
            json!({ "error": { "type": "invalid_request_error",
                               "message": "reasoning `encrypted_content` was not issued to this caller" } }),
        );
        assert!(detect(&caller).is_some());

        let not_found = upstream(
            404,
            json!({ "error": { "type": "invalid_request_error", "param": "input",
                               "message": "Item with id 'rs_resp_1' not found. Items are not persisted when `store` is set to false. Try again with `store` to `true`, or remove this item from your input." } }),
        );
        assert!(detect(&not_found).is_some());

        let xai = upstream(
            400,
            json!({ "code": "invalid-argument", "error": "Could not decode the compaction blob: bad" }),
        );
        assert_eq!(detect(&xai), Some(ALL_STATE));

        let function_output = ProxyError::UpstreamError {
            status: 502,
            body: Some(ENCRYPTED_FUNCTION_OUTPUT_REJECTION.to_string()),
        };
        assert!(detect(&function_output).is_some());
    }

    /// MiniMax's reasoning items put the thinking text in `content`, which OpenAI-family upstreams
    /// don't accept (measured: packycode relaying gpt-6-astra, 2026-10-03). Recognize it only when
    /// the request actually carries such an item; the same sentence about some other content
    /// doesn't count.
    #[test]
    fn detects_plaintext_reasoning_content_rejection() {
        let rejection = upstream(
            400,
            json!({ "error": { "type": "packy_invalid_request_error", "code": "invalid_request_error", "param": "",
                               "message": "[ArrayParam] [input[2].content] [array_above_max_length] Invalid 'input[2].content': array too long. Expected an array with maximum length 0, but got an array with length 1 instead. (request id: 01M40DR9R08MZWH7F7XEF2PWHY)" } }),
        );
        let plaintext = json!({ "input": [
            { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
            { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "ok" }] },
            { "type": "reasoning", "id": "070fee_rs", "summary": [],
              "content": [{ "type": "reasoning_text", "text": "thinking" }] }
        ] });
        assert_eq!(
            detect_with(&rejection, &plaintext, OFFICIAL),
            Some(REASONING_ONLY)
        );
        assert_eq!(
            detect_with(&rejection, &plaintext, THIRD_PARTY),
            Some(ALL_STATE)
        );

        let encrypted_only = json!({ "input": [
            { "type": "reasoning", "id": "rs_1", "summary": [], "content": null, "encrypted_content": "gAAAA" },
            { "type": "reasoning", "id": "rs_2", "summary": [], "content": [] }
        ] });
        assert_eq!(detect_with(&rejection, &encrypted_only, THIRD_PARTY), None);

        let foreign_id = upstream(
            400,
            json!({ "error": { "code": "invalid_request_error",
                               "message": "[ApiIdParam] [input[19].id] [invalid_id_prefix] Invalid 'input[19].id': '070ff2d8f785aadf67bc4cd4c344154b_msg_35'. Expected an ID that begins with 'msg'." } }),
        );
        assert_eq!(detect(&foreign_id), Some(REASONING_ONLY));
    }

    /// One retry must clear both things left by a MiniMax turn: reasoning items with the original
    /// text, and ids not in OpenAI format.
    #[test]
    fn rectify_clears_minimax_turns_in_one_pass() {
        let mut body = json!({ "input": [
            { "type": "message", "id": "msg_01a1", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
            { "type": "reasoning", "id": "070ff2_rs_1", "summary": [],
              "content": [{ "type": "reasoning_text", "text": "thinking" }] },
            { "type": "function_call", "id": "070ff2_fc_2", "call_id": "call_9", "name": "exec_command", "arguments": "{}" },
            { "type": "function_call_output", "id": "fco_01a1", "call_id": "call_9", "output": "ok" },
            { "type": "message", "id": "070ff2_msg_3", "role": "assistant", "content": [{ "type": "output_text", "text": "done" }] },
            { "type": "function_call", "id": "fc_grok_0", "call_id": "call_1", "name": "exec_command", "arguments": "{}" }
        ] });
        let result = rectify_opaque_state(&mut body, REASONING_ONLY);
        assert!(result.applied);
        assert_eq!(result.removed_reasoning_items, 1);
        assert_eq!(result.removed_foreign_ids, 2);

        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 5);
        assert_eq!(input[0]["id"], "msg_01a1");
        assert!(input[1].get("id").is_none());
        assert_eq!(input[1]["call_id"], "call_9");
        assert_eq!(input[2]["id"], "fco_01a1");
        assert!(input[3].get("id").is_none());
        assert_eq!(input[4]["id"], "fc_grok_0");

        // A retry that only replaces compaction items doesn't touch ids.
        let mut body = json!({ "input": [
            { "type": "message", "id": "070ff2_msg_3", "role": "assistant", "content": [] }
        ] });
        assert!(!rectify_opaque_state(&mut body, COMPACTION_ONLY).applied);
        assert_eq!(body["input"][0]["id"], "070ff2_msg_3");
    }

    #[test]
    fn ignores_unrelated_errors_and_respects_master_switch() {
        let unrelated = upstream(
            400,
            json!({ "error": { "type": "invalid_request_error", "message": "Invalid value for 'model'." } }),
        );
        assert_eq!(detect(&unrelated), None);

        // For 5xx only the one function output wording counts.
        let server = upstream(
            500,
            json!({ "error": { "code": "invalid_encrypted_content" } }),
        );
        assert_eq!(detect(&server), None);

        let coded = upstream(
            400,
            json!({ "error": { "code": "invalid_encrypted_content" } }),
        );
        let disabled = RectifierConfig {
            enabled: false,
            ..RectifierConfig::default()
        };
        assert_eq!(
            detect_opaque_state_rejection(&coded, &disabled, &json!({}), THIRD_PARTY),
            None
        );
        assert_eq!(detect(&ProxyError::Timeout("slow".to_string())), None);
    }

    #[test]
    fn third_party_rejections_also_replace_compaction() {
        // The compaction ciphertext a third party receives was most likely issued by the official
        // backend: a self-evident rejection replaces it too even without naming compaction.
        let coded = upstream(
            400,
            json!({ "error": { "code": "invalid_encrypted_content" } }),
        );
        assert_eq!(
            detect_with(&coded, &json!({}), THIRD_PARTY),
            Some(ALL_STATE)
        );
        assert_eq!(
            detect_with(&coded, &json!({}), OFFICIAL),
            Some(REASONING_ONLY)
        );
    }

    #[test]
    fn third_party_unrecognized_compaction_retries_on_any_bad_request() {
        let foreign = json!({ "input": [
            { "type": "message", "role": "user", "content": "hi" },
            { "type": "compaction", "encrypted_content": "gAAAA-openai" }
        ] });
        let marker = json!({ "input": [{ "type": "context_compaction" }] });
        let own = json!({ "input": [
            { "type": "compaction", "encrypted_content": encode_compaction_summary("done") }
        ] });
        let unknown_type = upstream(
            400,
            json!({ "error": { "message": "unsupported input item type: compaction" } }),
        );
        let plain_text = ProxyError::UpstreamError {
            status: 422,
            body: Some("bad input".to_string()),
        };

        assert_eq!(
            detect_with(&unknown_type, &foreign, THIRD_PARTY),
            Some(COMPACTION_ONLY)
        );
        assert_eq!(
            detect_with(&plain_text, &marker, THIRD_PARTY),
            Some(COMPACTION_ONLY)
        );
        // Official, no compaction item of unknown origin, other status codes: don't touch.
        assert_eq!(detect_with(&unknown_type, &foreign, OFFICIAL), None);
        assert_eq!(detect_with(&unknown_type, &own, THIRD_PARTY), None);
        assert_eq!(
            detect_with(&upstream(404, json!({})), &foreign, THIRD_PARTY),
            None
        );
        assert_eq!(
            detect_with(&upstream(500, json!({})), &foreign, THIRD_PARTY),
            None
        );
    }

    fn mixed_history() -> Value {
        json!({
            "model": "gpt-5.5",
            "store": false,
            "input": [
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
                { "type": "compaction", "id": "cmp_1", "encrypted_content": "gAAAA-openai" },
                { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAAA-other-org" },
                { "type": "reasoning", "id": "rs_resp_chat", "summary": [{ "type": "summary_text", "text": "t" }] },
                { "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "shell", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "call_1", "output": [
                    { "type": "input_text", "text": "ok" },
                    { "type": "encrypted_content", "encrypted_content": "enc_opaque" }
                ] },
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "next" }] }
            ]
        })
    }

    #[test]
    fn rectify_drops_reasoning_and_keeps_official_compaction() {
        let mut body = mixed_history();
        let result = rectify_opaque_state(&mut body, REASONING_ONLY);
        assert!(result.applied);
        assert_eq!(result.removed_reasoning_items, 2);
        assert_eq!(result.replaced_encrypted_parts, 1);
        assert_eq!(result.replaced_compaction_items, 0);

        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 5);
        assert!(input.iter().all(|item| item["type"] != "reasoning"));
        assert_eq!(input[1]["encrypted_content"], "gAAAA-openai");
        assert_eq!(
            input[3]["output"][1],
            json!({ "type": "input_text", "text": ENCRYPTED_PART_PLACEHOLDER })
        );
        assert_eq!(input[3]["output"][0]["text"], "ok");
    }

    #[test]
    fn rectify_replaces_compaction_when_asked() {
        let mut body = mixed_history();
        body["input"].as_array_mut().unwrap().push(
            json!({ "type": "compaction", "encrypted_content": encode_compaction_summary("done") }),
        );
        let result = rectify_opaque_state(&mut body, ALL_STATE);
        assert_eq!(result.replaced_compaction_items, 2);

        let input = body["input"].as_array().unwrap();
        assert_eq!(input[1]["content"][0]["text"], OPAQUE_COMPACTION_NOTE);
        assert_eq!(
            input.last().unwrap()["content"][0]["text"],
            format!("{SUMMARY_PREFIX}\ndone")
        );
    }

    #[test]
    fn compaction_only_rectify_keeps_reasoning_and_drops_markers() {
        let mut body = mixed_history();
        body["input"]
            .as_array_mut()
            .unwrap()
            .insert(2, json!({ "type": "context_compaction" }));
        let result = rectify_opaque_state(&mut body, COMPACTION_ONLY);
        assert!(result.applied);
        assert_eq!(result.replaced_compaction_items, 2);
        assert_eq!(result.removed_reasoning_items, 0);
        assert_eq!(result.replaced_encrypted_parts, 0);

        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 7);
        assert_eq!(input[1]["content"][0]["text"], OPAQUE_COMPACTION_NOTE);
        assert!(input
            .iter()
            .all(|item| item["type"] != "context_compaction"));
        assert_eq!(
            input
                .iter()
                .filter(|item| item["type"] == "reasoning")
                .count(),
            2
        );
        assert_eq!(input[5]["output"][1]["type"], "encrypted_content");
    }

    fn agent_message(ciphertext: &str) -> Value {
        json!({ "type": "agent_message", "author": "/root", "recipient": "/root/worker", "content": [
            { "type": "input_text", "text": "Message Type: NEW_TASK\nPayload:\n" },
            { "type": "encrypted_content", "encrypted_content": ciphertext }
        ] })
    }

    /// The trailing agent_message is the task assigned to the subagent this turn and is kept as
    /// is; earlier ones are replaced with placeholder text as usual. The compaction trigger and
    /// tool list after the end don't count as this turn's input.
    #[test]
    fn rectify_keeps_the_current_sub_agent_task() {
        for trailer in [None, Some("compaction_trigger"), Some("additional_tools")] {
            let mut input = vec![
                agent_message("gAAAA-older-task"),
                json!({ "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAAA" }),
                agent_message("gAAAA-current-task"),
            ];
            if let Some(trailer) = trailer {
                input.push(json!({ "type": trailer }));
            }
            let mut body = json!({ "input": input });
            assert!(carries_encrypted_agent_task(&body), "{trailer:?}");

            let result = rectify_opaque_state(&mut body, REASONING_ONLY);
            assert_eq!(result.removed_reasoning_items, 1);
            assert_eq!(result.replaced_encrypted_parts, 1);
            let input = body["input"].as_array().unwrap();
            assert_eq!(
                input[0]["content"][1],
                json!({ "type": "input_text", "text": ENCRYPTED_PART_PLACEHOLDER })
            );
            assert_eq!(
                input[1]["content"][1]["encrypted_content"],
                "gAAAA-current-task"
            );
        }
    }

    #[test]
    fn only_a_trailing_encrypted_agent_message_is_a_sub_agent_task() {
        let user = json!({ "role": "user", "content": [{ "type": "input_text", "text": "next" }] });
        let plaintext = json!({ "type": "agent_message", "content": [
            { "type": "input_text", "text": "do it" }
        ] });
        for input in [
            json!([agent_message("gAAAA"), user]),
            json!([plaintext]),
            json!([agent_message("")]),
            json!([]),
        ] {
            assert!(
                !carries_encrypted_agent_task(&json!({ "input": input })),
                "{input}"
            );
        }
        assert!(!carries_encrypted_agent_task(&json!({})));
    }

    #[test]
    fn in_stream_failures_follow_the_same_rejection_rules() {
        let request = json!({ "input": [agent_message("gAAAA")] });
        let rejection = in_stream_rejection(
            &json!({ "code": "server_error", "message": ENCRYPTED_FUNCTION_OUTPUT_REJECTION }),
            &request,
        )
        .expect("rejection");
        assert_eq!(
            detect_with(&rejection, &request, THIRD_PARTY),
            Some(ALL_STATE)
        );
        assert!(in_stream_rejection(
            &json!({ "code": "invalid_encrypted_content", "message": "x" }),
            &request
        )
        .is_some());
        assert!(in_stream_rejection(
            &json!({ "code": "server_error", "message": "backend exploded" }),
            &request
        )
        .is_none());
    }

    #[test]
    fn the_unreadable_task_error_is_a_non_retryable_explanation() {
        let ProxyError::UpstreamError {
            status,
            body: Some(body),
        } = unreadable_agent_task_error()
        else {
            panic!("upstream error");
        };
        assert_eq!(status, 400);
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"]["code"], UNREADABLE_AGENT_TASK_CODE);
        assert_eq!(body["error"]["message"], UNREADABLE_AGENT_TASK_MESSAGE);
        // Our own explanation must not again be taken as a rejection of another provider's
        // ciphertext, triggering another round of rectify-and-retry.
        let error = unreadable_agent_task_error();
        let request = json!({ "input": [agent_message("gAAAA")] });
        assert_eq!(detect_with(&error, &request, THIRD_PARTY), None);
    }

    #[test]
    fn rectify_is_a_no_op_without_opaque_state() {
        let mut body = json!({
            "input": [
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
                { "type": "compaction_trigger" }
            ]
        });
        let before = body.clone();
        let result = rectify_opaque_state(&mut body, ALL_STATE);
        assert!(!result.applied);
        assert_eq!(body, before);
    }
}

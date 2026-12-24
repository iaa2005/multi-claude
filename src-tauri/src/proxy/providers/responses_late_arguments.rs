//! Native Responses passthrough (upstreams other than the official one): fill in late-arriving
//! function call arguments.
//!
//! MiniMax's `/v1/responses` emits events out of order with a long history (when the whole
//! arguments are output at once): first `function_call_arguments.done` and `output_item.done`,
//! both with `arguments` as an empty string, then the only `function_call_arguments.delta`
//! carrying the full arguments, and finally the arguments in `response.completed` are correct
//! (measured 2026-10-03). Codex settles the call at `output_item.done`, gets an empty string, and
//! every tool reports `failed to parse function arguments`.
//!
//! Only the response is touched here: the two end events with empty arguments are held back first,
//! and when the first later event that is not an argument delta arrives, the arguments are filled
//! in from the accumulated deltas (or the entry with the same id in `response.completed`) and then
//! sent. In streams with the normal order the end events already carry arguments and are passed
//! through as is; for calls that really have no arguments, the held events are re-sent as is. Not
//! one byte of the request is changed.

use std::collections::HashMap;

use bytes::Bytes;
use futures::stream::{Stream, StreamExt};
use serde_json::Value;

use crate::proxy::sse::{append_utf8_safe, strip_sse_field, take_sse_block};

/// One SSE block and the event parsed from it (None for blocks that are not JSON).
struct Block {
    raw: String,
    event_name: Option<String>,
    event: Option<Value>,
}

impl Block {
    fn parse(raw: &str) -> Self {
        let mut event_name = None;
        let mut data_parts = Vec::new();
        for line in raw.lines() {
            if let Some(event) = strip_sse_field(line, "event") {
                event_name = Some(event.trim().to_string());
            }
            if let Some(data) = strip_sse_field(line, "data") {
                data_parts.push(data);
            }
        }
        let event = (!data_parts.is_empty())
            .then(|| serde_json::from_str::<Value>(&data_parts.join("\n")).ok())
            .flatten();
        Self {
            raw: raw.to_string(),
            event_name,
            event,
        }
    }

    fn event_type(&self) -> Option<&str> {
        self.event.as_ref()?.get("type")?.as_str()
    }

    /// A function call end event with empty arguments; returns the item id.
    fn empty_function_call_end(&self) -> Option<String> {
        let event = self.event.as_ref()?;
        let (item_id, arguments) = match self.event_type()? {
            "response.function_call_arguments.done" => {
                (event.get("item_id")?, event.get("arguments"))
            }
            "response.output_item.done" => {
                let item = event.get("item")?;
                if item.get("type")?.as_str()? != "function_call" {
                    return None;
                }
                (item.get("id")?, item.get("arguments"))
            }
            _ => return None,
        };
        let empty = arguments
            .and_then(Value::as_str)
            .is_none_or(|arguments| arguments.is_empty());
        empty
            .then(|| item_id.as_str().map(str::to_string))
            .flatten()
    }

    fn arguments_delta(&self) -> Option<(String, &str)> {
        if self.event_type()? != "response.function_call_arguments.delta" {
            return None;
        }
        let event = self.event.as_ref()?;
        Some((
            event.get("item_id")?.as_str()?.to_string(),
            event.get("delta")?.as_str()?,
        ))
    }

    /// Write the arguments into the end event and reserialize it.
    fn with_arguments(mut self, arguments: &str) -> Bytes {
        let Some(event) = self.event.as_mut() else {
            return self.into_bytes();
        };
        let target =
            if event.get("type").and_then(Value::as_str) == Some("response.output_item.done") {
                event.get_mut("item")
            } else {
                Some(&mut *event)
            };
        let Some(target) = target.and_then(Value::as_object_mut) else {
            return self.into_bytes();
        };
        target.insert(
            "arguments".to_string(),
            Value::String(arguments.to_string()),
        );
        let mut out = String::new();
        if let Some(name) = &self.event_name {
            out.push_str("event: ");
            out.push_str(name);
            out.push('\n');
        }
        out.push_str("data: ");
        out.push_str(&serde_json::to_string(event).unwrap_or_default());
        out.push_str("\n\n");
        Bytes::from(out)
    }

    fn into_bytes(self) -> Bytes {
        Bytes::from(format!("{}\n\n", self.raw))
    }
}

#[derive(Default)]
struct Repair {
    /// Argument deltas accumulated per item.
    arguments: HashMap<String, String>,
    /// Held end events, keeping their original order.
    held: Vec<(String, Block)>,
}

impl Repair {
    fn push(&mut self, raw: &str) -> Vec<Bytes> {
        let block = Block::parse(raw);
        let mut out = Vec::new();

        if let Some((item_id, delta)) = block.arguments_delta() {
            self.arguments
                .entry(item_id.clone())
                .or_default()
                .push_str(delta);
            // Deltas are always forwarded immediately and do not trigger a release: with parallel
            // calls, the end events of several items may all arrive first, with their respective
            // deltas (and even deltas of other calls) interleaved afterwards, and releasing on
            // seeing any delta would send out items that have not received their arguments yet as
            // empty.
            out.push(block.into_bytes());
            return out;
        }

        if let Some(item_id) = block.empty_function_call_end() {
            self.held.push((item_id, block));
            return out;
        }

        let completed = block
            .event
            .as_ref()
            .filter(|_| block.event_type() == Some("response.completed"));
        out.extend(self.flush(completed));
        out.push(block.into_bytes());
        out
    }

    fn flush(&mut self, completed: Option<&Value>) -> Vec<Bytes> {
        std::mem::take(&mut self.held)
            .into_iter()
            .map(|(item_id, block)| {
                let arguments = self
                    .arguments
                    .get(&item_id)
                    .filter(|arguments| !arguments.is_empty())
                    .cloned()
                    .or_else(|| completed_arguments(completed?, &item_id));
                match arguments {
                    Some(arguments) => block.with_arguments(&arguments),
                    None => block.into_bytes(),
                }
            })
            .collect()
    }
}

/// The arguments of the function call with the same id in `response.completed`.
fn completed_arguments(completed: &Value, item_id: &str) -> Option<String> {
    completed
        .pointer("/response/output")?
        .as_array()?
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(item_id))?
        .get("arguments")?
        .as_str()
        .filter(|arguments| !arguments.is_empty())
        .map(str::to_string)
}

/// Wrap a native Responses SSE stream and fill in late-arriving function call arguments.
pub(crate) fn create_late_arguments_repair_stream<E>(
    stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    E: std::error::Error + Send + 'static,
{
    async_stream::stream! {
        let mut buffer = String::new();
        let mut utf8_remainder: Vec<u8> = Vec::new();
        let mut repair = Repair::default();

        tokio::pin!(stream);

        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(bytes) => {
                    append_utf8_safe(&mut buffer, &mut utf8_remainder, &bytes);
                    while let Some(block) = take_sse_block(&mut buffer) {
                        if block.trim().is_empty() {
                            continue;
                        }
                        for out in repair.push(&block) {
                            yield Ok(out);
                        }
                    }
                }
                Err(e) => {
                    for out in repair.flush(None) {
                        yield Ok(out);
                    }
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
            for out in repair.push(&tail) {
                yield Ok(out);
            }
        }
        for out in repair.flush(None) {
            yield Ok(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sse(event: Value) -> String {
        format!(
            "event: {}\ndata: {}",
            event["type"].as_str().unwrap(),
            event
        )
    }

    fn run(blocks: Vec<Value>) -> Vec<Value> {
        let mut repair = Repair::default();
        let mut out: Vec<Bytes> = blocks
            .into_iter()
            .flat_map(|event| repair.push(&sse(event)))
            .collect();
        out.extend(repair.flush(None));
        out.iter()
            .map(|bytes| {
                let text = std::str::from_utf8(bytes).unwrap();
                let data = text
                    .lines()
                    .find_map(|line| line.strip_prefix("data: "))
                    .unwrap();
                serde_json::from_str(data).unwrap()
            })
            .collect()
    }

    fn types(events: &[Value]) -> Vec<&str> {
        events.iter().map(|e| e["type"].as_str().unwrap()).collect()
    }

    fn call_item(arguments: &str) -> Value {
        json!({ "type": "function_call", "id": "x_fc_0", "call_id": "call_1",
                "name": "exec_command", "arguments": arguments })
    }

    /// The measured MiniMax misordering: the end events arrive first with empty arguments, and the
    /// only delta comes after them.
    #[test]
    fn fills_arguments_that_arrive_after_the_end_events() {
        let events = run(vec![
            json!({ "type": "response.output_item.added", "output_index": 3, "item": call_item("") }),
            json!({ "type": "response.function_call_arguments.done", "output_index": 3,
                    "item_id": "x_fc_0", "name": "exec_command", "arguments": "" }),
            json!({ "type": "response.output_item.done", "output_index": 3, "item": call_item("") }),
            json!({ "type": "response.function_call_arguments.delta", "output_index": 3,
                    "item_id": "x_fc_0", "delta": "{\"cmd\":\"ls\"}" }),
            json!({ "type": "response.completed", "response": { "output": [call_item("{\"cmd\":\"ls\"}")] } }),
        ]);
        assert_eq!(
            types(&events),
            vec![
                "response.output_item.added",
                "response.function_call_arguments.delta",
                "response.function_call_arguments.done",
                "response.output_item.done",
                "response.completed",
            ]
        );
        assert_eq!(events[2]["arguments"], "{\"cmd\":\"ls\"}");
        assert_eq!(events[3]["item"]["arguments"], "{\"cmd\":\"ls\"}");
    }

    /// Parallel calls: the end events of both items arrive first and their deltas come later; both
    /// have to be filled in.
    #[test]
    fn fills_parallel_calls_whose_arguments_arrive_after_all_end_events() {
        let item = |id: &str, arguments: &str| {
            json!({ "type": "function_call", "id": id, "call_id": format!("call_{id}"),
                    "name": "exec_command", "arguments": arguments })
        };
        let events = run(vec![
            json!({ "type": "response.output_item.done", "output_index": 0, "item": item("a", "") }),
            json!({ "type": "response.output_item.done", "output_index": 1, "item": item("b", "") }),
            json!({ "type": "response.function_call_arguments.delta", "output_index": 0,
                    "item_id": "a", "delta": "{\"cmd\":\"ls\"}" }),
            json!({ "type": "response.function_call_arguments.delta", "output_index": 1,
                    "item_id": "b", "delta": "{\"cmd\":\"pwd\"}" }),
            json!({ "type": "response.completed", "response": { "output": [] } }),
        ]);
        assert_eq!(
            types(&events),
            vec![
                "response.function_call_arguments.delta",
                "response.function_call_arguments.delta",
                "response.output_item.done",
                "response.output_item.done",
                "response.completed",
            ]
        );
        assert_eq!(events[2]["item"]["arguments"], "{\"cmd\":\"ls\"}");
        assert_eq!(events[3]["item"]["arguments"], "{\"cmd\":\"pwd\"}");
    }

    /// Deltas of another call are inserted in between (A → C → B): the held A and B must not be
    /// released early by C's delta.
    #[test]
    fn unrelated_deltas_do_not_release_held_calls() {
        let item = |id: &str| {
            json!({ "type": "function_call", "id": id, "call_id": format!("call_{id}"),
                    "name": "exec_command", "arguments": "" })
        };
        let delta = |id: &str, delta: &str| json!({ "type": "response.function_call_arguments.delta", "item_id": id, "delta": delta });
        let events = run(vec![
            json!({ "type": "response.output_item.done", "output_index": 0, "item": item("a") }),
            json!({ "type": "response.output_item.done", "output_index": 1, "item": item("b") }),
            delta("a", "{\"cmd\":\"ls\"}"),
            delta("c", "{\"cmd\":"),
            delta("b", "{\"cmd\":\"pwd\"}"),
            json!({ "type": "response.completed", "response": { "output": [] } }),
        ]);
        let done: Vec<(&str, &str)> = events
            .iter()
            .filter(|e| e["type"] == "response.output_item.done")
            .map(|e| {
                (
                    e["item"]["id"].as_str().unwrap(),
                    e["item"]["arguments"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            done,
            vec![("a", "{\"cmd\":\"ls\"}"), ("b", "{\"cmd\":\"pwd\"}")]
        );
    }

    /// When there are no deltas, take the arguments from the item with the same id in
    /// `response.completed`.
    #[test]
    fn falls_back_to_the_completed_output() {
        let events = run(vec![
            json!({ "type": "response.output_item.done", "output_index": 0, "item": call_item("") }),
            json!({ "type": "response.completed", "response": { "output": [call_item("{\"a\":1}")] } }),
        ]);
        assert_eq!(events[0]["item"]["arguments"], "{\"a\":1}");
        assert_eq!(events[1]["type"], "response.completed");
    }

    /// Streams with the normal order are passed through unchanged, byte for byte.
    #[test]
    fn leaves_well_ordered_streams_untouched() {
        let blocks = vec![
            json!({ "type": "response.function_call_arguments.delta", "item_id": "x_fc_0", "delta": "{\"cmd\":" }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "x_fc_0", "delta": "\"ls\"}" }),
            json!({ "type": "response.function_call_arguments.done", "item_id": "x_fc_0", "arguments": "{\"cmd\":\"ls\"}" }),
            json!({ "type": "response.output_item.done", "item": call_item("{\"cmd\":\"ls\"}") }),
            json!({ "type": "response.completed", "response": { "output": [] } }),
        ];
        let mut repair = Repair::default();
        for event in blocks {
            let raw = sse(event);
            let out = repair.push(&raw);
            assert_eq!(out.len(), 1);
            assert_eq!(out[0], Bytes::from(format!("{raw}\n\n")));
        }
    }

    /// Calls that really have no arguments: the held events are re-sent as is before the next
    /// event and are not lost.
    #[test]
    fn releases_held_events_without_arguments_unchanged() {
        let events = run(vec![
            json!({ "type": "response.output_item.done", "output_index": 0, "item": call_item("") }),
            json!({ "type": "response.output_item.added", "output_index": 1,
                    "item": { "type": "message", "id": "m1" } }),
        ]);
        assert_eq!(
            types(&events),
            vec!["response.output_item.done", "response.output_item.added"]
        );
        assert_eq!(events[0]["item"]["arguments"], "");

        // If the stream ends while events are held, they are re-sent as well.
        let events = run(vec![
            json!({ "type": "response.output_item.done", "item": call_item("") }),
        ]);
        assert_eq!(events.len(), 1);
    }
}

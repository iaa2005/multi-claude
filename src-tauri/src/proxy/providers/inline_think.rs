//! Stripping logic for when a Chat-compatible upstream inlines thinking content into content.
//!
//! Shared by the Claude path (Chat → Anthropic) and the Codex path (Chat → Responses): streaming
//! goes through [`InlineThinkSplitter`], non-streaming through [`split_leading_think_block`].
//! Only a block at the start of the body text is recognized.

/// Inline thinking tags: `<think>` (MiniMax M3 and others) and `<thinking>` (DeepSeek family and
/// others).
const INLINE_THINK_TAG_PAIRS: [(&str, &str); 2] =
    [("<think>", "</think>"), ("<thinking>", "</thinking>")];

/// Separators between a tag and its content (after the opening tag, before and after the closing
/// tag).
/// Only newlines count: spaces and tabs may be indentation of the body text.
const THINK_SEPARATORS: [char; 2] = ['\r', '\n'];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum InlineThinkMode {
    #[default]
    Detecting,
    Reasoning,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThinkPrefixDecision {
    NeedMore,
    Reasoning,
    Text,
}

/// Decide whether the start of the buffer will eventually form one of the think opening tags.
fn leading_think_prefix_decision(buffer: &str) -> ThinkPrefixDecision {
    let trimmed = buffer.trim_start();
    if trimmed.is_empty() {
        return ThinkPrefixDecision::NeedMore;
    }

    if INLINE_THINK_TAG_PAIRS
        .iter()
        .any(|(open_tag, _)| trimmed.starts_with(open_tag))
    {
        return ThinkPrefixDecision::Reasoning;
    }

    if INLINE_THINK_TAG_PAIRS
        .iter()
        .any(|(open_tag, _)| open_tag.starts_with(trimmed))
    {
        return ThinkPrefixDecision::NeedMore;
    }

    ThinkPrefixDecision::Text
}

/// Strip the leading whitespace and the opening tag and return the content after the tag; return
/// None when the start is not an opening tag.
fn strip_leading_think_open_tag(text: &str) -> Option<&str> {
    let after_ws = text.trim_start();
    INLINE_THINK_TAG_PAIRS
        .iter()
        .find_map(|(open_tag, _)| after_ws.strip_prefix(open_tag))
}

/// Find the earliest closing tag in the text. Unpaired open and close tags are tolerated (such as
/// opened with `<think>`, closed with `</thinking>`): accepting only the matching closer would
/// swallow the whole thing, body text included, as reasoning.
fn find_think_close_tag(text: &str) -> Option<(usize, &'static str)> {
    INLINE_THINK_TAG_PAIRS
        .iter()
        .filter_map(|(_, close_tag)| text.find(close_tag).map(|index| (index, *close_tag)))
        .min_by_key(|(index, _)| *index)
}

/// Length of the tail that must be held back and not emitted in the Reasoning state: the longest
/// suffix of the end that could be a proper prefix of some closing tag, together with the newlines
/// before it (they are separators if the closing tag arrives, and are emitted later if it does
/// not).
fn reasoning_holdback_len(buffer: &str) -> usize {
    let partial_close_tag = INLINE_THINK_TAG_PAIRS
        .iter()
        .filter_map(|(_, close_tag)| {
            (1..close_tag.len())
                .rev()
                .find(|len| buffer.ends_with(&close_tag[..*len]))
        })
        .max()
        .unwrap_or(0);
    let body = &buffer[..buffer.len() - partial_close_tag];
    buffer.len() - body.trim_end_matches(THINK_SEPARATORS).len()
}

fn non_empty(text: &str) -> Option<String> {
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// Non-streaming: split a leading think block into (thinking, body). Returns None when the start
/// is not a think block or the block is not closed.
pub(crate) fn split_leading_think_block(text: &str) -> Option<(String, String)> {
    let body = strip_leading_think_open_tag(text)?;
    let (close_start, close_tag) = find_think_close_tag(body)?;
    let answer = body[close_start + close_tag.len()..].trim_start_matches(THINK_SEPARATORS);

    let thinking = body[..close_start].trim_matches(THINK_SEPARATORS);

    Some((thinking.to_string(), answer.to_string()))
}

/// Streaming: strip the think block at the start of the body across chunks.
///
/// Detecting holds back a prefix that could form an opening tag; Reasoning emits the thinking
/// content immediately and holds back only a short tail that could be a closing tag prefix; Text
/// passes the body through. Newlines right next to a tag are separators and are not emitted.
/// Thinking content must not be buffered in full until the closing tag before being emitted: the
/// outer silence timeout measures the converted stream, and no output during a long thinking phase
/// would be judged as a stalled upstream.
#[derive(Debug, Default)]
pub(crate) struct InlineThinkSplitter {
    mode: InlineThinkMode,
    /// Detecting: prefix buffer at the start of the stream; Reasoning: the held-back short tail.
    buffer: String,
    /// A tag has just ended, so newlines at the start of later deltas are still separators.
    /// Kept across deltas, so that the same response does not produce different output depending
    /// on how SSE chunks it.
    strip_separator: bool,
}

impl InlineThinkSplitter {
    /// Feed in one content delta and return (thinking delta, body delta).
    pub(crate) fn push(&mut self, delta: &str) -> (Option<String>, Option<String>) {
        match self.mode {
            InlineThinkMode::Text => (None, self.push_text(delta)),
            InlineThinkMode::Detecting => {
                self.buffer.push_str(delta);
                match leading_think_prefix_decision(&self.buffer) {
                    ThinkPrefixDecision::NeedMore => (None, None),
                    ThinkPrefixDecision::Reasoning => {
                        self.mode = InlineThinkMode::Reasoning;
                        self.strip_separator = true;
                        let rest = strip_leading_think_open_tag(&self.buffer)
                            .unwrap_or_default()
                            .to_string();
                        self.buffer = rest;
                        self.drain_reasoning()
                    }
                    ThinkPrefixDecision::Text => {
                        self.mode = InlineThinkMode::Text;
                        let text = std::mem::take(&mut self.buffer);
                        (None, non_empty(&text))
                    }
                }
            }
            InlineThinkMode::Reasoning => {
                self.buffer.push_str(delta);
                self.drain_reasoning()
            }
        }
    }

    fn push_text(&mut self, delta: &str) -> Option<String> {
        if !self.strip_separator {
            return non_empty(delta);
        }
        let rest = delta.trim_start_matches(THINK_SEPARATORS);
        if rest.is_empty() {
            // The whole delta is separators and the body has not started yet
            return None;
        }
        self.strip_separator = false;
        Some(rest.to_string())
    }

    /// Advance the Reasoning state: the closing tag appears in full → split the block immediately
    /// and switch to Text; otherwise emit all thinking content right away except the held-back
    /// short tail.
    fn drain_reasoning(&mut self) -> (Option<String>, Option<String>) {
        if self.strip_separator {
            let separators =
                self.buffer.len() - self.buffer.trim_start_matches(THINK_SEPARATORS).len();
            self.buffer.drain(..separators);
            if self.buffer.is_empty() {
                return (None, None);
            }
            self.strip_separator = false;
        }

        if let Some((close_start, close_tag)) = find_think_close_tag(&self.buffer) {
            let buffered = std::mem::take(&mut self.buffer);
            self.mode = InlineThinkMode::Text;
            self.strip_separator = true;
            let thinking = non_empty(buffered[..close_start].trim_end_matches(THINK_SEPARATORS));
            let text = self.push_text(&buffered[close_start + close_tag.len()..]);
            (thinking, text)
        } else {
            let holdback = reasoning_holdback_len(&self.buffer);
            let split_at = self.buffer.len() - holdback;
            let thinking: String = self.buffer.drain(..split_at).collect();
            (non_empty(&thinking), None)
        }
    }

    /// Flush the leftovers at a boundary (tool call / finish_reason / [DONE] / truncated EOF /
    /// error), idempotently: an unclosed think block is emitted as is as thinking content (keeping
    /// the payload already received), and the Detecting buffer is emitted as body text.
    pub(crate) fn flush(&mut self) -> (Option<String>, Option<String>) {
        let buffered = std::mem::take(&mut self.buffer);
        let was_reasoning = self.mode == InlineThinkMode::Reasoning;
        self.mode = InlineThinkMode::Text;
        self.strip_separator = false;
        if was_reasoning {
            // push has already split the block immediately, so the leftover here contains no
            // complete closing tag
            (non_empty(&buffered), None)
        } else {
            (None, non_empty(&buffered))
        }
    }

    /// Whether non-whitespace content that has not been emitted is still being held.
    pub(crate) fn has_pending_content(&self) -> bool {
        !self.buffer.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed in a group of deltas and flush, returning the concatenated (thinking, body).
    fn run(deltas: &[&str]) -> (String, String) {
        let mut splitter = InlineThinkSplitter::default();
        let mut thinking = String::new();
        let mut text = String::new();
        let mut collect = |(t, x): (Option<String>, Option<String>)| {
            thinking.push_str(&t.unwrap_or_default());
            text.push_str(&x.unwrap_or_default());
        };
        for delta in deltas {
            collect(splitter.push(delta));
        }
        collect(splitter.flush());
        (thinking, text)
    }

    #[test]
    fn splits_both_tag_variants() {
        assert_eq!(
            run(&["<think>a</think>b"]),
            ("a".to_string(), "b".to_string())
        );
        assert_eq!(
            run(&["<thinking>a</thinking>b"]),
            ("a".to_string(), "b".to_string())
        );
    }

    #[test]
    fn tolerates_mismatched_tag_pairs() {
        assert_eq!(
            run(&["<think>a</thinking>b"]),
            ("a".to_string(), "b".to_string())
        );
    }

    #[test]
    fn reasoning_is_emitted_before_the_close_tag_arrives() {
        let mut splitter = InlineThinkSplitter::default();
        assert_eq!(splitter.push("<think>"), (None, None));
        assert_eq!(splitter.push("step one"), (Some("step one".into()), None));
        // The end may be the start of a closing tag, so hold it back first
        assert_eq!(splitter.push(" two</th"), (Some(" two".into()), None));
        assert_eq!(splitter.push("ink>done"), (None, Some("done".into())));
    }

    #[test]
    fn a_held_back_tail_that_is_not_a_close_tag_is_released() {
        assert_eq!(
            run(&["<think>a </th", "ree> b</think>c"]),
            ("a </three> b".to_string(), "c".to_string())
        );
    }

    #[test]
    fn output_does_not_depend_on_how_the_stream_is_chunked() {
        // Newlines right next to a tag are not emitted; newlines inside the thinking and
        // indentation of the body are kept as is
        let response = "  \n<think>\r\nrea\nson\n</think>\r\n\n    return 42\n";
        let expected = ("rea\nson".to_string(), "    return 42\n".to_string());

        assert_eq!(run(&[response]), expected);
        for chunk_len in 1..response.len() {
            let chars: Vec<char> = response.chars().collect();
            let parts: Vec<String> = chars
                .chunks(chunk_len)
                .map(|chunk| chunk.iter().collect())
                .collect();
            let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
            assert_eq!(run(&parts), expected, "chunk_len {chunk_len}");
        }
    }

    #[test]
    fn newlines_held_back_before_a_possible_close_tag_are_released() {
        assert_eq!(
            run(&["<think>a\n", "\n</th", "ree>b\n", "</think>c"]),
            ("a\n\n</three>b".to_string(), "c".to_string())
        );
    }

    #[test]
    fn text_that_does_not_start_with_a_think_tag_is_untouched() {
        assert_eq!(
            run(&["<", "div>hi <think>x</think>"]),
            (String::new(), "<div>hi <think>x</think>".to_string())
        );
        assert_eq!(run(&["\n\n", "hi"]), (String::new(), "\n\nhi".to_string()));
    }

    #[test]
    fn flush_releases_whatever_is_held_back() {
        // A half opening tag is treated as body text
        assert_eq!(run(&["<thi"]), (String::new(), "<thi".to_string()));
        // An unclosed block is treated as thinking, including the held-back short tail
        assert_eq!(
            run(&["<think>partial</th"]),
            ("partial</th".to_string(), String::new())
        );
    }

    #[test]
    fn flush_is_idempotent() {
        let mut splitter = InlineThinkSplitter::default();
        splitter.push("<think>partial");
        splitter.push("</th");
        assert_eq!(splitter.flush(), (Some("</th".into()), None));
        assert_eq!(splitter.flush(), (None, None));
        assert!(!splitter.has_pending_content());
    }

    #[test]
    fn non_streaming_split_matches_the_streaming_result() {
        assert_eq!(
            split_leading_think_block(" <thinking>\nrea\nson\n</thinking>\n\n    answer"),
            Some(("rea\nson".to_string(), "    answer".to_string()))
        );
        assert_eq!(
            split_leading_think_block("<think>a</thinking>b"),
            Some(("a".to_string(), "b".to_string()))
        );
        assert_eq!(split_leading_think_block("<think>unclosed"), None);
        assert_eq!(split_leading_think_block("hi <think>a</think>"), None);
    }
}

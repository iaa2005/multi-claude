//! Claude Code session log usage tracking
//!
//! Extracts token usage data from the JSONL session files under ~/.claude/projects/, providing
//! usage statistics in non-proxy mode.
//!
//! ## Data flow
//! ```text
//! ~/.claude/projects/*/*.jsonl → incremental parsing → dedup → cost calculation →
//! proxy_request_logs table
//! ```

use crate::config::get_claude_config_dir;
use crate::database::{lock_conn, Database};
use crate::error::AppError;
use crate::proxy::usage::calculator::{CostCalculator, ModelPricing};
use crate::proxy::usage::parser::{claude_cache_creation_1h_tokens, TokenUsage};
use crate::services::usage_stats::{
    effective_usage_log_filter, find_model_pricing, has_matching_proxy_usage_log, DedupKey,
};
use rusqlite::OptionalExtension;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;
use std::time::SystemTime;

/// Sync result
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSyncResult {
    pub imported: u32,
    pub skipped: u32,
    pub files_scanned: u32,
    pub suspected_duplicates: u32,
    pub deferred_files: u32,
    pub errors: Vec<String>,
}

impl SessionSyncResult {
    pub fn merge(&mut self, other: SessionSyncResult) {
        self.imported = self.imported.saturating_add(other.imported);
        self.skipped = self.skipped.saturating_add(other.skipped);
        self.files_scanned = self.files_scanned.saturating_add(other.files_scanned);
        self.suspected_duplicates = self
            .suspected_duplicates
            .saturating_add(other.suspected_duplicates);
        self.deferred_files = self.deferred_files.saturating_add(other.deferred_files);
        self.errors.extend(other.errors);
    }
}

pub fn session_sync_mutex() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Time of the last completed full scan ([`sync_all_unlocked`], used by both periodic background
/// and manual sync), as a millisecond timestamp; 0 means no scan has happened since this launch.
/// In memory only: a round is scanned immediately at startup.
static LAST_SYNC_COMPLETED_AT_MS: AtomicI64 = AtomicI64::new(0);

/// Record the time of a completed scan; it only moves forward (concurrent calls don't let an
/// earlier time overwrite it).
pub(crate) fn record_sync_completed(at_ms: i64) {
    LAST_SYNC_COMPLETED_AT_MS.fetch_max(at_ms, Ordering::Relaxed);
}

/// Time of the last completed full scan (millisecond timestamp); `None` if no scan has happened
/// since this launch.
pub fn last_sync_completed_at() -> Option<i64> {
    let value = LAST_SYNC_COMPLETED_AT_MS.load(Ordering::Relaxed);
    (value > 0).then_some(value)
}

/// In-memory snapshot of one row of the session_log_sync table.
///
/// Each parser prefetches the whole table once with [`load_sync_cursors`] at the start of a scan
/// round, replacing per-file single-row queries (the file count only grows with history, and
/// per-file queries mean thousands of lock acquisitions per round). `last_synced_at` is an encoded
/// revision for the Pi path, and a real sync timestamp for the other paths.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SyncCursor {
    pub last_modified: i64,
    pub last_line_offset: i64,
    pub last_byte_offset: Option<i64>,
    /// Fingerprint of the tail bytes before the cursor boundary (written only by the Claude path),
    /// used to detect the file being rewritten externally; NULL means there is no fingerprint to
    /// check.
    pub last_tail_fingerprint: Option<i64>,
    pub last_synced_at: i64,
}

/// Prefetch all session_log_sync cursors at once.
///
/// A failure must abort this sync round and must not fall back to an empty table treated as a new
/// database: `rollup_and_prune` summarizes details older than 30 days and then deletes them, and
/// request_id dedup only checks the detail table, so it is blind to pruned entries. An empty-table
/// fallback would mean a full reimport, and pruned old entries would be added to the summary again
/// at the next rollup, permanently inflating the statistics.
pub(crate) fn load_sync_cursors(db: &Database) -> Result<HashMap<String, SyncCursor>, AppError> {
    let conn = lock_conn!(db.conn);
    let mut stmt = conn
        .prepare(
            "SELECT file_path, last_modified, last_line_offset, last_synced_at, last_byte_offset,
                    last_tail_fingerprint
             FROM session_log_sync",
        )
        .map_err(|e| AppError::Database(format!("预取同步游标失败: {e}")))?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            SyncCursor {
                last_modified: row.get(1)?,
                last_line_offset: row.get(2)?,
                last_synced_at: row.get(3)?,
                last_byte_offset: row.get(4)?,
                last_tail_fingerprint: row.get(5)?,
            },
        ))
    });
    rows.and_then(|rows| rows.collect::<Result<HashMap<_, _>, _>>())
        .map_err(|e| AppError::Database(format!("预取同步游标失败: {e}")))
}

fn merge_sync_step(
    aggregate: &mut SessionSyncResult,
    name: &str,
    step: Result<SessionSyncResult, AppError>,
) {
    match step {
        Ok(result) => aggregate.merge(result),
        Err(error) => aggregate.errors.push(format!("{name} 同步失败: {error}")),
    }
}

/// The caller must hold [`session_sync_mutex`]. This function is the synchronous core, shared by
/// the background task, manual sync and Codex rebuild, to avoid reentering the tokio Mutex.
pub fn sync_all_unlocked(db: &Database) -> SessionSyncResult {
    let mut result = SessionSyncResult::default();
    merge_sync_step(&mut result, "Claude", sync_claude_session_logs(db));
    merge_sync_step(
        &mut result,
        "Codex",
        crate::services::session_usage_codex::sync_codex_usage(db),
    );
    merge_sync_step(
        &mut result,
        "Gemini",
        crate::services::session_usage_gemini::sync_gemini_usage(db),
    );
    merge_sync_step(
        &mut result,
        "OpenCode",
        crate::services::session_usage_opencode::sync_opencode_usage(db),
    );
    merge_sync_step(
        &mut result,
        "Grok Build",
        crate::services::session_usage_grokbuild::sync_grokbuild_usage(db),
    );
    merge_sync_step(
        &mut result,
        "Pi",
        crate::services::session_usage_pi::sync_pi_usage(db),
    );
    merge_sync_step(
        &mut result,
        "MCode",
        crate::services::session_usage_mcode::sync_mcode_usage(db),
    );
    notify_sync_result(&result);
    record_sync_completed(chrono::Utc::now().timestamp_millis());
    result
}

pub(crate) fn notify_sync_result(result: &SessionSyncResult) {
    if result.imported > 0 {
        crate::usage_events::notify_log_recorded();
    }
}

/// Data source distribution
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSourceSummary {
    pub data_source: String,
    pub request_count: u32,
    pub total_cost_usd: String,
}

/// Usage data of assistant messages parsed from JSONL
#[derive(Debug)]
struct ParsedAssistantUsage {
    message_id: String,
    model: String,
    input_tokens: u32,
    output_tokens: u32,
    cache_read_tokens: u32,
    cache_creation_tokens: u32,
    cache_creation_1h_tokens: u32,
    stop_reason: Option<String>,
    timestamp: Option<String>,
    session_id: Option<String>,
}

/// An estimated request duration shorter than this many milliseconds is discarded: a real request
/// can't be that fast, so the start point was most likely picked wrong.
const MIN_PLAUSIBLE_LATENCY_MS: i64 = 100;

/// An estimated request duration longer than this many milliseconds is discarded too: most likely
/// a sleep or a long retry wait is in between.
const MAX_PLAUSIBLE_LATENCY_MS: i64 = 60 * 60 * 1000;

/// Session logs have no request timing, so the duration can only be estimated by subtracting two
/// timestamps (including time to first token). Values outside the reasonable range return None,
/// and 0 is written on import, meaning no timing.
///
/// Shared by the Claude and Codex session parsers.
pub(crate) fn estimated_latency_ms(start_ms: i64, end_ms: i64) -> Option<i64> {
    let latency = end_ms.checked_sub(start_ms)?;
    (MIN_PLAUSIBLE_LATENCY_MS..=MAX_PLAUSIBLE_LATENCY_MS)
        .contains(&latency)
        .then_some(latency)
}

pub(crate) fn parse_timestamp_millis(timestamp: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

/// A log line's position on the conversation chain, keeping only the three things needed to
/// estimate request duration.
struct ChainNode {
    parent: Option<uuid::Uuid>,
    timestamp_ms: Option<i64>,
    /// The timestamp of `attachment` lines is unreliable (some are recorded after the reply has
    /// already started), so they are skipped when looking for the request start.
    is_attachment: bool,
}

type ChainNodes = HashMap<uuid::Uuid, ChainNode>;

fn parse_line_uuid(value: &serde_json::Value, key: &str) -> Option<uuid::Uuid> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
}

fn record_chain_node(chain: &mut ChainNodes, value: &serde_json::Value) {
    let Some(uuid) = parse_line_uuid(value, "uuid") else {
        return;
    };
    chain.insert(
        uuid,
        ChainNode {
            parent: parse_line_uuid(value, "parentUuid"),
            timestamp_ms: value
                .get("timestamp")
                .and_then(|v| v.as_str())
                .and_then(parse_timestamp_millis),
            is_attachment: value.get("type").and_then(|t| t.as_str()) == Some("attachment"),
        },
    );
}

/// Number of bytes to look back before the cursor on incremental reads. The first block of a reply
/// often follows right after the cursor while its start line (user message, tool result) is before
/// the cursor: tool results are written to disk first, and the reply is written all at once only
/// when it fully ends. When the start line is larger than this window (such as a tool result with
/// an image), that request gets no duration estimate.
const CHAIN_SEED_BYTES: i64 = 256 * 1024;

/// Record the lines in a short stretch before the cursor into the conversation chain and reply
/// timing (take only these two, no import). The first few blocks of a reply may already have been
/// read by the previous round, and this round needs them to know from which block the reply
/// starts. On return the file position stops at `offset`. Failing to read the look-back isn't an
/// error, just a few fewer duration estimates.
fn read_chain_seed(
    file: &mut fs::File,
    offset: i64,
    chain: &mut ChainNodes,
    timings: &mut HashMap<String, MessageTiming>,
) -> Result<(), AppError> {
    let len = offset.clamp(0, CHAIN_SEED_BYTES);
    if len == 0 {
        return Ok(());
    }
    let mut window = vec![0u8; len as usize];
    let read_ok = file
        .seek(SeekFrom::Start((offset - len) as u64))
        .and_then(|_| file.read_exact(&mut window))
        .is_ok();
    file.seek(SeekFrom::Start(offset as u64))
        .map_err(|e| AppError::Config(format!("无法定位文件偏移: {e}")))?;
    if !read_ok {
        return Ok(());
    }

    let mut lines = window.split(|b| *b == b'\n');
    if offset > len {
        // The window doesn't start at the beginning of the file, so the first segment is most
        // likely half a line
        lines.next();
    }
    for line in lines {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) {
            record_chain_node(chain, &value);
            if let Some(msg_id) = assistant_message_id(&value) {
                record_block_timing(timings, &value, msg_id);
            }
        }
    }
    Ok(())
}

/// The `message.id` of an assistant line; returns None for other lines.
fn assistant_message_id(value: &serde_json::Value) -> Option<&str> {
    if value.get("type").and_then(|t| t.as_str()) != Some("assistant") {
        return None;
    }
    value.get("message")?.get("id")?.as_str()
}

/// Timing clues of one reply (all content blocks with the same message.id).
struct MessageTiming {
    /// The parent line of the block that appears first in the file; the request start is searched
    /// upwards from it.
    first_parent: Option<uuid::Uuid>,
    /// Whether the block that appears first is the first block of this reply. If not (the earlier
    /// blocks are outside the look-back window), the start would be taken too late and the speed
    /// would be too high, so better not to estimate. Old logs have no `apiBlockIndex`; treat them
    /// as yes.
    starts_at_first_block: bool,
    /// The moment the reply starts outputting, i.e. the first token: when the first block is a
    /// thinking block, it is the time it finished writing minus the `thinkingDurationMs` recorded
    /// by Claude Code (counted from this block's content_block_start to content_block_stop). When
    /// the first block is text or a tool call, the block's timestamp is only the time it finished
    /// writing, the first token can't be derived, and it is None.
    first_output_ms: Option<i64>,
    /// The latest of the block timestamps (the time the block finished writing), i.e. the end of
    /// the reply.
    end_ms: Option<i64>,
}

/// Record a content block into the timing of its reply: the block that appears first sets the
/// start, and the latest of the blocks sets the end.
fn record_block_timing(
    timings: &mut HashMap<String, MessageTiming>,
    value: &serde_json::Value,
    msg_id: &str,
) {
    let block_end_ms = value
        .get("timestamp")
        .and_then(|v| v.as_str())
        .and_then(parse_timestamp_millis);
    let timing = timings.entry(msg_id.to_string()).or_insert_with(|| {
        let starts_at_first_block = value
            .get("apiBlockIndex")
            .is_none_or(|index| index.as_u64() == Some(0));
        MessageTiming {
            first_parent: parse_line_uuid(value, "parentUuid"),
            starts_at_first_block,
            first_output_ms: starts_at_first_block
                .then(|| thinking_block_start_ms(value, block_end_ms?))
                .flatten(),
            end_ms: None,
        }
    });
    timing.end_ms = timing.end_ms.max(block_end_ms);
}

/// The moment a thinking block started: the time the block finished writing minus
/// `thinkingDurationMs`. Returns None when it isn't a thinking block or has no such field (old
/// Claude Code).
fn thinking_block_start_ms(value: &serde_json::Value, block_end_ms: i64) -> Option<i64> {
    let duration_ms = value.get("thinkingDurationMs")?.as_i64()?;
    let first_block_type = value
        .get("message")?
        .get("content")?
        .get(0)?
        .get("type")?
        .as_str()?;
    (first_block_type == "thinking" && duration_ms > 0).then(|| block_end_ms - duration_ms)
}

/// Time to first token: from the start to when output begins. It must fall within (0, duration],
/// otherwise the start or first token was picked wrong.
pub(crate) fn estimated_first_token_ms(
    start_ms: i64,
    first_output_ms: i64,
    latency_ms: i64,
) -> Option<i64> {
    let first_token = first_output_ms.checked_sub(start_ms)?;
    (first_token > 0 && first_token <= latency_ms).then_some(first_token)
}

/// Walk at most this many lines up the parent chain.
const MAX_CHAIN_HOPS: usize = 32;

/// Request start: walk up from the parent line of the reply's first block, skipping `attachment`;
/// the timestamp of the first other line (user message, tool result, system line for an error
/// retry).
fn resolve_request_start_ms(chain: &ChainNodes, first_parent: Option<uuid::Uuid>) -> Option<i64> {
    let mut cursor = first_parent?;
    for _ in 0..MAX_CHAIN_HOPS {
        let node = chain.get(&cursor)?;
        if !node.is_attachment {
            return node.timestamp_ms;
        }
        cursor = node.parent?;
    }
    None
}

/// Sync Claude Code session logs into the usage statistics database
pub fn sync_claude_session_logs(db: &Database) -> Result<SessionSyncResult, AppError> {
    let projects_dir = get_claude_config_dir().join("projects");
    if !projects_dir.exists() {
        return Ok(SessionSyncResult {
            imported: 0,
            skipped: 0,
            files_scanned: 0,
            suspected_duplicates: 0,
            deferred_files: 0,
            errors: vec![],
        });
    }

    let mut result = SessionSyncResult {
        imported: 0,
        skipped: 0,
        files_scanned: 0,
        suspected_duplicates: 0,
        deferred_files: 0,
        errors: vec![],
    };

    // Collect all .jsonl files
    let jsonl_files = collect_jsonl_files(&projects_dir);
    let cursors = load_sync_cursors(db)?;

    for file_path in &jsonl_files {
        result.files_scanned += 1;

        let cursor = cursors.get(file_path.to_string_lossy().as_ref());
        match sync_single_file(db, file_path, cursor) {
            Ok(file_sync) => {
                result.imported += file_sync.imported;
                result.skipped += file_sync.skipped;
                if file_sync.incomplete_tail || file_sync.read_error.is_some() {
                    result.deferred_files += 1;
                }
                if let Some(err) = file_sync.read_error {
                    let msg = format!(
                        "{}: 读取中断，已入库部分保留、下轮从断点续读: {err}",
                        file_path.display()
                    );
                    log::warn!("[SESSION-SYNC] {msg}");
                    result.errors.push(msg);
                }
                if let Some(reason) = file_sync.pinned_rewrite {
                    // Permanently skipped (to prevent double counting pruned details), with no
                    // retry next round: the user running a manual sync must see it, and it must
                    // not be shown as a success where nothing happened
                    result.errors.push(format!(
                        "{}: 检测到文件被外部{reason}，改写区间已跳过以防重复计数（不会再导入）",
                        file_path.display()
                    ));
                }
            }
            Err(e) => {
                let msg = format!("{}: {e}", file_path.display());
                log::warn!("[SESSION-SYNC] 文件解析失败: {msg}");
                result.errors.push(msg);
            }
        }
    }

    if result.imported > 0 {
        log::info!(
            "[SESSION-SYNC] 同步完成: 导入 {} 条, 跳过 {} 条, 扫描 {} 个文件",
            result.imported,
            result.skipped,
            result.files_scanned
        );
    }

    Ok(result)
}

/// Collect all .jsonl files under a directory (including subagent files)
///
/// Scan a fixed depth without recursion, to avoid infinite loops:
///   projects_dir/PROJECT_DIR/*.jsonl                                      (main session)
///   projects_dir/PROJECT_DIR/SESSION_ID/subagents/*.jsonl                  (Task/Agent subagent)
///   projects_dir/PROJECT_DIR/SESSION_ID/subagents/workflows/wf_*/*.jsonl   (Workflow subagent)
///
/// The last level is the subagent transcript produced by the Claude Code Workflow feature, nested
/// one level `workflows/wf_<ID>/` deeper than ordinary subagents. Missing this level would leave
/// Workflow token usage entirely uncounted; `journal.jsonl` contains no `type=="assistant"` lines
/// and is naturally skipped by `sync_single_file` during parsing, so there is no need to filter by
/// file name here.
fn collect_jsonl_files(projects_dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();

    let entries = match fs::read_dir(projects_dir) {
        Ok(e) => e,
        Err(_) => return files,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        // The .jsonl files under each project directory
        if let Ok(sub_entries) = fs::read_dir(&path) {
            for sub_entry in sub_entries.flatten() {
                let sub_path = sub_entry.path();
                if sub_path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                    // Main session JSONL file
                    files.push(sub_path);
                } else if sub_path.is_dir() {
                    // Scan the subagent directory: project/SESSION_ID/subagents/*.jsonl
                    let subagents_dir = sub_path.join("subagents");
                    if subagents_dir.is_dir() {
                        push_jsonl_children(&subagents_dir, &mut files);

                        // Additionally descend into Workflow subagents:
                        // project/SESSION_ID/subagents/workflows/wf_<ID>/*.jsonl
                        let workflows_dir = subagents_dir.join("workflows");
                        if workflows_dir.is_dir() {
                            if let Ok(wf_entries) = fs::read_dir(&workflows_dir) {
                                for wf_entry in wf_entries.flatten() {
                                    let wf_path = wf_entry.path();
                                    if wf_path.is_dir() {
                                        push_jsonl_children(&wf_path, &mut files);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    files
}

/// Append all `.jsonl` files at the direct child level of `dir` to `files` (no recursion).
fn push_jsonl_children(dir: &Path, files: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                files.push(path);
            }
        }
    }
}

/// Single file sync result
#[derive(Debug, Default)]
struct ClaudeFileSync {
    imported: u32,
    skipped: u32,
    /// The file ends with a fragment not terminated by `\n` (the writer may be appending). If the
    /// fragment parses successfully it is still imported (request_id dedup prevents duplicates),
    /// but the cursor doesn't pass it, and it is rechecked once completed next round.
    incomplete_tail: bool,
    /// IO read error partway through parsing. The committed part is saved as usual and the cursor
    /// is stamped with the old mtime so the next round continues reading, but it must be reported
    /// upwards: manual sync has no "next round", and returning silently would let the user take a
    /// partly read file for a successful sync.
    read_error: Option<String>,
    /// External truncation/rewrite detected and the cursor pinned to the current EOF (the value
    /// describes the reason). The old range is permanently skipped to prevent double counting
    /// pruned details. This is not deferred (there is no retry next round), so it must be reported
    /// through errors to let the user know an unrecoverable skip happened.
    pinned_rewrite: Option<&'static str>,
}

/// Number of tail bytes covered by the cursor boundary fingerprint (same value as Pi's
/// `REVISION_TAIL_BYTES`).
const TAIL_FINGERPRINT_BYTES: i64 = 4096;

/// Fingerprint of the tail bytes before the cursor boundary. The domain tag prevents confusion
/// with hashes used for other purposes.
fn claude_tail_fingerprint(tail: &[u8]) -> i64 {
    let mut hasher = Sha256::new();
    hasher.update(b"claude-session-tail-v1");
    hasher.update(tail);
    let digest = hasher.finalize();
    i64::from(u32::from_be_bytes(
        digest[..4].try_into().unwrap_or_default(),
    ))
}

/// Read at most [`TAIL_FINGERPRINT_BYTES`] bytes before `end`; on return the file position stops
/// exactly at `end`, and the incremental path can continue reading from here.
fn read_tail_before(file: &mut fs::File, end: i64) -> Result<Vec<u8>, AppError> {
    let len = end.clamp(0, TAIL_FINGERPRINT_BYTES);
    let mut tail = vec![0u8; len as usize];
    file.seek(SeekFrom::Start((end - len) as u64))
        .map_err(|e| AppError::Config(format!("无法定位文件偏移: {e}")))?;
    if len > 0 {
        file.read_exact(&mut tail)
            .map_err(|e| AppError::Config(format!("无法读取游标边界尾部: {e}")))?;
    }
    Ok(tail)
}

/// Append the committed line bytes to the rolling tail buffer, keeping only the trailing
/// fingerprint window size.
fn push_committed_tail(tail_buf: &mut Vec<u8>, bytes: &[u8]) {
    tail_buf.extend_from_slice(bytes);
    let max = TAIL_FINGERPRINT_BYTES as usize;
    if tail_buf.len() > max {
        tail_buf.drain(..tail_buf.len() - max);
    }
}

/// Sync a single JSONL file.
///
/// Incremental semantics: the cursor is a byte offset (`last_byte_offset`); when the file is
/// appended to, seek to the cursor and read only the new tail, to avoid rereading active session
/// files entirely every round. The cursor only advances past the last complete line (ending with
/// `\n`): the old line-number-based cursor also counted a half-written line, so that line was
/// skipped once completed and the record was permanently lost.
///
/// When `last_byte_offset` is NULL (a line number cursor from before the upgrade), skip the first
/// L lines by the old line number, convert to a byte position and continue incrementally. A full
/// reread must not be the fallback: `rollup_and_prune` summarizes details older than 30 days and
/// then deletes them, request_id dedup only checks the detail table and is blind to pruned
/// entries, and a reimport would add them again at the next rollup, permanently inflating the
/// statistics. The price is that history lines swallowed by the old line-cursor half-line bug
/// can't be recovered (without a persistent ledger they can't be told apart from pruned entries,
/// and double counting is worse than losing lines).
///
/// The same double counting risk decides how non-append changes are handled (the normal Claude
/// Code path is pure append, so this case only comes from external intervention): truncation
/// (cursor beyond the file size) and rewrite (tail fingerprint mismatch before the cursor
/// boundary; same-size/larger replacements can't be detected by size) both pin the cursor to the
/// current EOF and replay no old range, and later appends resume normal incremental reading.
fn sync_single_file(
    db: &Database,
    file_path: &Path,
    cursor: Option<&SyncCursor>,
) -> Result<ClaudeFileSync, AppError> {
    let file_path_str = file_path.to_string_lossy().to_string();

    // Get file metadata
    let metadata = fs::metadata(file_path)
        .map_err(|e| AppError::Config(format!("无法读取文件元数据: {e}")))?;
    let file_modified = metadata_modified_nanos(&metadata);
    let file_size = metadata.len() as i64;

    let last_modified = cursor.map_or(0, |c| c.last_modified);
    let last_byte_offset = cursor.and_then(|c| c.last_byte_offset);
    let last_fingerprint = cursor.and_then(|c| c.last_tail_fingerprint);

    // Skip if the file hasn't changed
    if file_modified <= last_modified {
        return Ok(ClaudeFileSync::default());
    }

    let mut file =
        fs::File::open(file_path).map_err(|e| AppError::Config(format!("无法打开文件: {e}")))?;

    // Non-append change detection (byte cursor path only). Once detected, pin the cursor to the
    // current EOF and replay none of the old offsets (see the function doc: replaying would
    // double count pruned details into the summary). When the fingerprint is NULL (before the
    // first round after converting an existing row on upgrade) there is nothing to check, so
    // treat it as pure append. This is an exposure the old line number cursor already had, and
    // there is a fingerprint after the first write.
    let mut chain = ChainNodes::new();
    let mut timings: HashMap<String, MessageTiming> = HashMap::new();
    let (start_byte, legacy_lines, mut tail_buf) = match last_byte_offset {
        Some(offset) => {
            let truncated = !(0..=file_size).contains(&offset);
            // The seed is used both for fingerprint checking and the rolling tail buffer; after
            // reading, the file position stops exactly at offset, so no explicit seek is needed
            let seed = if truncated {
                None
            } else {
                Some(read_tail_before(&mut file, offset)?)
            };
            let rewritten = match (&seed, last_fingerprint) {
                (Some(seed), Some(expected)) => claude_tail_fingerprint(seed) != expected,
                _ => false,
            };
            if truncated || rewritten {
                let reason = if truncated { "截断" } else { "重写" };
                log::warn!(
                    "[SESSION-SYNC] 文件被外部{reason}，游标钉至 EOF、不重放旧区间: {}",
                    file_path.display()
                );
                let tail = read_tail_before(&mut file, file_size)?;
                let fingerprint = claude_tail_fingerprint(&tail);
                let conn = lock_conn!(db.conn);
                update_claude_sync_state_on_conn(
                    &conn,
                    &file_path_str,
                    file_modified,
                    file_size,
                    Some(fingerprint),
                )?;
                return Ok(ClaudeFileSync {
                    pinned_rewrite: Some(reason),
                    ..Default::default()
                });
            }
            read_chain_seed(&mut file, offset, &mut chain, &mut timings)?;
            (offset, 0, seed.unwrap_or_default())
        }
        // Old line number cursor: convert line by line from the start (the conversion section
        // below), with the tail buffer accumulating from empty
        None => (
            0,
            cursor.map_or(0, |c| c.last_line_offset.max(0)),
            Vec::new(),
        ),
    };

    let mut reader = BufReader::new(file);

    // The cursor only advances past the last complete line
    let mut committed_offset = start_byte;
    let mut incomplete_tail = false;
    let mut buf: Vec<u8> = Vec::new();

    // Old line number → byte position conversion: only count bytes, neither parse nor import. The
    // old `lines()` also counted a tail segment without a newline as a line, and here each return
    // of read_until likewise counts as one line, so the byte position matches the old cursor
    // exactly. If the file has fewer than L lines (truncated), stop at EOF, equivalent to the old
    // cursor's "new content with smaller line numbers is skipped" semantics for truncated files.
    // The conversion must complete before the cursor can be written: if a read error midway were
    // saved as usual, last_line_offset would be cleared to 0 and the remaining lines to skip
    // would be lost, and next round the lines the old code already imported would be reimported
    // as new. So an error here fails the whole file outright.
    let mut skipped_legacy_lines: i64 = 0;
    while skipped_legacy_lines < legacy_lines {
        buf.clear();
        let read = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| AppError::Config(format!("转换旧行号游标失败: {e}")))?;
        if read == 0 {
            break;
        }
        push_committed_tail(&mut tail_buf, &buf);
        committed_offset += read as i64;
        skipped_legacy_lines += 1;
    }

    let mut read_error: Option<String> = None;
    let mut messages: HashMap<String, ParsedAssistantUsage> = HashMap::new();
    let mut current_session_id: Option<String> = None;

    loop {
        buf.clear();
        let read = match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                // IO error: the committed part is saved as usual; the cursor is written with the
                // old mtime so the next round's mtime gate lets it through and continues reading
                // from committed_offset (see the write site). The error message is carried back
                // up: manual sync has no next round, so the user must see it
                read_error = Some(e.to_string());
                break;
            }
        };
        if buf.ends_with(b"\n") {
            push_committed_tail(&mut tail_buf, &buf);
            committed_offset += read as i64;
        } else {
            incomplete_tail = true;
        }

        if buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }

        let value: serde_json::Value = match serde_json::from_slice(&buf) {
            Ok(v) => v,
            Err(_) => continue,
        };

        // Extract the session ID (from system or the first message)
        if current_session_id.is_none() {
            if let Some(sid) = value.get("sessionId").and_then(|v| v.as_str()) {
                current_session_id = Some(sid.to_string());
            }
        }

        // Record every line into the conversation chain; the start is searched along it when
        // estimating request duration
        record_chain_node(&mut chain, &value);

        // Only handle messages of type assistant
        if value.get("type").and_then(|t| t.as_str()) != Some("assistant") {
            continue;
        }

        let message = match value.get("message") {
            Some(m) => m,
            None => continue,
        };

        let msg_id = match message.get("id").and_then(|v| v.as_str()) {
            Some(id) => id.to_string(),
            None => continue,
        };

        record_block_timing(&mut timings, &value, &msg_id);

        let usage = match message.get("usage") {
            Some(u) => u,
            None => continue,
        };

        let parsed = ParsedAssistantUsage {
            message_id: msg_id.clone(),
            model: message
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            input_tokens: usage
                .get("input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32,
            output_tokens: usage
                .get("output_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32,
            cache_read_tokens: usage
                .get("cache_read_input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32,
            cache_creation_tokens: usage
                .get("cache_creation_input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32,
            cache_creation_1h_tokens: claude_cache_creation_1h_tokens(usage),
            stop_reason: message
                .get("stop_reason")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            timestamp: value
                .get("timestamp")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            session_id: current_session_id.clone(),
        };

        // Dedup by message.id: prefer entries with stop_reason, otherwise keep the newest
        let should_replace = match messages.get(&msg_id) {
            None => true,
            Some(existing) => {
                // The new entry has stop_reason and the old one doesn't → replace
                if parsed.stop_reason.is_some() && existing.stop_reason.is_none() {
                    true
                }
                // Both have or both lack stop_reason → take the one with the larger output_tokens
                else if parsed.stop_reason.is_some() == existing.stop_reason.is_some() {
                    parsed.output_tokens > existing.output_tokens
                } else {
                    false
                }
            }
        };

        if should_replace {
            messages.insert(msg_id, parsed);
        }
    }

    // Write to the database: one lock acquisition + transaction, committing inserts and cursor
    // advancement atomically, to avoid repeatedly grabbing the connection lock for per-row
    // inserts
    let mut imported: u32 = 0;
    let mut skipped: u32 = 0;

    let conn = lock_conn!(db.conn);
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| AppError::Database(format!("启动会话用量导入事务失败: {e}")))?;

    for msg in messages.values() {
        // Import whenever real billable tokens were produced, no longer requiring stop_reason or
        // output>0.
        //
        // Anthropic bills input + cache_read + cache_creation when it accepts a request (these
        // are determined at the start of the request), and output by the actual amount generated.
        // Parallel short-lived requests of Workflow / subagents often write only the
        // message_start snapshot (output=1, stop_reason=None) without the final block, yet their
        // cache/input cost was really billed. The old logic double-filtered on non-empty
        // stop_reason + output>0 and dropped such requests entirely; measured, it systematically
        // undercounted by about 4.1%, 92% of it concentrated in workflow/subagent. It is now
        // "import if any billing dimension > 0".
        //
        // The dedup selection logic (above, by message.id preferring stop_reason / the largest
        // output) is unchanged: the representative row it picks already has accurate input/cache;
        // the request_id = session:msg_id primary key + INSERT OR IGNORE guarantees a message is
        // still saved only once, so relaxing the gate doesn't double count.
        let has_billable_tokens = msg.input_tokens > 0
            || msg.output_tokens > 0
            || msg.cache_read_tokens > 0
            || msg.cache_creation_tokens > 0;
        if !has_billable_tokens {
            continue;
        }

        let request_id = format!(
            "{}{}",
            crate::proxy::usage::parser::SESSION_REQUEST_ID_PREFIX,
            msg.message_id
        );

        // Duration estimation: computed only for completely written replies (with stop_reason),
        // and the first block must be visible (in this batch or in the look-back window before
        // the cursor), otherwise the start point doesn't match
        let timing = timings
            .get(&msg.message_id)
            .filter(|timing| msg.stop_reason.is_some() && timing.starts_at_first_block)
            .and_then(|timing| {
                let start_ms = resolve_request_start_ms(&chain, timing.first_parent)?;
                let latency_ms = estimated_latency_ms(start_ms, timing.end_ms?)?;
                let first_token_ms = timing.first_output_ms.and_then(|first_output_ms| {
                    estimated_first_token_ms(start_ms, first_output_ms, latency_ms)
                });
                Some(EstimatedTiming {
                    latency_ms,
                    first_token_ms,
                })
            });

        match upsert_session_log_entry_on_conn(&tx, &request_id, msg, timing) {
            // Completing an existing row also counts towards imported: the data changed, and the
            // UI needs to refresh with it
            Ok(SessionRowOutcome::Inserted | SessionRowOutcome::Updated) => imported += 1,
            Ok(SessionRowOutcome::Skipped) => skipped += 1,
            Err(e) => {
                log::warn!("[SESSION-SYNC] 插入失败 ({}): {e}", msg.message_id);
                skipped += 1;
            }
        }
    }

    // Update the sync state (byte cursor). On a read error stamp the old mtime rather than the
    // current one: the current value would get it skipped at the mtime gate next round, and the
    // unread complete lines would only get a chance when the file changes again. incomplete_tail
    // needs no handling here: completing a half line necessarily comes with an append that raises
    // the mtime.
    let stamped_modified = if read_error.is_some() {
        last_modified
    } else {
        file_modified
    };
    // tail_buf is always exactly the last bytes before committed_offset: the incremental path
    // starts from the boundary seed, and after that appends only when the cursor advances
    // (complete lines)
    let fingerprint = claude_tail_fingerprint(&tail_buf);
    update_claude_sync_state_on_conn(
        &tx,
        &file_path_str,
        stamped_modified,
        committed_offset,
        Some(fingerprint),
    )?;
    tx.commit()
        .map_err(|e| AppError::Database(format!("提交会话用量导入事务失败: {e}")))?;

    Ok(ClaudeFileSync {
        imported,
        skipped,
        incomplete_tail,
        read_error,
        pinned_rewrite: None,
    })
}

/// Write the byte cursor of the Claude path. `last_line_offset` is always written as 0: line
/// numbers are no longer maintained under byte cursor semantics, and setting it to 0 explicitly
/// says "the line number cursor is unavailable".
fn update_claude_sync_state_on_conn(
    conn: &rusqlite::Connection,
    file_path: &str,
    last_modified: i64,
    byte_offset: i64,
    tail_fingerprint: Option<i64>,
) -> Result<(), AppError> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    conn.prepare_cached(
        "INSERT OR REPLACE INTO session_log_sync
             (file_path, last_modified, last_line_offset, last_synced_at, last_byte_offset,
              last_tail_fingerprint)
         VALUES (?1, ?2, 0, ?3, ?4, ?5)",
    )
    .and_then(|mut stmt| {
        stmt.execute(rusqlite::params![
            file_path,
            last_modified,
            now,
            byte_offset,
            tail_fingerprint
        ])
    })
    .map_err(|e| AppError::Database(format!("更新同步状态失败: {e}")))?;
    Ok(())
}

/// Get the sync progress of an entry in the session_log_sync table.
///
/// The production path now uses the batch prefetch of [`load_sync_cursors`]; this single-row query
/// is kept for tests that assert the cursor state.
#[cfg(test)]
pub(crate) fn get_sync_state(db: &Database, file_path: &str) -> Result<(i64, i64), AppError> {
    let conn = lock_conn!(db.conn);
    let result = conn.query_row(
        "SELECT last_modified, last_line_offset FROM session_log_sync WHERE file_path = ?1",
        rusqlite::params![file_path],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    );
    Ok(result.unwrap_or((0, 0)))
}

/// Return the file mtime as a nanosecond timestamp.
///
/// Old `session_log_sync.last_modified` data is a second-level timestamp; writing nanosecond
/// values needs no schema migration, the old values naturally trigger one incremental rescan, and
/// the line offset is still relied on to avoid duplicate imports.
pub(crate) fn metadata_modified_nanos(metadata: &fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

/// Update the sync progress of an entry in the session_log_sync table.
///
/// Shared by all session_usage_* parsers.
pub(crate) fn update_sync_state(
    db: &Database,
    file_path: &str,
    last_modified: i64,
    last_offset: i64,
) -> Result<(), AppError> {
    let conn = lock_conn!(db.conn);
    update_sync_state_on_conn(&conn, file_path, last_modified, last_offset)
}

/// The lock-free version of [`update_sync_state`], for callers to bind cursor advancement and data
/// insertion into an atomic commit within a transaction where they already hold the lock.
pub(crate) fn update_sync_state_on_conn(
    conn: &rusqlite::Connection,
    file_path: &str,
    last_modified: i64,
    last_offset: i64,
) -> Result<(), AppError> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    conn.prepare_cached(
        "INSERT OR REPLACE INTO session_log_sync (file_path, last_modified, last_line_offset, last_synced_at)
         VALUES (?1, ?2, ?3, ?4)",
    )
    .and_then(|mut stmt| stmt.execute(rusqlite::params![file_path, last_modified, last_offset, now]))
    .map_err(|e| AppError::Database(format!("更新同步状态失败: {e}")))?;
    Ok(())
}

/// Result of writing one reply to the database.
#[derive(Debug, PartialEq, Eq)]
enum SessionRowOutcome {
    Inserted,
    /// This reply had earlier been saved from an intermediate block, and this time the usage or
    /// duration was completed; or after completion it turned out to be the same request the
    /// routing service recorded, so the earlier row was deleted.
    Updated,
    Skipped,
}

/// Timing estimated from log timestamps: duration (including time to first token) and time to
/// first token (None when it can't be derived). Shared by the Claude and Codex session log
/// imports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EstimatedTiming {
    pub(crate) latency_ms: i64,
    pub(crate) first_token_ms: Option<i64>,
}

/// The few things from the row already in the database needed to decide whether it needs
/// completing.
struct StoredSessionRow {
    data_source: String,
    output_tokens: i64,
    latency_ms: i64,
    first_token_ms: Option<i64>,
}

fn find_stored_session_row(
    conn: &rusqlite::Connection,
    request_id: &str,
) -> Result<Option<StoredSessionRow>, AppError> {
    conn.prepare_cached(
        "SELECT COALESCE(data_source, 'proxy'), output_tokens, latency_ms, first_token_ms
         FROM proxy_request_logs WHERE request_id = ?1",
    )
    .and_then(|mut stmt| {
        stmt.query_row([request_id], |row| {
            Ok(StoredSessionRow {
                data_source: row.get(0)?,
                output_tokens: row.get(1)?,
                latency_ms: row.get(2)?,
                first_token_ms: row.get(3)?,
            })
        })
        .optional()
    })
    .map_err(|e| AppError::Database(format!("查询已入库的会话日志失败: {e}")))
}

/// The five costs of one reply computed from pricing: input, output, cache read, cache write,
/// total.
fn session_costs(conn: &rusqlite::Connection, msg: &ParsedAssistantUsage) -> [String; 5] {
    let usage = TokenUsage {
        input_tokens: msg.input_tokens,
        output_tokens: msg.output_tokens,
        cache_read_tokens: msg.cache_read_tokens,
        cache_creation_tokens: msg.cache_creation_tokens,
        cache_creation_1h_tokens: msg.cache_creation_1h_tokens,
        model: Some(msg.model.clone()),
        message_id: None,
    };
    match find_model_pricing_for_session(conn, &msg.model) {
        Some(pricing) => {
            let cost = CostCalculator::calculate(&usage, &pricing, Decimal::from(1));
            [
                cost.input_cost.to_string(),
                cost.output_cost.to_string(),
                cost.cache_read_cost.to_string(),
                cost.cache_creation_cost.to_string(),
                cost.total_cost.to_string(),
            ]
        }
        None => std::array::from_fn(|_| "0".to_string()),
    }
}

/// Complete a reply already saved to the database.
///
/// A subagent's log is written block by block, and earlier blocks only carry the intermediate
/// usage at the time (output tokens in single digits). If a sync happens to land while a reply is
/// half written, it is saved with intermediate values; once the final block arrives, the output
/// tokens, cost and duration need to be filled in, otherwise this reply's output is forever
/// undercounted. Input and cache tokens are already accurate in the first block.
///
/// Only touches detail rows imported from session logs. Details older than 30 days are already
/// summarized and deleted, but the blocks of one reply aren't written that far apart, so
/// "completing an already summarized reply" doesn't happen.
fn refresh_session_log_entry_on_conn(
    conn: &rusqlite::Connection,
    request_id: &str,
    msg: &ParsedAssistantUsage,
    timing: Option<EstimatedTiming>,
    stored: &StoredSessionRow,
    dedup_key: &DedupKey,
) -> Result<SessionRowOutcome, AppError> {
    if stored.data_source != "session_log" {
        return Ok(SessionRowOutcome::Skipped);
    }
    let output_grew = i64::from(msg.output_tokens) > stored.output_tokens;
    let latency_ms = timing.map_or(stored.latency_ms, |timing| {
        timing.latency_ms.max(stored.latency_ms)
    });
    // Time to first token only looks at the first block and doesn't change when later blocks are
    // filled in; only fill it if it couldn't be derived before
    let first_token_ms = stored
        .first_token_ms
        .or(timing.and_then(|timing| timing.first_token_ms));
    if !output_grew && latency_ms == stored.latency_ms && first_token_ms == stored.first_token_ms {
        return Ok(SessionRowOutcome::Skipped);
    }

    if !output_grew {
        conn.execute(
            "UPDATE proxy_request_logs SET latency_ms = ?1, first_token_ms = ?2
             WHERE request_id = ?3",
            rusqlite::params![latency_ms, first_token_ms, request_id],
        )
        .map_err(|e| AppError::Database(format!("更新会话日志耗时失败: {e}")))?;
        return Ok(SessionRowOutcome::Updated);
    }

    // The usage was still intermediate at import time and didn't match the routing service's row;
    // now that it matches after completion, the routing service has already recorded this
    // request, and the row saved earlier is a duplicate
    if has_matching_proxy_usage_log(conn, dedup_key)? {
        conn.execute(
            "DELETE FROM proxy_request_logs WHERE request_id = ?1",
            [request_id],
        )
        .map_err(|e| AppError::Database(format!("删除重复的会话日志失败: {e}")))?;
        return Ok(SessionRowOutcome::Updated);
    }

    let [input_cost, output_cost, cache_read_cost, cache_creation_cost, total_cost] =
        session_costs(conn, msg);
    conn.execute(
        "UPDATE proxy_request_logs SET
            input_tokens = ?1, output_tokens = ?2, cache_read_tokens = ?3,
            cache_creation_tokens = ?4, input_cost_usd = ?5, output_cost_usd = ?6,
            cache_read_cost_usd = ?7, cache_creation_cost_usd = ?8, total_cost_usd = ?9,
            latency_ms = ?10, first_token_ms = ?11
         WHERE request_id = ?12",
        rusqlite::params![
            msg.input_tokens,
            msg.output_tokens,
            msg.cache_read_tokens,
            msg.cache_creation_tokens,
            input_cost,
            output_cost,
            cache_read_cost,
            cache_creation_cost,
            total_cost,
            latency_ms,
            first_token_ms,
            request_id,
        ],
    )
    .map_err(|e| AppError::Database(format!("补全会话日志失败: {e}")))?;
    Ok(SessionRowOutcome::Updated)
}

/// Write one reply into proxy_request_logs: insert if not yet saved, complete as needed if already
/// saved (see [`refresh_session_log_entry_on_conn`]).
///
/// The caller holds the connection lock (usually inside a transaction). `timing` is the request
/// duration (including time to first token) and time to first token estimated from log timestamps;
/// pass None when they can't be estimated.
fn upsert_session_log_entry_on_conn(
    conn: &rusqlite::Connection,
    request_id: &str,
    msg: &ParsedAssistantUsage,
    timing: Option<EstimatedTiming>,
) -> Result<SessionRowOutcome, AppError> {
    let created_at = msg
        .timestamp
        .as_ref()
        .and_then(|ts| {
            chrono::DateTime::parse_from_rfc3339(ts)
                .ok()
                .map(|dt| dt.timestamp())
        })
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        });

    let dedup_key = DedupKey {
        app_type: "claude",
        model: &msg.model,
        input_tokens: msg.input_tokens,
        output_tokens: msg.output_tokens,
        cache_read_tokens: msg.cache_read_tokens,
        cache_creation_tokens: msg.cache_creation_tokens,
        created_at,
    };
    if let Some(stored) = find_stored_session_row(conn, request_id)? {
        return refresh_session_log_entry_on_conn(
            conn, request_id, msg, timing, &stored, &dedup_key,
        );
    }
    if has_matching_proxy_usage_log(conn, &dedup_key)? {
        return Ok(SessionRowOutcome::Skipped);
    }

    let [input_cost, output_cost, cache_read_cost, cache_creation_cost, total_cost] =
        session_costs(conn, msg);

    let inserted_rows = conn
        .execute(
            "INSERT OR IGNORE INTO proxy_request_logs (
            request_id, provider_id, app_type, model, request_model,
            input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
            input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd, total_cost_usd,
            latency_ms, first_token_ms, status_code, error_message, session_id,
            provider_type, is_streaming, cost_multiplier, created_at, data_source
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
            rusqlite::params![
                request_id,
                "_session",         // provider_id: marks it as session-sourced
                "claude",           // app_type
                msg.model,
                msg.model,          // request_model = model
                msg.input_tokens,
                msg.output_tokens,
                msg.cache_read_tokens,
                msg.cache_creation_tokens,
                input_cost,
                output_cost,
                cache_read_cost,
                cache_creation_cost,
                total_cost,
                timing.map_or(0, |t| t.latency_ms), // latency_ms: estimated from timestamps, 0 = no timing
                timing.and_then(|t| t.first_token_ms), // first_token_ms: estimated from timestamps, NULL when it can't be derived
                200i64,             // status_code: a request in the session log counts as successful as long as it produced billable tokens
                Option::<String>::None, // error_message
                msg.session_id,
                Some("session_log"), // provider_type
                1i64,               // is_streaming: Claude Code usually uses streaming
                "1.0",              // cost_multiplier
                created_at,
                "session_log",      // data_source
            ],
        )
        .map_err(|e| AppError::Database(format!("插入会话日志失败: {e}")))?;

    Ok(if inserted_rows > 0 {
        SessionRowOutcome::Inserted
    } else {
        SessionRowOutcome::Skipped
    })
}

/// Look up the model pricing from the model_pricing table (with fuzzy matching)
fn find_model_pricing_for_session(
    conn: &rusqlite::Connection,
    model_id: &str,
) -> Option<ModelPricing> {
    find_model_pricing(conn, model_id)
}

/// Query data source distribution statistics
pub fn get_data_source_breakdown(db: &Database) -> Result<Vec<DataSourceSummary>, AppError> {
    let conn = lock_conn!(db.conn);

    let effective_filter = effective_usage_log_filter("l");
    let sql = format!(
        "SELECT COALESCE(l.data_source, 'proxy') as ds, COUNT(*) as cnt,
                COALESCE(SUM(CAST(l.total_cost_usd AS REAL)), 0) as cost
         FROM proxy_request_logs l
         WHERE {effective_filter}
         GROUP BY ds
         ORDER BY cnt DESC"
    );

    let mut stmt = conn.prepare(&sql)?;

    let rows = stmt.query_map([], |row| {
        Ok(DataSourceSummary {
            data_source: row.get(0)?,
            request_count: row.get::<_, i64>(1)? as u32,
            total_cost_usd: format!("{:.6}", row.get::<_, f64>(2)?),
        })
    })?;

    let mut summaries = Vec::new();
    for row in rows {
        summaries.push(row.map_err(|e| AppError::Database(e.to_string()))?);
    }

    Ok(summaries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_result_notification_is_coalesced_to_one_call() {
        crate::usage_events::take_test_notify_count();
        notify_sync_result(&SessionSyncResult::default());
        let result = SessionSyncResult {
            imported: 25,
            ..SessionSyncResult::default()
        };
        notify_sync_result(&result);
        assert_eq!(crate::usage_events::take_test_notify_count(), 1);
    }

    #[test]
    fn last_sync_completed_at_only_moves_forward() {
        // Other tests run sync_all_unlocked and record "now", so a time one hour later is used
        // here to stay clear of them
        let later = chrono::Utc::now().timestamp_millis() + 3_600_000;
        record_sync_completed(later);
        assert_eq!(last_sync_completed_at(), Some(later));

        record_sync_completed(later - 1_000);
        assert_eq!(last_sync_completed_at(), Some(later));
    }

    #[tokio::test]
    async fn session_sync_mutex_serializes_callers() {
        let first = session_sync_mutex().lock().await;
        assert!(session_sync_mutex().try_lock().is_err());
        drop(first);
        assert!(session_sync_mutex().try_lock().is_ok());
    }

    #[test]
    fn test_parse_usage_from_jsonl_line() {
        let line = r#"{"type":"assistant","message":{"id":"msg_test123","model":"claude-opus-4-6","usage":{"input_tokens":3,"output_tokens":150,"cache_read_input_tokens":5000,"cache_creation_input_tokens":10000},"stop_reason":"end_turn"},"timestamp":"2026-04-05T12:00:00Z","sessionId":"session-abc"}"#;

        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(
            value.get("type").and_then(|t| t.as_str()),
            Some("assistant")
        );

        let message = value.get("message").unwrap();
        let usage = message.get("usage").unwrap();

        assert_eq!(usage.get("input_tokens").unwrap().as_u64().unwrap(), 3);
        assert_eq!(usage.get("output_tokens").unwrap().as_u64().unwrap(), 150);
        assert_eq!(
            usage
                .get("cache_read_input_tokens")
                .unwrap()
                .as_u64()
                .unwrap(),
            5000
        );
        assert_eq!(
            usage
                .get("cache_creation_input_tokens")
                .unwrap()
                .as_u64()
                .unwrap(),
            10000
        );
        assert_eq!(
            message.get("stop_reason").unwrap().as_str().unwrap(),
            "end_turn"
        );
    }

    #[test]
    fn test_dedup_by_message_id() {
        // There are several entries with the same message.id, and the one with a stop_reason
        // value should be taken
        let mut messages: HashMap<String, ParsedAssistantUsage> = HashMap::new();

        // Intermediate entry (no stop_reason)
        let intermediate = ParsedAssistantUsage {
            message_id: "msg_1".to_string(),
            model: "claude-opus-4-6".to_string(),
            input_tokens: 3,
            output_tokens: 26,
            cache_read_tokens: 5000,
            cache_creation_tokens: 10000,
            cache_creation_1h_tokens: 0,
            stop_reason: None,
            timestamp: Some("2026-04-05T12:00:00Z".to_string()),
            session_id: None,
        };
        messages.insert("msg_1".to_string(), intermediate);

        // Final entry (with stop_reason)
        let final_entry = ParsedAssistantUsage {
            message_id: "msg_1".to_string(),
            model: "claude-opus-4-6".to_string(),
            input_tokens: 3,
            output_tokens: 1349,
            cache_read_tokens: 5000,
            cache_creation_tokens: 10000,
            cache_creation_1h_tokens: 0,
            stop_reason: Some("end_turn".to_string()),
            timestamp: Some("2026-04-05T12:00:00Z".to_string()),
            session_id: None,
        };

        // Should replace
        let should_replace = final_entry.stop_reason.is_some()
            && messages.get("msg_1").unwrap().stop_reason.is_none();
        assert!(should_replace);

        messages.insert("msg_1".to_string(), final_entry);
        assert_eq!(messages.get("msg_1").unwrap().output_tokens, 1349);
    }

    #[test]
    fn test_insert_claude_session_skips_matching_proxy_log() -> Result<(), AppError> {
        let db = Database::memory()?;
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    total_cost_usd, latency_ms, status_code, created_at, data_source
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                rusqlite::params![
                    "proxy-different-id",
                    "openai-compatible",
                    "claude",
                    "claude-sonnet-4-5",
                    "claude-sonnet-4-5",
                    100,
                    20,
                    10,
                    5,
                    "0.10",
                    100,
                    200,
                    1000,
                    "proxy"
                ],
            )?;
        }

        let msg = ParsedAssistantUsage {
            message_id: "msg_1".to_string(),
            model: "claude-sonnet-4-5".to_string(),
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: 10,
            cache_creation_tokens: 5,
            cache_creation_1h_tokens: 0,
            stop_reason: Some("end_turn".to_string()),
            timestamp: Some("1970-01-01T00:16:45Z".to_string()),
            session_id: Some("session-1".to_string()),
        };

        let outcome = {
            let conn = lock_conn!(db.conn);
            upsert_session_log_entry_on_conn(&conn, "session:msg_1", &msg, None)?
        };
        assert_eq!(outcome, SessionRowOutcome::Skipped);

        let conn = lock_conn!(db.conn);
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM proxy_request_logs", [], |row| {
            row.get(0)
        })?;
        assert_eq!(count, 1);

        Ok(())
    }

    #[test]
    fn test_collect_jsonl_files_includes_subagents() {
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        let project = tmp.join("project");
        let session_dir = project.join("test-session");
        let subagents_dir = session_dir.join("subagents");
        fs::create_dir_all(&subagents_dir).unwrap();

        fs::write(project.join("main.jsonl"), "{}").unwrap();
        fs::write(subagents_dir.join("agent-abc.jsonl"), "{}").unwrap();

        let files = collect_jsonl_files(&tmp);
        assert_eq!(files.len(), 2);
        let paths: Vec<String> = files
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        assert!(paths.iter().any(|p| p.contains("main.jsonl")));
        assert!(paths.iter().any(|p| p.contains("agent-abc.jsonl")));

        fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn test_collect_jsonl_files_includes_workflow_subagents() {
        // Claude Code Workflow nests subagent transcripts under
        // project/SESSION_ID/subagents/workflows/wf_<ID>/, one level deeper than ordinary
        // subagents.
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        let project = tmp.join("project");
        let session_dir = project.join("test-session");
        let subagents_dir = session_dir.join("subagents");
        let wf_dir = subagents_dir.join("workflows").join("wf_test123");
        fs::create_dir_all(&wf_dir).unwrap();

        fs::write(project.join("main.jsonl"), "{}").unwrap();
        fs::write(subagents_dir.join("agent-plain.jsonl"), "{}").unwrap();
        fs::write(wf_dir.join("agent-wf.jsonl"), "{}").unwrap();
        // journal.jsonl is collected too, but yields 0 entries on parsing because it has no
        // assistant lines
        fs::write(wf_dir.join("journal.jsonl"), "{}").unwrap();

        let files = collect_jsonl_files(&tmp);
        let paths: Vec<String> = files
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();

        // Main session + ordinary subagent + Workflow subagent (agent-wf + journal) = 4
        assert_eq!(files.len(), 4);
        assert!(paths.iter().any(|p| p.contains("main.jsonl")));
        assert!(paths.iter().any(|p| p.contains("agent-plain.jsonl")));
        assert!(
            paths.iter().any(|p| p.contains("agent-wf.jsonl")),
            "Workflow 子 agent transcript 必须被收集"
        );

        fs::remove_dir_all(&tmp).ok();
    }

    /// Build one line of assistant JSONL with billable tokens
    fn assistant_line(msg_id: &str, output_tokens: u32) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"id":"{msg_id}","model":"claude-opus-4-8","usage":{{"input_tokens":10,"output_tokens":{output_tokens},"cache_read_input_tokens":100,"cache_creation_input_tokens":50}},"stop_reason":"end_turn"}},"timestamp":"2026-06-07T13:01:23Z","sessionId":"session-x"}}"#
        )
    }

    fn byte_cursor(db: &Database, path: &Path) -> Option<i64> {
        load_sync_cursors(db)
            .unwrap()
            .get(path.to_string_lossy().as_ref())
            .and_then(|c| c.last_byte_offset)
    }

    fn sync_with_cursor(db: &Database, path: &Path) -> Result<ClaudeFileSync, AppError> {
        let cursors = load_sync_cursors(db)?;
        let cursor = cursors.get(path.to_string_lossy().as_ref()).copied();
        sync_single_file(db, path, cursor.as_ref())
    }

    fn bump_mtime(path: &Path) {
        // Two writes within the test may fall within the same tick of filesystem mtime precision,
        // so move the mtime later explicitly to make sure the second scan isn't blocked by the
        // mtime gate
        let later = SystemTime::now() + std::time::Duration::from_secs(2);
        let file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(later))
            .unwrap();
    }

    #[test]
    fn test_incremental_append_advances_byte_cursor() -> Result<(), AppError> {
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");

        fs::write(
            &file,
            format!(
                "{}\n{}\n",
                assistant_line("msg_a", 5),
                assistant_line("msg_b", 6)
            ),
        )
        .unwrap();
        let first = sync_with_cursor(&db, &file)?;
        assert_eq!(first.imported, 2);
        assert!(!first.incomplete_tail);
        let size_after_first = fs::metadata(&file).unwrap().len() as i64;
        assert_eq!(byte_cursor(&db, &file), Some(size_after_first));

        // After appending two lines only the new ones are imported, and the cursor advances to
        // the new end
        let mut content = fs::read(&file).unwrap();
        content.extend_from_slice(format!("{}\n", assistant_line("msg_c", 7)).as_bytes());
        fs::write(&file, &content).unwrap();
        bump_mtime(&file);
        let second = sync_with_cursor(&db, &file)?;
        assert_eq!((second.imported, second.skipped), (1, 0));
        let size_after_second = fs::metadata(&file).unwrap().len() as i64;
        assert_eq!(byte_cursor(&db, &file), Some(size_after_second));

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_complete_tail_without_newline_imports_but_holds_cursor() -> Result<(), AppError> {
        // The tail segment is complete JSON but has no newline: it should be imported (no data
        // loss), but the cursor stops at the end of the previous complete line; after the newline
        // is added, the rescan relies on request_id dedup to avoid double counting
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");

        let first_line = format!("{}\n", assistant_line("msg_a", 5));
        fs::write(
            &file,
            format!("{first_line}{}", assistant_line("msg_tail", 6)),
        )
        .unwrap();
        let first = sync_with_cursor(&db, &file)?;
        assert_eq!(first.imported, 2, "无换行的完整尾段也必须导入");
        assert!(first.incomplete_tail);
        assert_eq!(
            byte_cursor(&db, &file),
            Some(first_line.len() as i64),
            "游标不得越过未终结的尾段"
        );

        // Add the newline + append a new line: the tail segment is rescanned but deduplicated,
        // and only the new line is imported
        let mut content = fs::read(&file).unwrap();
        content.extend_from_slice(format!("\n{}\n", assistant_line("msg_c", 7)).as_bytes());
        fs::write(&file, &content).unwrap();
        bump_mtime(&file);
        let second = sync_with_cursor(&db, &file)?;
        assert_eq!((second.imported, second.skipped), (1, 1));
        assert!(!second.incomplete_tail);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_partial_line_completed_later_is_not_lost() -> Result<(), AppError> {
        // Regression (data loss bug of the line number cursor): when the writer dropped half a
        // line, the old implementation counted the half line in the line number cursor, and once
        // completed that line was permanently skipped because line_offset had already counted it.
        // The byte cursor only advances to the last complete line, and after completion it must
        // be imported
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");

        let first_line = format!("{}\n", assistant_line("msg_a", 5));
        let full_second = assistant_line("msg_partial", 6);
        let (head, rest) = full_second.split_at(full_second.len() / 2);
        fs::write(&file, format!("{first_line}{head}")).unwrap();
        let first = sync_with_cursor(&db, &file)?;
        assert_eq!(first.imported, 1, "半行不可解析，只导入完整行");
        assert!(first.incomplete_tail);
        assert_eq!(byte_cursor(&db, &file), Some(first_line.len() as i64));

        let mut content = fs::read(&file).unwrap();
        content.extend_from_slice(format!("{rest}\n").as_bytes());
        fs::write(&file, &content).unwrap();
        bump_mtime(&file);
        let second = sync_with_cursor(&db, &file)?;
        assert_eq!(second.imported, 1, "补全后的行必须被导入，不得因游标丢失");

        let conn = lock_conn!(db.conn);
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM proxy_request_logs WHERE request_id = 'session:msg_partial')",
            [],
            |row| row.get(0),
        )?;
        assert!(exists);
        drop(conn);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_truncated_file_pins_cursor_at_eof_without_replay() -> Result<(), AppError> {
        // File externally truncated (cursor beyond the new size): the cursor is pinned to the
        // current EOF and the old range isn't replayed. Key scenario: the details have been
        // pruned by rollup_and_prune (simulated here by deleting after import), so request_id
        // dedup is blind. If it fell back to rescanning from the start, the msg_a left in the
        // truncated file would be reimported and added again at the next rollup. The (deliberate)
        // price: msg_a is not replayed either; losing a line beats double counting
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");

        fs::write(
            &file,
            format!(
                "{}\n{}\n",
                assistant_line("msg_a", 5),
                assistant_line("msg_b", 6)
            ),
        )
        .unwrap();
        assert_eq!(sync_with_cursor(&db, &file)?.imported, 2);

        // Simulate rollup pruning the details
        {
            let conn = lock_conn!(db.conn);
            conn.execute("DELETE FROM proxy_request_logs", [])?;
        }

        fs::write(&file, format!("{}\n", assistant_line("msg_a", 5))).unwrap();
        bump_mtime(&file);
        let rescan = sync_with_cursor(&db, &file)?;
        assert_eq!(
            (rescan.imported, rescan.skipped),
            (0, 0),
            "截断后不重放任何旧区间"
        );
        assert_eq!(
            rescan.pinned_rewrite,
            Some("截断"),
            "永久跳过必须上报，不得静默成功"
        );
        let size = fs::metadata(&file).unwrap().len() as i64;
        assert_eq!(byte_cursor(&db, &file), Some(size), "游标钉在当前 EOF");
        {
            let conn = lock_conn!(db.conn);
            let rows: i64 =
                conn.query_row("SELECT COUNT(*) FROM proxy_request_logs", [], |r| r.get(0))?;
            assert_eq!(rows, 0, "已剪明细不得被重导");
        }

        // After pinning, appends resume normal incremental reading
        let mut content = fs::read(&file).unwrap();
        content.extend_from_slice(format!("{}\n", assistant_line("msg_c", 7)).as_bytes());
        fs::write(&file, &content).unwrap();
        bump_mtime(&file);
        let after = sync_with_cursor(&db, &file)?;
        assert_eq!((after.imported, after.skipped), (1, 0), "追加恢复增量");

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_same_size_rewrite_detected_by_tail_fingerprint() -> Result<(), AppError> {
        // A same-size rewrite can't be detected by size (the cursor is still in range); only the
        // tail fingerprint before the cursor boundary can find it. Once detected, likewise pin to
        // EOF without replaying: the rewritten content may mix in already pruned old events, and
        // either cutting in from the old offset or rescanning would double count
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");

        fs::write(&file, format!("{}\n", assistant_line("msg_a", 5))).unwrap();
        assert_eq!(sync_with_cursor(&db, &file)?.imported, 1);
        let original_size = fs::metadata(&file).unwrap().len() as i64;

        // Rewrite with equal length and different content (msg_x has the same byte count as
        // msg_a)
        fs::write(&file, format!("{}\n", assistant_line("msg_x", 5))).unwrap();
        bump_mtime(&file);
        assert_eq!(
            fs::metadata(&file).unwrap().len() as i64,
            original_size,
            "前置条件：重写后文件大小不变"
        );
        let rescan = sync_with_cursor(&db, &file)?;
        assert_eq!(
            (rescan.imported, rescan.skipped),
            (0, 0),
            "指纹失配后不重放重写内容"
        );
        assert_eq!(
            rescan.pinned_rewrite,
            Some("重写"),
            "永久跳过必须上报，不得静默成功"
        );
        {
            let conn = lock_conn!(db.conn);
            let msg_x_rows: i64 = conn.query_row(
                "SELECT COUNT(*) FROM proxy_request_logs WHERE request_id = ?1",
                rusqlite::params![format!(
                    "{}msg_x",
                    crate::proxy::usage::parser::SESSION_REQUEST_ID_PREFIX
                )],
                |row| row.get(0),
            )?;
            assert_eq!(msg_x_rows, 0, "重写内容不得入库");
        }
        assert_eq!(byte_cursor(&db, &file), Some(original_size));

        // The fingerprint has been updated to the new content: later appends resume normal
        // incremental reading
        let mut content = fs::read(&file).unwrap();
        content.extend_from_slice(format!("{}\n", assistant_line("msg_c", 7)).as_bytes());
        fs::write(&file, &content).unwrap();
        bump_mtime(&file);
        let after = sync_with_cursor(&db, &file)?;
        assert_eq!((after.imported, after.skipped), (1, 0), "追加恢复增量");

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_legacy_line_cursor_converts_without_reimport() -> Result<(), AppError> {
        // Upgrade path: existing rows only have a line number cursor (last_byte_offset is NULL) →
        // skip the first L lines by line number, convert to a byte position, and import only the
        // new lines after it. Key scenario: msg_a's detail row has been pruned by
        // rollup_and_prune (deliberately not pre-inserted here), so request_id dedup is blind to
        // it. If this degraded to a full reread, msg_a would be reimported and added a second
        // time at the next rollup
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");
        let file_path_str = file.to_string_lossy().to_string();

        fs::write(
            &file,
            format!(
                "{}\n{}\n",
                assistant_line("msg_a", 5),
                assistant_line("msg_b", 6)
            ),
        )
        .unwrap();

        // Old version cursor: line number=1 (msg_a was imported by the old code, its detail
        // pruned), no byte cursor, old mtime
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO session_log_sync (file_path, last_modified, last_line_offset, last_synced_at)
                 VALUES (?1, 1, 1, 1)",
                rusqlite::params![file_path_str],
            )?;
        }

        let result = sync_with_cursor(&db, &file)?;
        assert_eq!(
            (result.imported, result.skipped),
            (1, 0),
            "只导入行号游标之后的 msg_b，已剪的 msg_a 不重导"
        );
        let conn = lock_conn!(db.conn);
        let msg_a_rows: i64 = conn.query_row(
            "SELECT COUNT(*) FROM proxy_request_logs WHERE request_id = ?1",
            rusqlite::params![format!(
                "{}msg_a",
                crate::proxy::usage::parser::SESSION_REQUEST_ID_PREFIX
            )],
            |row| row.get(0),
        )?;
        drop(conn);
        assert_eq!(msg_a_rows, 0, "msg_a 不得被重导");
        let size = fs::metadata(&file).unwrap().len() as i64;
        assert_eq!(byte_cursor(&db, &file), Some(size), "转换后写入字节游标");

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_legacy_line_cursor_beyond_eof_imports_nothing() -> Result<(), AppError> {
        // The line number cursor exceeds the file's line count (shorter after
        // truncation/rewrite): the conversion stops at EOF and imports no lines, equivalent to
        // the old line number cursor's "new content with smaller line numbers is skipped"
        // semantics for truncated files
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");
        let file_path_str = file.to_string_lossy().to_string();

        fs::write(&file, format!("{}\n", assistant_line("msg_a", 5))).unwrap();
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO session_log_sync (file_path, last_modified, last_line_offset, last_synced_at)
                 VALUES (?1, 1, 5, 1)",
                rusqlite::params![file_path_str],
            )?;
        }

        let result = sync_with_cursor(&db, &file)?;
        assert_eq!((result.imported, result.skipped), (0, 0));
        let size = fs::metadata(&file).unwrap().len() as i64;
        assert_eq!(byte_cursor(&db, &file), Some(size), "游标停在 EOF");

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_sync_imports_billable_message_without_stop_reason() -> Result<(), AppError> {
        // Regression: a message with no stop_reason but real cache/input cost (the "only the
        // message_start snapshot, no final block" form common in Workflow / subagents) must be
        // counted and must not be dropped entirely for lacking stop_reason or output==0;
        // placeholder rows with all-zero tokens should still be skipped.
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("agent-wf.jsonl");

        // Line 1: no stop_reason, output=1, but large cache_read/cache_creation → should be
        // imported
        // Line 2: all tokens are 0 → should be skipped (no billing significance)
        let billable = r#"{"type":"assistant","message":{"id":"msg_nostop","model":"claude-opus-4-8","usage":{"input_tokens":2,"output_tokens":1,"cache_read_input_tokens":48719,"cache_creation_input_tokens":2061}},"timestamp":"2026-06-07T13:01:23Z","sessionId":"session-wf"}"#;
        let empty = r#"{"type":"assistant","message":{"id":"msg_empty","model":"claude-opus-4-8","usage":{"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}},"timestamp":"2026-06-07T13:01:24Z","sessionId":"session-wf"}"#;
        fs::write(&file, format!("{billable}\n{empty}\n")).unwrap();

        let file_sync = sync_single_file(&db, &file, None)?;
        assert_eq!(
            file_sync.imported, 1,
            "有 cache 成本但无 stop_reason 的 message 必须被导入"
        );

        let conn = lock_conn!(db.conn);
        let cache_read: i64 = conn.query_row(
            "SELECT cache_read_tokens FROM proxy_request_logs WHERE request_id = 'session:msg_nostop'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(cache_read, 48719, "cache_read 必须被完整记录");
        let empty_exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM proxy_request_logs WHERE request_id = 'session:msg_empty')",
            [],
            |row| row.get(0),
        )?;
        assert!(!empty_exists, "全 0 token 的 message 应被跳过");
        drop(conn);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_sync_bills_1h_cache_writes_at_1h_rate() -> Result<(), AppError> {
        let db = Database::memory()?;
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");

        // cache_creation_input_tokens = 5m writes + 1h writes
        let line = r#"{"type":"assistant","message":{"id":"msg_1h","model":"claude-opus-4-8","usage":{"input_tokens":2,"output_tokens":1,"cache_read_input_tokens":0,"cache_creation_input_tokens":1000,"cache_creation":{"ephemeral_5m_input_tokens":400,"ephemeral_1h_input_tokens":600}},"stop_reason":"end_turn"},"timestamp":"2026-06-07T13:01:23Z","sessionId":"session-1h"}"#;
        fs::write(&file, format!("{line}\n")).unwrap();
        assert_eq!(sync_single_file(&db, &file, None)?.imported, 1);

        let conn = lock_conn!(db.conn);
        let cache_creation_cost: String = conn.query_row(
            "SELECT cache_creation_cost_usd FROM proxy_request_logs WHERE request_id = 'session:msg_1h'",
            [],
            |row| row.get(0),
        )?;
        // claude-opus-4-8：400 × $6.25/M + 600 × $10/M = 0.0085
        assert_eq!(
            cache_creation_cost.parse::<Decimal>().unwrap(),
            Decimal::new(85, 4)
        );
        drop(conn);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    fn chain_uuid(n: u8) -> String {
        format!("00000000-0000-4000-8000-0000000000{n:02x}")
    }

    /// A log line without usage (user message, tool result, attachment), carrying only chain info
    fn chain_line(kind: &str, uuid: u8, parent: Option<u8>, timestamp: &str) -> String {
        let parent = parent.map_or("null".to_string(), |p| format!("\"{}\"", chain_uuid(p)));
        format!(
            r#"{{"parentUuid":{parent},"type":"{kind}","uuid":"{}","timestamp":"{timestamp}","sessionId":"session-t"}}"#,
            chain_uuid(uuid)
        )
    }

    /// One content block of a reply; the blocks of one reply share message.id and the final usage
    /// (the main session's way: written all at once when the whole reply ends)
    fn assistant_block(
        msg_id: &str,
        uuid: u8,
        parent: u8,
        block_index: u32,
        timestamp: &str,
    ) -> String {
        assistant_block_with(msg_id, uuid, parent, block_index, timestamp, 900, true)
    }

    /// The subagent's way is block by block: non-final blocks only carry the output tokens at the
    /// time, and no stop_reason
    fn assistant_block_with(
        msg_id: &str,
        uuid: u8,
        parent: u8,
        block_index: u32,
        timestamp: &str,
        output_tokens: u32,
        finished: bool,
    ) -> String {
        let stop_reason = if finished { "\"tool_use\"" } else { "null" };
        format!(
            r#"{{"parentUuid":"{}","type":"assistant","uuid":"{}","apiBlockIndex":{block_index},"message":{{"id":"{msg_id}","model":"claude-opus-4-8","usage":{{"input_tokens":10,"output_tokens":{output_tokens},"cache_read_input_tokens":0,"cache_creation_input_tokens":0}},"stop_reason":{stop_reason}}},"timestamp":"{timestamp}","sessionId":"session-t"}}"#,
            chain_uuid(parent),
            chain_uuid(uuid)
        )
    }

    /// The first block of the reply is a thinking block: it carries the `thinkingDurationMs`
    /// recorded by Claude Code
    fn thinking_block(
        msg_id: &str,
        uuid: u8,
        parent: u8,
        timestamp: &str,
        thinking_duration_ms: i64,
        finished: bool,
    ) -> String {
        let stop_reason = if finished { "\"tool_use\"" } else { "null" };
        format!(
            r#"{{"parentUuid":"{}","type":"assistant","uuid":"{}","message":{{"id":"{msg_id}","model":"claude-opus-4-8","content":[{{"type":"thinking","thinking":""}}],"usage":{{"input_tokens":10,"output_tokens":900,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}},"stop_reason":{stop_reason}}},"thinkingDurationMs":{thinking_duration_ms},"apiBlockIndex":0,"timestamp":"{timestamp}","sessionId":"session-t"}}"#,
            chain_uuid(parent),
            chain_uuid(uuid)
        )
    }

    fn first_token_of(db: &Database, msg_id: &str) -> Option<i64> {
        let conn = db.conn.lock().unwrap();
        conn.query_row(
            "SELECT first_token_ms FROM proxy_request_logs WHERE request_id = ?1",
            [format!("session:{msg_id}")],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn append_lines(file: &Path, lines: &[String]) {
        let mut content = fs::read(file).unwrap_or_default();
        content.extend_from_slice((lines.join("\n") + "\n").as_bytes());
        fs::write(file, &content).unwrap();
        bump_mtime(file);
    }

    /// (output tokens, total cost, duration)
    fn stored_row(db: &Database, msg_id: &str) -> Option<(i64, String, i64)> {
        let conn = db.conn.lock().unwrap();
        conn.query_row(
            "SELECT output_tokens, total_cost_usd, latency_ms FROM proxy_request_logs
             WHERE request_id = ?1",
            [format!("session:{msg_id}")],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .unwrap()
    }

    fn latency_of(db: &Database, msg_id: &str) -> i64 {
        let conn = db.conn.lock().unwrap();
        conn.query_row(
            "SELECT latency_ms FROM proxy_request_logs WHERE request_id = ?1",
            [format!("session:{msg_id}")],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn temp_session_file() -> (PathBuf, PathBuf) {
        let tmp = std::env::temp_dir().join(format!("cc-switch-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("session.jsonl");
        (tmp, file)
    }

    #[test]
    fn test_latency_spans_from_tool_result_to_last_block() -> Result<(), AppError> {
        let db = Database::memory()?;
        let (tmp, file) = temp_session_file();
        let lines = [
            // Start: tool result
            chain_line("user", 1, None, "2026-06-07T13:00:00.000Z"),
            chain_line("attachment", 2, Some(1), "2026-06-07T13:00:00.003Z"),
            // An attachment recorded after the reply had started, with a timestamp later than the
            // first block, must not be used as the start
            chain_line("attachment", 3, Some(2), "2026-06-07T13:00:05.001Z"),
            assistant_block("msg_t", 4, 3, 0, "2026-06-07T13:00:05.000Z"),
            assistant_block("msg_t", 5, 4, 1, "2026-06-07T13:00:07.000Z"),
            // Parallel tool calls: the previous tool's result is inserted between two blocks of
            // the same reply
            chain_line("user", 6, Some(5), "2026-06-07T13:00:08.000Z"),
            assistant_block("msg_t", 7, 6, 2, "2026-06-07T13:00:12.500Z"),
        ];
        fs::write(&file, lines.join("\n") + "\n").unwrap();

        let file_sync = sync_single_file(&db, &file, None)?;
        assert_eq!(file_sync.imported, 1);
        assert_eq!(latency_of(&db, "msg_t"), 12_500);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_first_token_is_derived_from_a_leading_thinking_block() -> Result<(), AppError> {
        let db = Database::memory()?;
        let (tmp, file) = temp_session_file();
        let lines = [
            // 3 seconds of thinking, written out at second 5: the first token is at second 2
            chain_line("user", 1, None, "2026-06-07T13:00:00.000Z"),
            thinking_block("msg_think", 2, 1, "2026-06-07T13:00:05.000Z", 3_000, true),
            assistant_block("msg_think", 3, 2, 1, "2026-06-07T13:00:09.000Z"),
            // The first block is a tool call: the block's timestamp is only the time it finished
            // writing, so the first token can't be derived
            chain_line("user", 4, Some(3), "2026-06-07T13:00:10.000Z"),
            assistant_block("msg_tool", 5, 4, 0, "2026-06-07T13:00:14.000Z"),
            // The thinking duration is longer than the whole stretch and the start doesn't match,
            // so discard
            chain_line("user", 6, Some(5), "2026-06-07T13:00:20.000Z"),
            thinking_block("msg_bad", 7, 6, "2026-06-07T13:00:22.000Z", 5_000, true),
        ];
        fs::write(&file, lines.join("\n") + "\n").unwrap();

        sync_single_file(&db, &file, None)?;
        assert_eq!(latency_of(&db, "msg_think"), 9_000);
        assert_eq!(first_token_of(&db, "msg_think"), Some(2_000));
        assert_eq!(latency_of(&db, "msg_tool"), 4_000);
        assert_eq!(first_token_of(&db, "msg_tool"), None);
        assert_eq!(latency_of(&db, "msg_bad"), 2_000);
        assert_eq!(first_token_of(&db, "msg_bad"), None);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_first_token_is_filled_in_when_a_partial_reply_completes() -> Result<(), AppError> {
        let db = Database::memory()?;
        let (tmp, file) = temp_session_file();
        // Subagent writes block by block: the sync lands after the first block, where there is no
        // stop_reason yet, so no timing estimate
        fs::write(
            &file,
            [
                chain_line("user", 1, None, "2026-06-07T13:00:00.000Z"),
                thinking_block("msg_sub", 2, 1, "2026-06-07T13:00:04.000Z", 2_500, false),
            ]
            .join("\n")
                + "\n",
        )
        .unwrap();
        sync_with_cursor(&db, &file)?;
        assert_eq!(first_token_of(&db, "msg_sub"), None);

        // The last block arrives: fill in duration and time to first token together (the first
        // token relies on the first block seen by looking back before the cursor)
        append_lines(
            &file,
            &[assistant_block_with(
                "msg_sub",
                3,
                2,
                1,
                "2026-06-07T13:00:08.000Z",
                900,
                true,
            )],
        );
        sync_with_cursor(&db, &file)?;
        assert_eq!(latency_of(&db, "msg_sub"), 8_000);
        assert_eq!(first_token_of(&db, "msg_sub"), Some(1_500));

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_latency_start_is_found_before_the_cursor() -> Result<(), AppError> {
        // The tool result is written to disk first and read by the previous sync round; the reply
        // is written as a whole only when it ends, and its start line is before the cursor
        let db = Database::memory()?;
        let (tmp, file) = temp_session_file();
        let before = [
            chain_line("user", 1, None, "2026-06-07T13:00:00.000Z"),
            chain_line("attachment", 2, Some(1), "2026-06-07T13:00:00.003Z"),
        ];
        fs::write(&file, before.join("\n") + "\n").unwrap();
        let first = sync_with_cursor(&db, &file)?;
        assert_eq!(first.imported, 0);

        let mut content = fs::read(&file).unwrap();
        content.extend_from_slice(
            format!(
                "{}\n",
                assistant_block("msg_t", 3, 2, 0, "2026-06-07T13:00:09.000Z")
            )
            .as_bytes(),
        );
        fs::write(&file, &content).unwrap();
        bump_mtime(&file);
        let second = sync_with_cursor(&db, &file)?;
        assert_eq!(second.imported, 1);
        assert_eq!(latency_of(&db, "msg_t"), 9_000);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_latency_is_not_estimated_without_a_reliable_start() -> Result<(), AppError> {
        let db = Database::memory()?;
        let (tmp, file) = temp_session_file();
        let lines = [
            chain_line("user", 1, None, "2026-06-07T13:00:00.000Z"),
            // The first block can't be seen: the earliest one that appears is block 2, and its
            // parent line is an inserted tool result
            assistant_block("msg_no_first", 2, 1, 2, "2026-06-07T13:00:09.000Z"),
            // The parent line isn't in the file
            assistant_block("msg_orphan", 3, 9, 0, "2026-06-07T13:00:20.000Z"),
            // The start and end are too close together to look like a real request
            chain_line("user", 4, None, "2026-06-07T13:01:00.000Z"),
            assistant_block("msg_instant", 5, 4, 0, "2026-06-07T13:01:00.020Z"),
        ];
        fs::write(&file, lines.join("\n") + "\n").unwrap();

        let file_sync = sync_single_file(&db, &file, None)?;
        assert_eq!(file_sync.imported, 3);
        assert_eq!(latency_of(&db, "msg_no_first"), 0);
        assert_eq!(latency_of(&db, "msg_orphan"), 0);
        assert_eq!(latency_of(&db, "msg_instant"), 0);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_partial_subagent_reply_is_completed_by_its_final_block() -> Result<(), AppError> {
        let first_block = [
            chain_line("user", 1, None, "2026-06-07T13:00:00.000Z"),
            // Block-by-block writing: when the first block hits disk, the output tokens are only
            // the first few
            assistant_block_with("msg_s", 2, 1, 0, "2026-06-07T13:00:02.000Z", 5, false),
        ];
        let final_block = [assistant_block_with(
            "msg_s",
            3,
            2,
            1,
            "2026-06-07T13:00:30.000Z",
            4_660,
            true,
        )];

        // The sync happens to land between two blocks
        let db = Database::memory()?;
        let (tmp, file) = temp_session_file();
        append_lines(&file, &first_block);
        assert_eq!(sync_with_cursor(&db, &file)?.imported, 1);
        assert_eq!(
            stored_row(&db, "msg_s").map(|row| (row.0, row.2)),
            Some((5, 0))
        );
        append_lines(&file, &final_block);
        let second = sync_with_cursor(&db, &file)?;
        assert_eq!((second.imported, second.skipped), (1, 0));

        // Control case: the whole reply is read within one sync round
        let whole_db = Database::memory()?;
        let (whole_tmp, whole_file) = temp_session_file();
        append_lines(&whole_file, &first_block);
        append_lines(&whole_file, &final_block);
        sync_with_cursor(&whole_db, &whole_file)?;

        let completed = stored_row(&db, "msg_s");
        assert_eq!(completed, stored_row(&whole_db, "msg_s"));
        assert_eq!(completed.map(|row| (row.0, row.2)), Some((4_660, 30_000)));

        // Syncing another round doesn't complete it again
        bump_mtime(&file);
        let third = sync_with_cursor(&db, &file)?;
        assert_eq!((third.imported, third.skipped), (0, 0));

        fs::remove_dir_all(&tmp).ok();
        fs::remove_dir_all(&whole_tmp).ok();
        Ok(())
    }

    #[test]
    fn test_latency_is_extended_when_later_blocks_arrive() -> Result<(), AppError> {
        // The main session's blocks all carry the final usage; when a sync reads in the middle of
        // one write, a shorter duration is computed from the first few blocks first, and must be
        // filled in when later blocks arrive
        let db = Database::memory()?;
        let (tmp, file) = temp_session_file();
        append_lines(
            &file,
            &[
                chain_line("user", 1, None, "2026-06-07T13:00:00.000Z"),
                assistant_block("msg_t", 2, 1, 0, "2026-06-07T13:00:05.000Z"),
            ],
        );
        sync_with_cursor(&db, &file)?;
        assert_eq!(latency_of(&db, "msg_t"), 5_000);

        append_lines(
            &file,
            &[
                chain_line("user", 3, Some(2), "2026-06-07T13:00:06.000Z"),
                assistant_block("msg_t", 4, 3, 1, "2026-06-07T13:00:12.500Z"),
            ],
        );
        let second = sync_with_cursor(&db, &file)?;
        assert_eq!(second.imported, 1);
        assert_eq!(latency_of(&db, "msg_t"), 12_500);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }

    #[test]
    fn test_completed_reply_matching_a_proxy_log_is_removed() -> Result<(), AppError> {
        let db = Database::memory()?;
        let (tmp, file) = temp_session_file();
        append_lines(
            &file,
            &[
                chain_line("user", 1, None, "2026-06-07T13:00:00.000Z"),
                assistant_block_with("msg_p", 2, 1, 0, "2026-06-07T13:00:02.000Z", 5, false),
            ],
        );
        // The intermediate values don't match the routing service's row, so it was saved first
        sync_with_cursor(&db, &file)?;
        assert!(stored_row(&db, "msg_p").is_some());

        // After the request ends, the routing service records the same request
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    total_cost_usd, latency_ms, status_code, created_at, data_source
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                rusqlite::params![
                    "proxy-id",
                    "p1",
                    "claude",
                    "claude-opus-4-8",
                    "claude-opus-4-8",
                    10,
                    4_660,
                    0,
                    0,
                    "0.10",
                    30_000,
                    200,
                    parse_timestamp_millis("2026-06-07T13:00:30.000Z").unwrap() / 1000,
                    "proxy"
                ],
            )?;
        }
        append_lines(
            &file,
            &[assistant_block_with(
                "msg_p",
                3,
                2,
                1,
                "2026-06-07T13:00:30.000Z",
                4_660,
                true,
            )],
        );
        sync_with_cursor(&db, &file)?;

        assert_eq!(stored_row(&db, "msg_p"), None);
        let conn = lock_conn!(db.conn);
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM proxy_request_logs", [], |row| {
            row.get(0)
        })?;
        assert_eq!(count, 1);
        drop(conn);

        fs::remove_dir_all(&tmp).ok();
        Ok(())
    }
}

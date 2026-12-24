//! Grok Build (Grok CLI) session usage tracking
//!
//! Extracts usage from the `turn_completed` events in
//! `~/.grok/{sessions,archived_sessions}/<enc-cwd>/<session-id>/updates.jsonl` and writes it into
//! proxy_request_logs, providing usage statistics for the official OAuth direct state (no proxy
//! data).
//!
//! ## Data flow
//! ```text
//! updates.jsonl (per-turn turn_completed) → settle window / takeover guard → cost calculation →
//! proxy_request_logs
//! ```
//!
//! ## Event rules (doubly confirmed on 2026-07-23 by a single-process two-prompt measurement +
//! reverse engineering of the CLI binary)
//! - The usage of a `sessionUpdate == "turn_completed"` event is the [independent total of that
//!   one user prompt turn]: accumulated across inference loops within the turn
//!   (`modelCalls`/`numTurns` = number of loops this turn), starting from zero for the next turn.
//!   It is [not] a process or session cumulative: the process cumulative goes through a separate
//!   channel inside the CLI (`GetSessionUsage`, "since start or last resume") and is not written
//!   to updates.jsonl. 🔴 Don't change back to adjacent event differencing: that treats each
//!   turn's total as a cumulative snapshot, records the second turn as the difference of two turns
//!   and causes massive undercounting (it happened once, disproven by a single-process two-prompt
//!   measurement).
//! - Recording each event at face value is the correct per-turn record; two turns with identical
//!   values = two real usages, and both are recorded as usual.
//! - `reasoningTokens` ⊂ `outputTokens` (totalTokens = input + output, and reverse deriving from
//!   costUsdTicks shows output doesn't add reasoning again), so it doesn't take part in billing.
//! - `costUsdTicks` (1 tick = 1e-10 USD) is the exact cost of this turn as reported by the CLI; 6
//!   measured samples match the local pricing grok-4.5-build 2/6/0.30 to the cent. **When
//!   self-reported and complete, total_cost follows the self-reported value** (backfill only fills
//!   rows with total<=0 and doesn't correct wrong prices, so there is no repair path after
//!   recording, and the local price can't be bet on during a pricing drift window); local pricing
//!   handles the itemized costs and drift alerts. `costIsPartial` marks the self-report as a lower
//!   bound: with a local price, fall back to a full local recomputation and suppress the drift
//!   alert; only without a price is the lower bound recorded (itemized as 0).
//! - Fingerprint dedup isn't used to prevent double counting in takeover state: in takeover state
//!   the CLI still writes updates.jsonl, but turn events are aggregated values (summed over
//!   several loops), structurally unequal to the proxy's per-request rows. Instead use "settle
//!   window + takeover activity time window guard": only import events old enough (by then the
//!   takeover-state proxy rows must have been saved), and before inserting query whether there are
//!   rows recorded directly by the proxy near the event time (see
//!   `has_recent_grokbuild_proxy_activity`).

use crate::database::{lock_conn, Database};
use crate::error::AppError;
use crate::proxy::usage::calculator::CostCalculator;
use crate::proxy::usage::parser::TokenUsage;
use crate::services::session_usage::{
    metadata_modified_nanos, update_sync_state, SessionSyncResult,
};
use crate::services::sql_helpers::INPUT_TOKEN_SEMANTICS_TOTAL;
use crate::services::usage_stats::{
    find_model_pricing, has_recent_grokbuild_proxy_activity, SESSION_PROXY_DEDUP_WINDOW_SECONDS,
};
use rust_decimal::Decimal;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Event settle window: only import events earlier than "now − window".
///
/// In takeover state the CLI still writes updates.jsonl while the proxy already records the same
/// requests one by one; proxy rows and session events are produced almost simultaneously, and if
/// the import ran before the proxy rows were saved, the takeover guard would find no proxy row and
/// let it through, leaving a permanent double count. Letting events "settle" before importing
/// means the guard query necessarily sees the saved proxy rows, eliminating the race at the
/// source. The price: official-state usage reaches the screen at most about one window + one
/// background sync cycle (60s) late.
///
/// The window only needs to cover the few seconds by which "the proxy row is saved later than
/// turn_completed is written": the proxy row of each request in this turn is written when its
/// response ends, and turn_completed is only written after the last request ends. 🔴 Don't bind it
/// again to the same constant as the guard's ±`SESSION_PROXY_DEDUP_WINDOW_SECONDS`: the two have
/// different semantics, and binding them once delayed official-state usage by over 10 minutes for
/// nothing.
const SETTLE_WINDOW_SECONDS: i64 = 60;

// A proxy row saved during settling is at most one settle window later than the event, and must
// still fall within the guard window.
const _: () = assert!(SETTLE_WINDOW_SECONDS < SESSION_PROXY_DEDUP_WINDOW_SECONDS);

/// This turn's usage for a single model (extracted from `modelUsage` or the top-level usage, both
/// per-turn)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct GrokCounters {
    input: u64,
    output: u64,
    cached: u64,
    api_ms: u64,
    model_calls: u64,
    /// This turn's cost as self-reported by the CLI, 1 tick = 1e-10 USD; 0 = not provided by the
    /// upstream
    cost_ticks: u64,
    /// The upstream marks cost_ticks as only a partial cost (`costIsPartial`): it is then a lower
    /// bound
    cost_partial: bool,
}

impl GrokCounters {
    fn is_zero(&self) -> bool {
        self.input == 0 && self.output == 0 && self.cached == 0
    }

    fn reported_cost_usd(&self) -> Option<Decimal> {
        (self.cost_ticks > 0)
            .then(|| Decimal::from(self.cost_ticks) / Decimal::from(10_000_000_000u64))
    }
}

/// One `turn_completed` usage event
#[derive(Debug)]
struct GrokUsageEvent {
    created_at: i64,
    prompt_id: String,
    /// Event-level `costIsPartial` (the position observed on the top-level usage; applies to all
    /// models of this event)
    cost_is_partial: bool,
    per_model: Vec<(String, GrokCounters)>,
}

/// Sync Grok Build usage data (from the updates.jsonl session logs)
pub fn sync_grokbuild_usage(db: &Database) -> Result<SessionSyncResult, AppError> {
    let files = collect_grok_updates_files();

    let mut result = SessionSyncResult {
        files_scanned: files.len() as u32,
        ..Default::default()
    };

    let cursors = crate::services::session_usage::load_sync_cursors(db)?;

    for file_path in &files {
        match sync_single_grok_file(db, file_path, &cursors) {
            Ok(file_result) => result.merge(file_result),
            Err(e) => {
                let msg = format!("Grok Build 会话文件解析失败 {}: {e}", file_path.display());
                log::warn!("[GROK-SYNC] {msg}");
                result.errors.push(msg);
            }
        }
    }

    if result.imported > 0 {
        log::info!(
            "[GROK-SYNC] 同步完成: 导入 {} 条, 跳过 {} 条, 扫描 {} 个文件, 延后 {} 个文件",
            result.imported,
            result.skipped,
            result.files_scanned,
            result.deferred_files
        );
    }

    Ok(result)
}

/// Collect updates.jsonl of all Grok sessions (including archived sessions, same roots as the
/// session browser)
fn collect_grok_updates_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for root in crate::session_manager::providers::grokbuild::session_roots() {
        collect_files_named(&root, "updates.jsonl", &mut files, 0);
    }
    files
}

/// Read limit for a single updates.jsonl file (50 MiB). A single JSONL event line is usually a few
/// KiB, and a normal active session wouldn't reach this magnitude in months; anything beyond is
/// treated as an abnormal/malicious file and skipped.
const MAX_GROK_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Maximum directory depth when recursively collecting session logs, to prevent a stack overflow
/// from symlink loops.
const MAX_COLLECT_DEPTH: usize = 16;

/// Recursively collect files with the given name under a directory (tolerates layout depth
/// changes, matching the session browser)
fn collect_files_named(root: &Path, name: &str, files: &mut Vec<PathBuf>, depth: usize) {
    if depth > MAX_COLLECT_DEPTH {
        log::warn!(
            "Grok session directory traversal exceeded max depth {} at {}",
            MAX_COLLECT_DEPTH,
            root.display()
        );
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // `entry.metadata()` doesn't follow symlinks (unlike `path.is_dir()`), and based on this
        // **every symlink is skipped unconditionally**: directory symlinks aren't recursed into
        // (avoiding loops), and file symlinks aren't collected either. A file of the same name
        // pointing outside the sessions root through a symlink would get content the user didn't
        // expect read as a session log. The price: users who made the whole sessions directory a
        // symlink won't get data synced, so the skip must be logged, to help troubleshoot "usage
        // data silently missing".
        let metadata = entry.metadata();
        if metadata.as_ref().map(|m| m.is_symlink()).unwrap_or(false) {
            log::info!("[GROK-SYNC] 跳过符号链接（不跟随）: {}", path.display());
            continue;
        }
        let is_dir = metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        if is_dir {
            collect_files_named(&path, name, files, depth + 1);
        } else if path.file_name().and_then(|n| n.to_str()) == Some(name) {
            files.push(path);
        }
    }
}

/// Sync a single updates.jsonl file. The cursor comes from the caller's batch prefetch.
fn sync_single_grok_file(
    db: &Database,
    file_path: &Path,
    cursors: &std::collections::HashMap<String, crate::services::session_usage::SyncCursor>,
) -> Result<SessionSyncResult, AppError> {
    let file_path_str = file_path.to_string_lossy().to_string();

    let metadata = fs::metadata(file_path)
        .map_err(|e| AppError::Config(format!("无法读取文件元数据: {e}")))?;
    let file_modified = metadata_modified_nanos(&metadata);

    // Skip abnormally large files directly, to avoid exhausting memory by reading them all at
    // once.
    if metadata.len() > MAX_GROK_FILE_BYTES {
        log::warn!(
            "Grok session log too large ({} bytes), skipping: {}",
            metadata.len(),
            file_path.display()
        );
        return Ok(SessionSyncResult::default());
    }

    let last_modified = cursors.get(&file_path_str).map_or(0, |c| c.last_modified);
    if file_modified <= last_modified {
        return Ok(SessionSyncResult::default());
    }

    // When the file changes, reread it in full: idempotent UPSERT makes rereading harmless, and
    // events delayed by the settle window already rely on the next round's reread to be filled
    // in. Events are now independent per-turn values, so switching to incremental reads by offset
    // is feasible for correctness (no dependency on a differencing baseline), but would require
    // handling offset rollback for delayed events separately; the benefit (saving one O(N) parse
    // per cycle for active sessions) isn't worth that complexity for now.
    let content = fs::read_to_string(file_path)
        .map_err(|e| AppError::Config(format!("无法读取文件: {e}")))?;
    let events = parse_grok_usage_events(&content);

    // Session ID = session directory name (matches info.id of summary.json). request_id
    // uniqueness rests on that UUIDv7 being globally unique: archived/active copies with the same
    // ID converge through idempotent UPSERT (intentional), and ID collisions across different
    // <enc-cwd> are considered impossible.
    let session_id = file_path
        .parent()
        .and_then(|dir| dir.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();

    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut result = SessionSyncResult::default();
    let mut deferred = false;

    for (idx, event) in events.iter().enumerate() {
        // Settle window: events are time-monotonic in append order, so stop at the first
        // unsettled event, and later events wait with it for the next round (keeping the simple
        // invariant "a file prefix has been imported"). Known limitation: a future timestamp
        // (clock set wrong) keeps delaying that file and rescanning it entirely, self-healing
        // once the wall clock passes event time + window; rereading active sessions in full every
        // cycle is a design cost.
        if now.saturating_sub(event.created_at) < SETTLE_WINDOW_SECONDS {
            deferred = true;
            break;
        }

        // The takeover guard decides once by event time, and all model rows of an event go or
        // stay together; tokens skipped by the guard have already been recorded by proxy rows, so
        // skipping is final (sync state advances as usual). Known limitation: the guard has no
        // session dimension, see the comment in usage_stats.rs.
        let takeover_active = {
            let conn = lock_conn!(db.conn);
            has_recent_grokbuild_proxy_activity(&conn, event.created_at)?
        };

        for (model, turn) in &event.per_model {
            if turn.is_zero() {
                continue;
            }
            if takeover_active {
                // Count towards skipped (matching the semantics of gemini's fingerprint dedup
                // skips: not recorded, the proxy row is authoritative). Don't switch to
                // suspected_duplicates: codex's semantics for it are the opposite (recorded,
                // pending review), and merge() would sum the two meanings directly.
                result.skipped += 1;
                continue;
            }

            // The idempotency key is anchored to a stable upstream ID (prompt_id is a UUID unique
            // per turn), without the in-file sequence number: when an updates.jsonl prefix is
            // rewritten (such as rewind truncation) and event numbers move forward, surviving
            // turns still hit their original rows and aren't double counted; rows of removed
            // turns are kept: rewind doesn't refund consumed tokens, so keeping them is correct
            // accounting. If the upstream wrote several turn_completed for the same prompt_id
            // (not observed), UPSERT takes the later one, erring towards undercounting rather
            // than double counting. When prompt_id is missing, fall back to "idx{N}" (a UUID-form
            // prompt_id can't collide with it).
            let turn_key = if event.prompt_id.is_empty() {
                format!("idx{idx}")
            } else {
                event.prompt_id.clone()
            };
            let request_id = format!("grok_session:{session_id}:{turn_key}:{model}");
            match insert_grok_session_entry(
                db,
                &request_id,
                turn,
                event.cost_is_partial || turn.cost_partial,
                model,
                &session_id,
                event.created_at,
            ) {
                Ok(true) => result.imported += 1,
                Ok(false) => result.skipped += 1,
                Err(e) => {
                    log::warn!("[GROK-SYNC] 插入失败 ({request_id}): {e}");
                    result.skipped += 1;
                }
            }
        }
    }

    if deferred {
        // Don't save the sync state: the next round rereads the whole file and fills in the
        // events once they have settled.
        result.deferred_files += 1;
    } else {
        update_sync_state(db, &file_path_str, file_modified, events.len() as i64)?;
    }

    Ok(result)
}

/// Parse all per-turn usage events from the updates.jsonl content (keeping file order)
fn parse_grok_usage_events(content: &str) -> Vec<GrokUsageEvent> {
    let mut events = Vec::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if record.get("method").and_then(|v| v.as_str()) != Some("_x.ai/session/update") {
            continue;
        }
        let update = record.get("params").and_then(|p| p.get("update"));
        // Only accept turn_completed (measured, all events carrying usage are of this kind; the
        // discriminator field is sessionUpdate, serde internally-tagged). When the field is
        // missing, let it through for backward compatibility, but events explicitly marked as
        // another type aren't imported even with usage: if a mid-turn snapshot coexisted with the
        // end-of-turn event, importing both would double count.
        let kind = update
            .and_then(|u| u.get("sessionUpdate"))
            .and_then(|v| v.as_str());
        if kind.is_some() && kind != Some("turn_completed") {
            continue;
        }
        let Some(usage) = update
            .and_then(|u| u.get("usage"))
            .filter(|u| u.is_object())
        else {
            continue;
        };
        // Both the settle window and the takeover guard depend on the event time; events without
        // a timestamp can't be imported safely.
        let Some(created_at) = parse_event_timestamp(record.get("timestamp")) else {
            continue;
        };

        let prompt_id = update
            .and_then(|u| u.get("prompt_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let mut per_model: Vec<(String, GrokCounters)> = usage
            .get("modelUsage")
            .and_then(|m| m.as_object())
            .map(|map| {
                map.iter()
                    .map(|(model, counters)| (model.clone(), parse_grok_counters(counters)))
                    .collect()
            })
            .unwrap_or_default();
        if per_model.is_empty() {
            // When modelUsage is missing, fall back to the top-level per-turn values; the model
            // name is unknown and left to the price lookup layer as a fallback.
            per_model.push(("unknown".to_string(), parse_grok_counters(usage)));
        }
        // modelUsage is a JSON object and iteration order isn't guaranteed stable; sorting
        // guarantees the insert order and logs are deterministic across repeated rescans.
        per_model.sort_by(|a, b| a.0.cmp(&b.0));

        events.push(GrokUsageEvent {
            created_at,
            prompt_id,
            cost_is_partial: usage
                .get("costIsPartial")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            per_model,
        });
    }

    events
}

fn parse_grok_counters(value: &serde_json::Value) -> GrokCounters {
    let get = |key: &str| value.get(key).and_then(|v| v.as_u64()).unwrap_or(0);
    GrokCounters {
        input: get("inputTokens"),
        output: get("outputTokens"),
        cached: get("cachedReadTokens"),
        api_ms: get("apiDurationMs"),
        model_calls: get("modelCalls"),
        cost_ticks: get("costUsdTicks"),
        cost_partial: value
            .get("costIsPartial")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    }
}

/// The top-level `timestamp` of updates.jsonl is measured to be numeric epoch seconds (not to be
/// confused with the RFC3339 string in summary.json); the string form is only a defensive
/// fallback.
fn parse_event_timestamp(value: Option<&serde_json::Value>) -> Option<i64> {
    let value = value?;
    if let Some(n) = value.as_i64() {
        // Guard against a future millisecond form: above 1e11 is treated as milliseconds
        return Some(if n > 100_000_000_000 { n / 1000 } else { n });
    }
    value
        .as_str()
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .map(|dt| dt.timestamp())
}

/// Insert a single Grok session record into proxy_request_logs
fn insert_grok_session_entry(
    db: &Database,
    request_id: &str,
    turn: &GrokCounters,
    cost_is_partial: bool,
    model: &str,
    session_id: &str,
    created_at: i64,
) -> Result<bool, AppError> {
    let conn = lock_conn!(db.conn);

    let clamp = |v: u64| v.min(u32::MAX as u64) as u32;
    let usage = TokenUsage {
        input_tokens: clamp(turn.input),
        output_tokens: clamp(turn.output),
        cache_read_tokens: clamp(turn.cached),
        cache_creation_tokens: 0,
        cache_creation_1h_tokens: 0,
        model: Some(model.to_string()),
        message_id: None,
    };

    let pricing = find_model_pricing(&conn, model);
    let multiplier = Decimal::from(1);
    let reported = turn.reported_cost_usd();
    // Only emit after a successful insert (changed), to avoid repeated log spam on rescans
    let mut deferred_warn: Option<String> = None;

    // Priority for total_cost (🔴 the backfill mechanism only fills rows with total<=0 and never
    // corrects existing positive values, see backfill_missing_usage_costs; this importer's UPSERT
    // also doesn't update just because cost changes, so it must be right at recording time, with
    // no repair path afterwards):
    // 1. Self-reported and complete → follow the self-report (upstream ground truth, accurate
    //    even during a pricing drift window; local pricing handles itemization and drift alerts,
    //    and during drift the itemization and total may be temporarily inconsistent);
    // 2. Incomplete self-report (costIsPartial) → with a local price, recompute fully locally
    //    (token counts are complete) and suppress the drift alert, which is meaningless then;
    //    without a price still use the self-reported lower bound (better than recording 0);
    // 3. No self-report → recompute locally; only when completely unpriced record the whole turn
    //    as 0.
    let (input_cost, output_cost, cache_read_cost, cache_creation_cost, total_cost) = match pricing
    {
        Some(p) => {
            let cost = CostCalculator::calculate_for_app("grokbuild", &usage, &p, multiplier);
            let total = match reported {
                Some(reported) if !cost_is_partial => {
                    // A deviation over 1% (lower bound 1e-6 for tiny amounts) means local pricing
                    // drift: the earliest observable signal when xAI reprices, a reminder to
                    // update seed/repair.
                    let tolerance = (reported * Decimal::new(1, 2)).max(Decimal::new(1, 6));
                    if (cost.total_cost - reported).abs() > tolerance {
                        deferred_warn = Some(format!(
                            "本地定价与 CLI 自报成本偏差超阈值，total 已以自报为准，请更新本地定价: model={model} local={} reported={reported} request_id={request_id}",
                            cost.total_cost
                        ));
                    }
                    reported
                }
                _ => cost.total_cost,
            };
            (
                cost.input_cost.to_string(),
                cost.output_cost.to_string(),
                cost.cache_read_cost.to_string(),
                cost.cache_creation_cost.to_string(),
                total.to_string(),
            )
        }
        None => {
            // An unseeded new alias: tokens are recorded as usual; with a self-reported cost use
            // it directly (itemized as 0), and only when completely unpriced record the whole
            // turn as 0. xAI internal aliases change periodically (grok-4.5-build is a
            // precedent), and both cases must leave traces for troubleshooting.
            let total = match reported {
                Some(reported) => {
                    if model != "unknown" {
                        let partial_note = if cost_is_partial {
                            "（上游标记为部分费用，实际为下界）"
                        } else {
                            ""
                        };
                        deferred_warn = Some(format!(
                            "模型定价未找到，采用 CLI 自报成本入账{partial_note}: model={model} total={reported} request_id={request_id}"
                        ));
                    }
                    reported.to_string()
                }
                None => {
                    if model != "unknown" {
                        deferred_warn = Some(format!(
                            "模型定价未找到且无自报成本，成本记 0: model={model} request_id={request_id}"
                        ));
                    }
                    "0".to_string()
                }
            };
            (
                "0".to_string(),
                "0".to_string(),
                "0".to_string(),
                "0".to_string(),
                total,
            )
        }
    };

    // UPSERT: rescans are idempotent; after the parsing rules are fixed, rescans update existing
    // rows (token/cost/latency; created_at keeps the first inserted value, to avoid rows drifting
    // across the settle window and rollup boundaries). The data_source guard in WHERE is defense
    // in depth: the request_id prefix namespaces are already isolated, and if it ever collided
    // with a row not from this importer, it must never rewrite it. input_token_semantics is
    // explicitly written as TOTAL: xAI's inputTokens includes cache read, keeping the same
    // semantics as the grokbuild rows of the proxy path (logger); don't rely on the column
    // default.
    conn.execute(
        "INSERT INTO proxy_request_logs (
            request_id, provider_id, app_type, model, request_model,
            input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
            input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd, total_cost_usd,
            latency_ms, first_token_ms, status_code, error_message, session_id,
            provider_type, is_streaming, cost_multiplier, created_at, data_source,
            input_token_semantics
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
        ON CONFLICT(request_id) DO UPDATE SET
            model = excluded.model,
            input_tokens = excluded.input_tokens,
            output_tokens = excluded.output_tokens,
            cache_read_tokens = excluded.cache_read_tokens,
            input_cost_usd = excluded.input_cost_usd,
            output_cost_usd = excluded.output_cost_usd,
            cache_read_cost_usd = excluded.cache_read_cost_usd,
            cache_creation_cost_usd = excluded.cache_creation_cost_usd,
            total_cost_usd = excluded.total_cost_usd,
            latency_ms = excluded.latency_ms
        WHERE data_source = 'grok_session'
          AND (input_tokens != excluded.input_tokens
           OR output_tokens != excluded.output_tokens
           OR cache_read_tokens != excluded.cache_read_tokens
           OR latency_ms != excluded.latency_ms
           OR model != excluded.model)",
        rusqlite::params![
            request_id,
            "_grok_session",     // provider_id
            "grokbuild",         // app_type
            model,
            model,               // request_model = model
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            0i64,                // cache_creation_tokens
            input_cost,
            output_cost,
            cache_read_cost,
            cache_creation_cost,
            total_cost,
            turn.api_ms.min(i64::MAX as u64) as i64, // latency_ms (this turn's API duration)
            Option::<i64>::None, // first_token_ms
            200i64,              // status_code
            Option::<String>::None, // error_message
            session_id,
            Some("grok_session"), // provider_type
            1i64,                // is_streaming
            "1.0",               // cost_multiplier
            created_at,
            "grok_session",      // data_source
            INPUT_TOKEN_SEMANTICS_TOTAL,
        ],
    )
    .map_err(|e| AppError::Database(format!("插入 Grok Build 会话日志失败: {e}")))?;

    // changes() > 0 means newly inserted or updated, == 0 means the values are identical (no
    // actual change)
    let changed = conn.changes() > 0;
    if changed {
        if let Some(msg) = deferred_warn {
            log::warn!("[GROK-SYNC] {msg}");
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::session_usage::get_sync_state;
    use std::io::Write;
    use tempfile::tempdir;

    /// A fixed reference time earlier than the settle window (2023-11-14T22:13:20Z)
    const OLD_EPOCH: i64 = 1_700_000_000;

    fn epoch_to_rfc3339(epoch: i64) -> String {
        chrono::DateTime::from_timestamp(epoch, 0)
            .expect("valid epoch")
            .to_rfc3339()
    }

    /// The top-level timestamp uses the real numeric epoch seconds format (for the RFC3339
    /// fallback see the parses test)
    fn usage_event_line(epoch: i64, prompt_id: &str, model_usage: &str) -> String {
        format!(
            r#"{{"timestamp":{epoch},"method":"_x.ai/session/update","params":{{"update":{{"sessionUpdate":"turn_completed","prompt_id":"{prompt_id}","stop_reason":"end_turn","usage":{{"modelUsage":{{{model_usage}}}}}}}}}}}"#
        )
    }

    /// Variant with the event-level costIsPartial flag
    fn usage_event_line_partial(epoch: i64, prompt_id: &str, model_usage: &str) -> String {
        format!(
            r#"{{"timestamp":{epoch},"method":"_x.ai/session/update","params":{{"update":{{"sessionUpdate":"turn_completed","prompt_id":"{prompt_id}","stop_reason":"end_turn","usage":{{"costIsPartial":true,"modelUsage":{{{model_usage}}}}}}}}}}}"#
        )
    }

    fn model_counters(model: &str, input: u64, output: u64, cached: u64, calls: u64) -> String {
        model_counters_with_ticks(model, input, output, cached, calls, 0)
    }

    fn model_counters_with_ticks(
        model: &str,
        input: u64,
        output: u64,
        cached: u64,
        calls: u64,
        ticks: u64,
    ) -> String {
        format!(
            r#""{model}":{{"inputTokens":{input},"outputTokens":{output},"cachedReadTokens":{cached},"reasoningTokens":0,"modelCalls":{calls},"apiDurationMs":1000,"costUsdTicks":{ticks}}}"#
        )
    }

    fn write_session_file(dir: &Path, session_id: &str, lines: &[String]) -> PathBuf {
        let session_dir = dir.join("sessions").join("enc-project").join(session_id);
        std::fs::create_dir_all(&session_dir).expect("create session dir");
        let path = session_dir.join("updates.jsonl");
        let mut file = std::fs::File::create(&path).expect("create updates.jsonl");
        for line in lines {
            writeln!(file, "{line}").expect("write line");
        }
        path
    }

    /// (request_id, input, output, cache_read, input_token_semantics)
    type GrokSessionRow = (String, u32, u32, u32, i64);

    fn query_rows(db: &Database) -> Result<Vec<GrokSessionRow>, AppError> {
        let conn = lock_conn!(db.conn);
        let mut stmt = conn
            .prepare(
                "SELECT request_id, input_tokens, output_tokens, cache_read_tokens, input_token_semantics
                 FROM proxy_request_logs WHERE data_source = 'grok_session' ORDER BY request_id",
            )
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .expect("query")
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    fn query_costs(db: &Database) -> Result<Vec<(String, String)>, AppError> {
        let conn = lock_conn!(db.conn);
        let mut stmt = conn
            .prepare(
                "SELECT request_id, total_cost_usd FROM proxy_request_logs
                 WHERE data_source = 'grok_session' ORDER BY created_at, request_id",
            )
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query")
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    #[test]
    fn parses_turn_completed_and_ignores_noise_and_other_kinds() {
        let content = concat!(
            "{\"timestamp\":\"2026-07-20T13:26:10Z\",\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{}}}}\n",
            "not json at all\n",
            // Explicitly marked as not turn_completed but carrying usage: guards against mid-turn
            // snapshot double counting, must not be imported
            "{\"timestamp\":\"2026-07-20T13:26:20Z\",\"method\":\"_x.ai/session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"usage_snapshot\",\"prompt_id\":\"px\",\"usage\":{\"inputTokens\":9999,\"outputTokens\":9,\"cachedReadTokens\":0}}}}\n",
            "{\"timestamp\":\"2026-07-20T13:26:24Z\",\"method\":\"_x.ai/session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"turn_completed\",\"prompt_id\":\"p1\",\"usage\":{\"inputTokens\":16632,\"outputTokens\":104,\"cachedReadTokens\":0,\"modelUsage\":{\"grok-4.5-build\":{\"inputTokens\":16632,\"outputTokens\":104,\"cachedReadTokens\":0,\"apiDurationMs\":5342,\"costUsdTicks\":338880000}}}}}}\n",
        );
        let events = parse_grok_usage_events(content);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt_id, "p1");
        assert_eq!(events[0].per_model.len(), 1);
        assert_eq!(events[0].per_model[0].0, "grok-4.5-build");
        assert_eq!(
            events[0].per_model[0].1,
            GrokCounters {
                input: 16632,
                output: 104,
                cached: 0,
                api_ms: 5342,
                model_calls: 0,
                cost_ticks: 338_880_000,
                cost_partial: false,
            }
        );
    }

    #[test]
    fn missing_model_usage_falls_back_to_top_level_counters() {
        // Also covers: letting it through for backward compatibility when the sessionUpdate field
        // is missing
        let line = format!(
            r#"{{"timestamp":"{}","method":"_x.ai/session/update","params":{{"update":{{"prompt_id":"p1","usage":{{"inputTokens":100,"outputTokens":10,"cachedReadTokens":5}}}}}}}}"#,
            epoch_to_rfc3339(OLD_EPOCH)
        );
        let events = parse_grok_usage_events(&line);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].per_model[0].0, "unknown");
        assert_eq!(events[0].per_model[0].1.input, 100);
    }

    #[test]
    fn two_turns_import_at_face_value_matching_reported_ticks() -> Result<(), AppError> {
        use std::str::FromStr;
        // Original values measured on 2026-07-23 with a single process and two prompts:
        // turn_completed is an independent per-turn total. If adjacent differencing were wrongly
        // used, the second turn would be recorded as the fake increment 53/28/6144 (it happened
        // once). Each turn's ticks also pin down the per-turn rule and the 2/6/0.30 pricing:
        //   turn 1 (17294-11136)×2 + 11136×0.30 + 28×6 = 15824.8 µUSD = 158248000 ticks turn 2
        //   (17347-17280)×2 + 17280×0.30 + 56×6 =  5654.0 µUSD =  56540000 ticks
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![
            usage_event_line(
                OLD_EPOCH,
                "p1",
                &model_counters_with_ticks("grok-4.5-build", 17294, 28, 11136, 1, 158_248_000),
            ),
            usage_event_line(
                OLD_EPOCH + 60,
                "p2",
                &model_counters_with_ticks("grok-4.5-build", 17347, 56, 17280, 1, 56_540_000),
            ),
        ];
        let path = write_session_file(temp.path(), "sess-two-turns", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 2);
        assert_eq!(result.deferred_files, 0);

        let rows = query_rows(&db)?;
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].1, rows[0].2, rows[0].3), (17294, 28, 11136));
        assert_eq!((rows[1].1, rows[1].2, rows[1].3), (17347, 56, 17280));
        // The semantics column is explicitly TOTAL, consistent with the proxy path
        assert!(rows.iter().all(|r| r.4 == INPUT_TOKEN_SEMANTICS_TOTAL));

        // The local pricing recomputation must match the CLI's self-reported ticks exactly (the
        // drift alert stays silent within this threshold)
        let costs = query_costs(&db)?;
        let expected1 = Decimal::from(158_248_000u64) / Decimal::from(10_000_000_000u64);
        let expected2 = Decimal::from(56_540_000u64) / Decimal::from(10_000_000_000u64);
        assert_eq!(Decimal::from_str(&costs[0].1).expect("decimal"), expected1);
        assert_eq!(Decimal::from_str(&costs[1].1).expect("decimal"), expected2);
        Ok(())
    }

    #[test]
    fn second_turn_with_smaller_counters_imports_at_face_value() -> Result<(), AppError> {
        // Original values measured across processes on 2026-07-23 (process A single turn
        // 27386/74/15360, the single turn of the --resume process B 13793/21/13696). Under the
        // per-turn rule "the second turn being smaller" is normal, regardless of whether it is
        // cross-process, and everything is recorded at face value.
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![
            usage_event_line(
                OLD_EPOCH,
                "p1",
                &model_counters("grok-4.5-build", 27386, 74, 15360, 2),
            ),
            usage_event_line(
                OLD_EPOCH + 15,
                "p2",
                &model_counters("grok-4.5-build", 13793, 21, 13696, 1),
            ),
        ];
        let path = write_session_file(temp.path(), "sess-resume", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 2);

        let rows = query_rows(&db)?;
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].1, rows[0].2, rows[0].3), (27386, 74, 15360));
        assert_eq!((rows[1].1, rows[1].2, rows[1].3), (13793, 21, 13696));
        Ok(())
    }

    #[test]
    fn identical_turns_both_import() -> Result<(), AppError> {
        // Regression (per-turn rule): two turns with identical values = two real usages, and both
        // must be recorded. Differencing would skip the second turn entirely as a zero increment,
        // which is exactly the disproven old behavior.
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![
            usage_event_line(
                OLD_EPOCH,
                "p1",
                &model_counters("grok-4.5-build", 100, 10, 0, 1),
            ),
            usage_event_line(
                OLD_EPOCH + 60,
                "p2",
                &model_counters("grok-4.5-build", 100, 10, 0, 1),
            ),
        ];
        let path = write_session_file(temp.path(), "sess-identical", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 2, "相同数值的两轮都是真实用量");
        assert_eq!(query_rows(&db)?.len(), 2);
        Ok(())
    }

    #[test]
    fn multi_model_event_produces_row_per_model() -> Result<(), AppError> {
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let both = format!(
            "{},{}",
            model_counters("grok-4.5-build", 100, 10, 0, 1),
            model_counters("grok-4.3", 30, 3, 0, 1)
        );
        let lines = vec![usage_event_line(OLD_EPOCH, "p1", &both)];
        let path = write_session_file(temp.path(), "sess-multi", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 2);
        let rows = query_rows(&db)?;
        assert!(rows[0].0.ends_with(":grok-4.3"));
        assert!(rows[1].0.ends_with(":grok-4.5-build"));
        Ok(())
    }

    #[test]
    fn settle_window_defers_recent_events_without_recording_sync_state() -> Result<(), AppError> {
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("now")
            .as_secs() as i64;
        let lines = vec![
            usage_event_line(
                OLD_EPOCH,
                "p1",
                &model_counters("grok-4.5-build", 100, 10, 0, 1),
            ),
            // A new unsettled event: deferred this round, and the sync state isn't saved so the
            // next round rereads it
            usage_event_line(now, "p2", &model_counters("grok-4.5-build", 250, 30, 0, 1)),
        ];
        let path = write_session_file(temp.path(), "sess-settle", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 1);
        assert_eq!(result.deferred_files, 1);
        assert_eq!(query_rows(&db)?.len(), 1);

        let (last_modified, _) = get_sync_state(&db, &path.to_string_lossy())?;
        assert_eq!(last_modified, 0, "延后时不得记录同步状态");

        // Next round reread: the old event's UPSERT changes nothing, and the new event is still
        // unsettled and stays deferred
        let rerun = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(rerun.imported, 0);
        assert_eq!(rerun.skipped, 1);
        assert_eq!(rerun.deferred_files, 1);
        assert_eq!(query_rows(&db)?.len(), 1);
        Ok(())
    }

    fn unix_now() -> i64 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("now")
            .as_secs() as i64
    }

    #[test]
    fn settled_event_imports_without_waiting_for_dedup_window() -> Result<(), AppError> {
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        // A turn that ended a minute and a half ago (far short of the guard window's 10 minutes)
        // should already be imported; computed with a fixed offset rather than from the settle
        // window, so this test fails only if the settle window is raised back to a large value
        let event_at = unix_now() - 90;
        let lines = vec![usage_event_line(
            event_at,
            "p1",
            &model_counters("grok-4.5-build", 100, 10, 0, 1),
        )];
        let path = write_session_file(temp.path(), "sess-settled", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 1);
        assert_eq!(result.deferred_files, 0);
        assert_eq!(query_rows(&db)?.len(), 1);
        Ok(())
    }

    #[test]
    fn proxy_row_landing_after_event_still_blocks_import() -> Result<(), AppError> {
        let db = Database::memory()?;
        let event_at = unix_now() - SETTLE_WINDOW_SECONDS - 5;
        {
            // Takeover state: the proxy row is saved a few seconds after turn_completed
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    total_cost_usd, latency_ms, status_code, created_at, data_source
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                rusqlite::params![
                    "grok-proxy-late",
                    "some-provider",
                    "grokbuild",
                    "grok-4.5",
                    "grok-4.5",
                    100,
                    10,
                    0,
                    0,
                    "0.01",
                    100,
                    200,
                    event_at + 3,
                    "proxy"
                ],
            )?;
        }
        let temp = tempdir().expect("tempdir");
        let lines = vec![usage_event_line(
            event_at,
            "p1",
            &model_counters("grok-4.5-build", 100, 10, 0, 1),
        )];
        let path = write_session_file(temp.path(), "sess-late-proxy", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 0);
        assert_eq!(result.skipped, 1, "代理行已记账，会话事件不得再入账");
        assert!(query_rows(&db)?.is_empty());
        Ok(())
    }

    #[test]
    fn takeover_guard_skips_events_near_proxy_activity() -> Result<(), AppError> {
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
                    "grok-proxy-req",
                    "some-provider",
                    "grokbuild",
                    "grok-4.5",
                    "grok-4.5",
                    999,
                    88,
                    0,
                    0,
                    "0.01",
                    100,
                    200,
                    OLD_EPOCH + 30,
                    "proxy"
                ],
            )?;
        }
        let temp = tempdir().expect("tempdir");
        let lines = vec![
            // The event time falls within ±window of a proxy row → takeover state, skip (the
            // proxy row is authoritative)
            usage_event_line(
                OLD_EPOCH,
                "p1",
                &model_counters("grok-4.5-build", 100, 10, 0, 1),
            ),
            // Later events far from the takeover window are imported normally at face value
            usage_event_line(
                OLD_EPOCH + SESSION_PROXY_DEDUP_WINDOW_SECONDS + 3600,
                "p2",
                &model_counters("grok-4.5-build", 250, 30, 0, 1),
            ),
        ];
        let path = write_session_file(temp.path(), "sess-guard", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.skipped, 1, "守卫跳过计入 skipped（未入账）");
        assert_eq!(result.imported, 1);

        let rows = query_rows(&db)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, 250, "守卫外事件按本轮面值入账");
        Ok(())
    }

    #[test]
    fn rescan_is_idempotent() -> Result<(), AppError> {
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![
            usage_event_line(
                OLD_EPOCH,
                "p1",
                &model_counters("grok-4.5-build", 100, 10, 0, 1),
            ),
            usage_event_line(
                OLD_EPOCH + 60,
                "p2",
                &model_counters("grok-4.5-build", 250, 30, 50, 1),
            ),
        ];
        let path = write_session_file(temp.path(), "sess-idem", &lines);

        let first = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(first.imported, 2);

        // mtime unchanged → short-circuit
        let second = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(second.imported + second.skipped, 0);

        // Forced reread (clear sync state) → UPSERT changes nothing at all
        {
            let conn = lock_conn!(db.conn);
            conn.execute("DELETE FROM session_log_sync", [])?;
        }
        let third = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(third.imported, 0);
        assert_eq!(third.skipped, 2);
        assert_eq!(query_rows(&db)?.len(), 2);
        Ok(())
    }

    #[test]
    fn rewind_truncation_does_not_double_count() -> Result<(), AppError> {
        // Regression (found in a comparison review): if the idempotency key contained the in-file
        // sequence number, after the updates.jsonl prefix is rewritten (rewind truncation)
        // surviving events would move forward in number and generate new request_ids, causing
        // double counting. Under a key anchored on prompt_id: surviving turns hit their original
        // rows; rows of removed turns are kept (rewind doesn't refund consumed tokens, so keeping
        // them is correct).
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let full = vec![
            usage_event_line(
                OLD_EPOCH,
                "p1",
                &model_counters("grok-4.5-build", 100, 10, 0, 1),
            ),
            usage_event_line(
                OLD_EPOCH + 60,
                "p2",
                &model_counters("grok-4.5-build", 200, 20, 0, 1),
            ),
            usage_event_line(
                OLD_EPOCH + 120,
                "p3",
                &model_counters("grok-4.5-build", 300, 30, 0, 1),
            ),
        ];
        let path = write_session_file(temp.path(), "sess-rewind", &full);
        assert_eq!(
            sync_single_grok_file(
                &db,
                &path,
                &crate::services::session_usage::load_sync_cursors(&db).unwrap()
            )?
            .imported,
            3
        );

        // Simulate rewind cutting off p2: p3 moves from idx2 forward to idx1
        let truncated = vec![full[0].clone(), full[2].clone()];
        write_session_file(temp.path(), "sess-rewind", &truncated);
        {
            let conn = lock_conn!(db.conn);
            conn.execute("DELETE FROM session_log_sync", [])?;
        }

        let rescan = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(rescan.imported, 0, "幸存轮不得因序号前移重新入账");

        let rows = query_rows(&db)?;
        assert_eq!(rows.len(), 3, "被截掉轮次的行保留（token 已实际消耗）");
        let p3: Vec<_> = rows.iter().filter(|r| r.0.contains(":p3:")).collect();
        assert_eq!(p3.len(), 1);
        assert_eq!(p3[0].1, 300);
        Ok(())
    }

    #[test]
    fn empty_prompt_id_falls_back_to_index_key() -> Result<(), AppError> {
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![usage_event_line(
            OLD_EPOCH,
            "",
            &model_counters("grok-4.5-build", 100, 10, 0, 1),
        )];
        let path = write_session_file(temp.path(), "sess-noprompt", &lines);

        assert_eq!(
            sync_single_grok_file(
                &db,
                &path,
                &crate::services::session_usage::load_sync_cursors(&db).unwrap()
            )?
            .imported,
            1
        );
        let rows = query_rows(&db)?;
        assert!(rows[0].0.contains(":idx0:"), "空 prompt_id 回退序号键");
        Ok(())
    }

    #[test]
    fn cost_matches_cli_reported_ticks_for_seeded_grok45_build() -> Result<(), AppError> {
        use std::str::FromStr;
        // Real sample: inputTokens=16632, outputTokens=104, cache=0, costUsdTicks=338880000 (1
        // tick = 1e-10 USD). The seeded grok-4.5-build pricing (2/6) should reproduce the CLI's
        // self-reported cost exactly. The fixture deliberately carries no ticks, to verify that
        // local pricing recomputes independently.
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![usage_event_line(
            OLD_EPOCH,
            "p1",
            &model_counters("grok-4.5-build", 16632, 104, 0, 1),
        )];
        let path = write_session_file(temp.path(), "sess-ticks", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 1);

        let conn = lock_conn!(db.conn);
        let total: String = conn.query_row(
            "SELECT total_cost_usd FROM proxy_request_logs WHERE data_source = 'grok_session'",
            [],
            |row| row.get(0),
        )?;
        let expected = Decimal::from(338_880_000u64) / Decimal::from(10_000_000_000u64);
        assert_eq!(Decimal::from_str(&total).expect("decimal"), expected);
        Ok(())
    }

    #[test]
    fn cost_matches_cli_reported_ticks_with_cache_reads() -> Result<(), AppError> {
        use std::str::FromStr;
        // Sample with cache measured on 2026-07-23: 13793/21/13696, costUsdTicks=44288000. Pins
        // down the measured cache read unit price of 0.30: billable_input=(13793-13696)×2/1M +
        // 21×6/1M + 13696×0.30/1M = 0.0044288. If the seed is changed back to 0.50 this test goes
        // red.
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![usage_event_line(
            OLD_EPOCH,
            "p1",
            &model_counters("grok-4.5-build", 13793, 21, 13696, 1),
        )];
        let path = write_session_file(temp.path(), "sess-ticks-cache", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 1);

        let conn = lock_conn!(db.conn);
        let total: String = conn.query_row(
            "SELECT total_cost_usd FROM proxy_request_logs WHERE data_source = 'grok_session'",
            [],
            |row| row.get(0),
        )?;
        let expected = Decimal::from(44_288_000u64) / Decimal::from(10_000_000_000u64);
        assert_eq!(Decimal::from_str(&total).expect("decimal"), expected);
        Ok(())
    }

    #[test]
    fn reported_ticks_override_stale_local_pricing() -> Result<(), AppError> {
        use std::str::FromStr;
        // Pricing drift window: the CLI self-report is twice the local recomputation (338880000
        // ticks), simulating xAI repricing without a seed update. total must follow the
        // self-report (backfill doesn't correct positive rows, so a wrong local price is wrong
        // forever); itemization still uses local prices (temporarily inconsistent, flagged by the
        // drift alert).
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![usage_event_line(
            OLD_EPOCH,
            "p1",
            &model_counters_with_ticks("grok-4.5-build", 16632, 104, 0, 1, 677_760_000),
        )];
        let path = write_session_file(temp.path(), "sess-drift", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 1);

        let conn = lock_conn!(db.conn);
        let (input_cost, total): (String, String) = conn.query_row(
            "SELECT input_cost_usd, total_cost_usd FROM proxy_request_logs
             WHERE data_source = 'grok_session'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let expected_total = Decimal::from(677_760_000u64) / Decimal::from(10_000_000_000u64);
        assert_eq!(
            Decimal::from_str(&total).expect("decimal"),
            expected_total,
            "total 以自报为准"
        );
        assert!(
            Decimal::from_str(&input_cost).expect("decimal") > Decimal::ZERO,
            "分项仍按本地定价"
        );
        Ok(())
    }

    #[test]
    fn partial_reported_cost_prefers_local_pricing_when_priced() -> Result<(), AppError> {
        use std::str::FromStr;
        // costIsPartial=true: the self-report is only a lower bound and can't be the total. Token
        // counts are complete, and with a local price a full local recomputation is used (should
        // give the 338880000 ticks equivalent here).
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![usage_event_line_partial(
            OLD_EPOCH,
            "p1",
            &model_counters_with_ticks("grok-4.5-build", 16632, 104, 0, 1, 1_000),
        )];
        let path = write_session_file(temp.path(), "sess-partial", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 1);

        let conn = lock_conn!(db.conn);
        let total: String = conn.query_row(
            "SELECT total_cost_usd FROM proxy_request_logs WHERE data_source = 'grok_session'",
            [],
            |row| row.get(0),
        )?;
        let expected = Decimal::from(338_880_000u64) / Decimal::from(10_000_000_000u64);
        assert_eq!(Decimal::from_str(&total).expect("decimal"), expected);
        Ok(())
    }

    #[test]
    fn unpriced_model_falls_back_to_reported_ticks() -> Result<(), AppError> {
        use std::str::FromStr;
        // An unseeded new alias: total_cost takes the CLI's self-reported ticks (itemized as 0),
        // no longer recording the whole turn as 0.
        let db = Database::memory()?;
        let temp = tempdir().expect("tempdir");
        let lines = vec![usage_event_line(
            OLD_EPOCH,
            "p1",
            &model_counters_with_ticks("grok-6-future-alias", 1000, 100, 0, 1, 56_540_000),
        )];
        let path = write_session_file(temp.path(), "sess-unpriced", &lines);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )?;
        assert_eq!(result.imported, 1);

        let conn = lock_conn!(db.conn);
        let (input_cost, total): (String, String) = conn.query_row(
            "SELECT input_cost_usd, total_cost_usd FROM proxy_request_logs
             WHERE data_source = 'grok_session'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(
            Decimal::from_str(&input_cost).expect("decimal"),
            Decimal::ZERO
        );
        let expected = Decimal::from(56_540_000u64) / Decimal::from(10_000_000_000u64);
        assert_eq!(Decimal::from_str(&total).expect("decimal"), expected);
        Ok(())
    }

    #[test]
    fn oversized_updates_jsonl_is_skipped_without_reading_into_memory() {
        let db = Database::memory().expect("memory db");
        let temp = tempdir().expect("tempdir");
        let path = write_session_file(temp.path(), "sess-huge", &[]);

        // Create a file over 50 MiB but with empty content (it won't be parsed).
        let huge = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .expect("open");
        huge.set_len(MAX_GROK_FILE_BYTES + 1).expect("set_len");
        drop(huge);

        let result = sync_single_grok_file(
            &db,
            &path,
            &crate::services::session_usage::load_sync_cursors(&db).unwrap(),
        )
        .expect("sync should not fail");
        assert_eq!(result.imported, 0, "oversized file must not be imported");
        assert_eq!(result.skipped, 0);
        assert_eq!(result.deferred_files, 0);
    }

    #[test]
    fn symlink_cycle_does_not_cause_stack_overflow() {
        let temp = tempdir().expect("tempdir");
        let sessions = temp.path().join("sessions");
        let enc = sessions.join("enc-project");
        let sub = enc.join("sub");
        std::fs::create_dir_all(&sub).expect("create dirs");

        // Build a loop: sub/cycle -> the enc parent directory
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&enc, sub.join("cycle"));
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&enc, sub.join("cycle"));
        if let Err(err) = linked {
            // Windows can't create symlinks on \\wsl.localhost (Incorrect function), so the
            // fixture can't be built
            assert!(crate::config::is_wsl_path(temp.path()), "symlink: {err}");
            eprintln!("cannot create symlinks on WSL share ({err}); skipping");
            return;
        }

        // Also put a real target file there, to confirm normal traversal still works
        std::fs::write(enc.join("updates.jsonl"), b"{}\n").expect("write real file");

        let mut files = Vec::new();
        collect_files_named(&sessions, "updates.jsonl", &mut files, 0);

        assert_eq!(
            files.len(),
            1,
            "only the real updates.jsonl should be collected; symlink cycle must not crash"
        );
    }
}

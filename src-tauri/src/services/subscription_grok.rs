//! Grok (xAI) official subscription quota query
//!
//! Reads the OAuth credentials of the Grok CLI (~/.grok/auth.json) and calls grok.com's gRPC-web
//! billing endpoint to query the credit usage of the SuperGrok subscription.
//!
//! The implementation is ported from the Grok provider of CodexBar (steipete/CodexBar):
//! - Credentials: `GrokAuth.swift` -- auth.json is a map keyed by OIDC scope URL; the SuperGrok
//!   entry `https://auth.x.ai::<client-id>` is preferred, falling back to the legacy session
//!   entry; the `key` field is the Bearer token.
//! - Query: `GrokWebBillingFetcher.swift` -- POST an empty gRPC-web frame to
//!   `GetGrokCreditsConfig`; the response has no public .proto, so a generic protobuf scan
//!   heuristically extracts the used percentage and reset time by field path.
//! - Token refresh is the Grok CLI's own responsibility (the access token expires after about 6
//!   hours, and the CLI gets a new one with refresh_token the next time it runs); this module only
//!   reads and never refreshes. When expired but a refresh_token is still present it reports "待刷新"
//!   (pending refresh), and only when the refresh token is gone too does it tell the user to run
//!   `grok login` again.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::services::subscription::{
    CredentialStatus, QuotaTier, SubscriptionQuota, TIER_CREDITS, TIER_MONTHLY, TIER_WEEKLY_LIMIT,
};

const GROK_BILLING_ENDPOINT: &str =
    "https://grok.com/grok_api_v2.GrokBuildBilling/GetGrokCreditsConfig";

/// Scope prefix of the SuperGrok (OIDC) entry
const OIDC_SCOPE_PREFIX: &str = "https://auth.x.ai::";
/// Session scope of the old `grok login`
const LEGACY_SESSION_SCOPE: &str = "https://accounts.x.ai/sign-in";

const RELOGIN_HINT: &str = "Please re-login with `grok login`.";

// ── Credential reading ──────────────────────────────────────────────

/// (access_token, status, message)
type GrokCredentials = (Option<String>, CredentialStatus, Option<String>);

/// Read the OAuth credentials of the Grok CLI (~/.grok/auth.json; the directory can be overridden
/// in settings)
fn read_grok_credentials() -> GrokCredentials {
    let auth_path = crate::grok_config::get_grok_config_dir().join("auth.json");

    if !auth_path.exists() {
        return (None, CredentialStatus::NotFound, None);
    }

    let content = match std::fs::read_to_string(&auth_path) {
        Ok(c) => c,
        Err(e) => {
            return (
                None,
                CredentialStatus::ParseError,
                Some(format!("Failed to read Grok auth file: {e}")),
            );
        }
    };

    parse_grok_auth_json(&content)
}

/// Parse auth.json: the top level is a scope → entry map; pick the preferred entry and check
/// expiry
fn parse_grok_auth_json(content: &str) -> GrokCredentials {
    let parsed: serde_json::Value = match serde_json::from_str(content) {
        Ok(v) => v,
        Err(e) => {
            return (
                None,
                CredentialStatus::ParseError,
                Some(format!("Failed to parse Grok auth JSON: {e}")),
            );
        }
    };

    let root = match parsed.as_object() {
        Some(o) => o,
        None => {
            return (
                None,
                CredentialStatus::ParseError,
                Some("Grok auth.json root is not an object".to_string()),
            );
        }
    };

    let entry = match select_preferred_entry(root) {
        Some(e) => e,
        None => {
            return (
                None,
                CredentialStatus::ParseError,
                Some("Grok auth.json contains no usable access token".to_string()),
            );
        }
    };

    // select_preferred_entry already guarantees that key is non-empty
    let access_token = entry
        .get("key")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    if let Some(expires_at) = entry.get("expires_at").and_then(|v| v.as_str()) {
        if is_iso_expired(expires_at) {
            // The access token is replaced every few hours, and Grok gets a new one with the
            // refresh token the next time it runs and writes it back to auth.json; when the
            // refresh token is permanently rejected Grok deletes the record, so as long as it is
            // there the login does not count as expired.
            let refreshable = entry
                .get("refresh_token")
                .and_then(|v| v.as_str())
                .is_some_and(|t| !t.is_empty());
            return if refreshable {
                (
                    Some(access_token),
                    CredentialStatus::RefreshPending,
                    Some(
                        "Access token has expired; Grok refreshes it the next time it runs"
                            .to_string(),
                    ),
                )
            } else {
                (
                    Some(access_token),
                    CredentialStatus::Expired,
                    Some("Grok OAuth token has expired".to_string()),
                )
            };
        }
    }

    (Some(access_token), CredentialStatus::Valid, None)
}

/// Pick the preferred credential entry: OIDC (SuperGrok) first, legacy session as fallback.
///
/// Only entries with a non-empty `key` are accepted -- an incomplete OIDC record must not shadow a
/// healthy legacy entry (consistent with CodexBar `selectPreferredEntry`).
fn select_preferred_entry(
    root: &serde_json::Map<String, serde_json::Value>,
) -> Option<&serde_json::Map<String, serde_json::Value>> {
    let mut oidc_candidate = None;
    let mut legacy_candidate = None;

    for (scope, value) in root {
        let entry = match value.as_object() {
            Some(e) => e,
            None => continue,
        };
        let has_key = entry
            .get("key")
            .and_then(|v| v.as_str())
            .is_some_and(|k| !k.is_empty());
        if !has_key {
            continue;
        }
        if scope.starts_with(OIDC_SCOPE_PREFIX) {
            oidc_candidate = Some(entry);
        } else if scope == LEGACY_SESSION_SCOPE || scope.contains("/sign-in") {
            legacy_candidate = Some(entry);
        }
    }

    oidc_candidate.or(legacy_candidate)
}

/// Decide whether an ISO 8601 time string has expired; not treated as expired when it cannot be
/// parsed
fn is_iso_expired(iso: &str) -> bool {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
        dt.timestamp() < now_secs
    } else if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f") {
        dt.and_utc().timestamp() < now_secs
    } else {
        false
    }
}

// ── gRPC-web frame and protobuf parsing ──────────────────────────

/// Fields collected by the protobuf scan (path = chain of field numbers from the root to the
/// field)
#[derive(Default)]
struct ProtobufScan {
    /// (path, float value, order of appearance)
    fixed32_fields: Vec<(Vec<u64>, f32, usize)>,
    /// (path, varint value)
    varint_fields: Vec<(Vec<u64>, u64)>,
}

fn read_varint(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let mut value: u64 = 0;
    let mut shift: u32 = 0;
    while *index < bytes.len() && shift < 64 {
        let byte = bytes[*index];
        *index += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

/// Recursively scan a protobuf message, collecting varint and fixed32 fields.
///
/// There is no .proto definition, so every length-delimited field is tried as a nested message
/// (depth ≤4); bytes that cannot be parsed are resynchronized at +1 from the field start. Returns
/// the next fixed32 sequence number.
fn scan_protobuf(
    bytes: &[u8],
    depth: usize,
    path: &[u64],
    order: usize,
    scan: &mut ProtobufScan,
) -> usize {
    let mut index = 0;
    let mut next_order = order;

    while index < bytes.len() {
        let field_start = index;
        let key = match read_varint(bytes, &mut index) {
            Some(k) if k != 0 => k,
            _ => {
                index = field_start + 1;
                continue;
            }
        };
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        let mut field_path = path.to_vec();
        field_path.push(field_number);

        match wire_type {
            0 => match read_varint(bytes, &mut index) {
                Some(value) => scan.varint_fields.push((field_path, value)),
                None => index = field_start + 1,
            },
            1 => {
                if index + 8 > bytes.len() {
                    return next_order;
                }
                index += 8;
            }
            2 => {
                let length = match read_varint(bytes, &mut index) {
                    Some(l) if l <= (bytes.len() - index) as u64 => l as usize,
                    _ => {
                        index = field_start + 1;
                        continue;
                    }
                };
                let end = index + length;
                if depth < 4 {
                    next_order =
                        scan_protobuf(&bytes[index..end], depth + 1, &field_path, next_order, scan);
                }
                index = end;
            }
            5 => {
                if index + 4 > bytes.len() {
                    return next_order;
                }
                let bits = u32::from_le_bytes([
                    bytes[index],
                    bytes[index + 1],
                    bytes[index + 2],
                    bytes[index + 3],
                ]);
                scan.fixed32_fields
                    .push((field_path, f32::from_bits(bits), next_order));
                next_order += 1;
                index += 4;
            }
            _ => index = field_start + 1,
        }
    }

    next_order
}

/// Split out gRPC-web data frames (trailer frames with the 0x80 high flag bit are skipped).
/// Returns empty when any frame length is invalid -- the caller then falls back to bare protobuf.
fn grpc_web_data_frames(data: &[u8]) -> Vec<&[u8]> {
    let mut frames = Vec::new();
    let mut index = 0;
    while index < data.len() {
        if index + 5 > data.len() {
            return Vec::new();
        }
        let flags = data[index];
        let length = u32::from_be_bytes([
            data[index + 1],
            data[index + 2],
            data[index + 3],
            data[index + 4],
        ]) as usize;
        let start = index + 5;
        let end = start + length;
        if end > data.len() {
            return Vec::new();
        }
        if flags & 0x80 == 0 {
            frames.push(&data[start..end]);
        }
        index = end;
    }
    frames
}

/// When the response body has no frame header, check whether the first byte looks like a valid
/// protobuf tag (some successful requests return bare protobuf directly)
fn looks_like_protobuf_payload(data: &[u8]) -> bool {
    match data.first() {
        Some(&first) => {
            let field_number = first >> 3;
            let wire_type = first & 0x07;
            field_number > 0 && matches!(wire_type, 0 | 1 | 2 | 5)
        }
        None => false,
    }
}

/// Parse fields such as `grpc-status` / `grpc-message` from the trailer frame (flags & 0x80)
fn grpc_web_trailer_fields(data: &[u8]) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    let mut index = 0;
    while index + 5 <= data.len() {
        let flags = data[index];
        let length = u32::from_be_bytes([
            data[index + 1],
            data[index + 2],
            data[index + 3],
            data[index + 4],
        ]) as usize;
        let start = index + 5;
        let end = start + length;
        if end > data.len() {
            break;
        }
        if flags & 0x80 != 0 {
            if let Ok(text) = std::str::from_utf8(&data[start..end]) {
                for line in text.lines().filter(|l| !l.is_empty()) {
                    if let Some((key, value)) = line.split_once(':') {
                        fields.insert(key.trim().to_lowercase(), percent_decode(value.trim()));
                    }
                }
            }
        }
        index = end;
    }
    fields
}

/// gRPC messages use percent-encoding; sequences that fail to decode are kept as is
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            // Slice only the bytes and then validate UTF-8: slicing a &str by byte panics inside
            // a multibyte character boundary (the trailer content is controlled by the server and
            // may contain any UTF-8)
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parsed billing snapshot
struct GrokBillingSnapshot {
    used_percent: f64,
    /// Unix seconds
    resets_at: Option<i64>,
}

/// Extract the used percentage and reset time from the response body (a port of CodexBar
/// `parseGRPCWebResponse`).
///
/// Heuristics:
/// - Percentage: among the wire-type 5 (float) fields whose path ends in 1 and whose value is in
///   [0,100], take the one with the shallowest path that appears first;
/// - Reset time: among the varint fields whose value falls in a reasonable Unix seconds range and
///   is later than now, prefer the exact path [1,5,1], otherwise take the nearest future time;
/// - Zero usage special case: proto3 omits a percent field with value 0; in that case, if there is
///   a reset time and a usage period marker (path [1,6,*] or [1,8,1]=1/2), treat it as 0%.
fn parse_billing_payload(data: &[u8], now_secs: i64) -> Result<GrokBillingSnapshot, String> {
    let mut payloads = grpc_web_data_frames(data);
    if payloads.is_empty() && looks_like_protobuf_payload(data) {
        payloads = vec![data];
    }
    if payloads.is_empty() {
        return Err("Grok billing response contained no protobuf payload".to_string());
    }

    let mut scan = ProtobufScan::default();
    for payload in payloads {
        // Consistent with CodexBar: the fixed32 sequence number counts from 0 independently
        // within each top-level data frame
        scan_protobuf(payload, 0, &[], 0, &mut scan);
    }

    let parsed_percent = scan
        .fixed32_fields
        .iter()
        .filter(|(path, value, _)| {
            path.last() == Some(&1) && value.is_finite() && *value >= 0.0 && *value <= 100.0
        })
        .min_by_key(|(path, _, order)| (path.len(), *order))
        .map(|(_, value, _)| f64::from(*value));

    let reset_candidates: Vec<(&[u64], i64)> = scan
        .varint_fields
        .iter()
        .filter(|(_, value)| (1_700_000_000..=2_100_000_000).contains(value))
        .map(|(path, value)| (path.as_slice(), *value as i64))
        .filter(|(_, ts)| *ts > now_secs)
        .collect();
    let reset = reset_candidates
        .iter()
        .filter(|(path, _)| *path == [1, 5, 1])
        .map(|(_, ts)| *ts)
        .min()
        .or_else(|| reset_candidates.iter().map(|(_, ts)| *ts).min());

    let has_usage_period = scan.varint_fields.iter().any(|(path, value)| {
        path.starts_with(&[1, 6]) || (path.as_slice() == [1, 8, 1] && (*value == 1 || *value == 2))
    });
    let no_usage_yet = parsed_percent.is_none()
        && scan.fixed32_fields.is_empty()
        && reset.is_some()
        && has_usage_period;

    let used_percent = match parsed_percent.or(if no_usage_yet { Some(0.0) } else { None }) {
        Some(p) => p,
        None => return Err("Could not locate usage percent in Grok billing response".to_string()),
    };

    Ok(GrokBillingSnapshot {
        used_percent,
        resets_at: reset,
    })
}

// ── API query ──────────────────────────────────────────────

/// gRPC status check for authentication-type failures (invalid/expired token), ported from
/// CodexBar `GrokWebBillingError.isAuthenticationFailure`
fn is_grpc_auth_failure(status: i64, message: &str) -> bool {
    if status == 16 {
        return true;
    }
    if status != 7 {
        return false;
    }
    let lower = message.to_lowercase();
    lower.contains("bad-credentials")
        || lower.contains("unauthenticated")
        || (lower.contains("oauth2") && lower.contains("could not be validated"))
        || (lower.contains("access token")
            && (lower.contains("invalid")
                || lower.contains("expired")
                || lower.contains("could not be validated")))
}

/// xAI does not yet provide a usage endpoint for team principals; recognize its specific failure
/// to give a readable hint
fn is_team_billing_unavailable(status: i64, message: &str) -> bool {
    status == 9
        && matches!(
            message.trim().to_lowercase().as_str(),
            "no personal team" | "no personal team."
        )
}

/// Transient gRPC statuses: DEADLINE_EXCEEDED(4) / UNAVAILABLE(14), and CANCELLED(1) with a
/// timeout message. Semantically equivalent to HTTP 504/503, matching the rpcFailed branch of
/// CodexBar `shouldRetry`
fn is_transient_grpc_status(status: i64, message: &str) -> bool {
    match status {
        4 | 14 => true,
        1 => {
            let lower = message.to_lowercase();
            lower.contains("timeout") || lower.contains("deadline") || lower.contains("expired")
        }
        _ => false,
    }
}

/// Map a non-zero gRPC status to a failure.
///
/// Transient statuses (timeout/unavailable) → `Err`: frontend react-query retry + keep-last-good
/// keeps the last successful value, and the tray keeps the old snapshot. Collapsing them into
/// `Ok(success:false)` would get them treated as deterministic failures, because the error text
/// matches none of the transient patterns of the frontend's `isTransientUsageError`, so one server
/// hiccup would clear the displayed value and the lastGood snapshot. Other statuses →
/// deterministic failure snapshot.
/// Both the header (trailers-only response) and body trailer paths must go through here.
fn grpc_status_failure(
    status: i64,
    message: &str,
    tool_label: &str,
    relogin_hint: &str,
) -> Result<SubscriptionQuota, String> {
    if is_transient_grpc_status(status, message) {
        return Err(format!(
            "Transient gRPC failure (grpc-status {status}): {message}"
        ));
    }
    Ok(grpc_status_error(status, message, tool_label, relogin_hint))
}

/// Map a non-zero gRPC status to a deterministic failure snapshot
fn grpc_status_error(
    status: i64,
    message: &str,
    tool_label: &str,
    relogin_hint: &str,
) -> SubscriptionQuota {
    if is_grpc_auth_failure(status, message) {
        return SubscriptionQuota::error(
            tool_label,
            CredentialStatus::Expired,
            format!("Grok credentials were rejected (grpc-status {status}). {relogin_hint}"),
        );
    }
    if is_team_billing_unavailable(status, message) {
        return SubscriptionQuota::error(
            tool_label,
            CredentialStatus::Valid,
            "Grok team usage is not available from the billing API yet".to_string(),
        );
    }
    SubscriptionQuota::error(
        tool_label,
        CredentialStatus::Valid,
        format!("Grok billing RPC failed (grpc-status {status}): {message}"),
    )
}

/// Infer the window tier name from the number of days until the reset time (thresholds of CodexBar
/// `primaryLabel`): 4–12 days → weekly window, 20–45 days → monthly window, the rest → generic
/// credit quota
fn tier_name_for_reset(resets_at: Option<i64>, now_secs: i64) -> &'static str {
    if let Some(ts) = resets_at {
        let days = ((ts - now_secs) as f64 / 86400.0).round() as i64;
        if (4..=12).contains(&days) {
            return TIER_WEEKLY_LIMIT;
        }
        if (20..=45).contains(&days) {
            return TIER_MONTHLY;
        }
    }
    TIER_CREDITS
}

/// Query the Grok official subscription quota
///
/// Same contract as claude/codex/gemini: transient transport failures return `Err` (the frontend
/// retries + keeps the last successful value), deterministic failures return `Ok(success:false)`.
///
/// `tool_label` / `relogin_hint` are parameterized so that two call sites can share this function
/// (consistent with the two-call-site design of `query_codex_quota`):
/// - `"grokbuild"` + "grok login" (Grok CLI credential path)
/// - `"xai_oauth"` + "re-login via cc-switch" (path of the xAI OAuth managed by cc-switch itself,
///   see `commands::xai_oauth::get_xai_oauth_quota`; both are the same OAuth client, and the
///   tokens are equivalent for the grok.com billing endpoint)
pub(crate) async fn query_grok_quota(
    access_token: &str,
    tool_label: &str,
    relogin_hint: &str,
) -> Result<SubscriptionQuota, String> {
    let client = crate::proxy::http_client::get();

    // Empty gRPC-web frame: 1 byte of flags + 4 bytes of big-endian length 0
    let resp = client
        .post(GROK_BILLING_ENDPOINT)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("Origin", "https://grok.com")
        .header("Referer", "https://grok.com/?_s=usage")
        .header("Accept", "*/*")
        .header("Content-Type", "application/grpc-web+proto")
        .header("x-grpc-web", "1")
        .header("x-user-agent", "connect-es/2.1.1")
        .header("User-Agent", "cc-switch")
        .body(vec![0u8; 5])
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await;

    let resp = match resp {
        Ok(r) => r,
        Err(e) => return Err(format!("Network error: {e}")),
    };

    let status = resp.status();

    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Ok(SubscriptionQuota::error(
            tool_label,
            CredentialStatus::Expired,
            format!("Authentication failed (HTTP {status}). {relogin_hint}"),
        ));
    }

    // HTTP 408, like grpc-status 4, is a server-side timeout and propagates as Err (frontend
    // retry + keep-last-good); collapsing it into the generic branch below would clear lastGood,
    // because the frontend's isTransientUsageError only recognizes 5xx/429 as transient.
    // CodexBar's shouldRetry also retries 408; the others, 502/503/504, are already recognized by
    // the frontend as transient via 5xx, so they stay Ok(success:false).
    if status == reqwest::StatusCode::REQUEST_TIMEOUT {
        return Err(format!("Transient HTTP failure (HTTP {status})"));
    }

    // A gRPC error may be carried in the HTTP headers (trailers-only response), so check before
    // the response body
    let header_status = resp
        .headers()
        .get("grpc-status")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok());
    let header_message = resp
        .headers()
        .get("grpc-message")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .unwrap_or_default();

    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let body: String = body.chars().take(400).collect();
        return Ok(SubscriptionQuota::error(
            tool_label,
            CredentialStatus::Valid,
            format!("API error (HTTP {status}): {body}"),
        ));
    }

    if let Some(code) = header_status {
        if code != 0 {
            return grpc_status_failure(code, &header_message, tool_label, relogin_hint);
        }
    }

    let raw = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => return Err(format!("Failed to read API response: {e}")),
    };

    let trailers = grpc_web_trailer_fields(&raw);
    if let Some(code) = trailers
        .get("grpc-status")
        .and_then(|v| v.parse::<i64>().ok())
    {
        if code != 0 {
            let message = trailers
                .get("grpc-message")
                .map(String::as_str)
                .unwrap_or("");
            return grpc_status_failure(code, message, tool_label, relogin_hint);
        }
    }

    let now_secs = now_secs();
    let snapshot = match parse_billing_payload(&raw, now_secs) {
        Ok(s) => s,
        Err(e) => {
            return Ok(SubscriptionQuota::error(
                tool_label,
                CredentialStatus::Valid,
                format!("Failed to parse API response: {e}"),
            ));
        }
    };

    let tier = QuotaTier {
        name: tier_name_for_reset(snapshot.resets_at, now_secs).to_string(),
        utilization: snapshot.used_percent.clamp(0.0, 100.0),
        resets_at: snapshot
            .resets_at
            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
            .map(|dt| dt.to_rfc3339()),
        used_value_usd: None,
        max_value_usd: None,
    };

    Ok(SubscriptionQuota {
        tool: tool_label.to_string(),
        credential_status: CredentialStatus::Valid,
        credential_message: None,
        success: true,
        tiers: vec![tier],
        extra_usage: None,
        reset_credits: None,
        credits_balance: None,
        error: None,
        queried_at: Some(now_millis()),
    })
}

/// Subscription quota entry point of grokbuild (dispatched by
/// `subscription::get_subscription_quota`)
pub(crate) async fn get_grok_subscription_quota() -> Result<SubscriptionQuota, String> {
    let (token, status, message) = read_grok_credentials();

    match status {
        CredentialStatus::NotFound => Ok(SubscriptionQuota::not_found("grokbuild")),
        CredentialStatus::ParseError => Ok(SubscriptionQuota::error(
            "grokbuild",
            CredentialStatus::ParseError,
            message.unwrap_or_else(|| "Failed to parse Grok credentials".to_string()),
        )),
        CredentialStatus::Expired | CredentialStatus::RefreshPending => {
            // Try calling the API even if expired (the token may still be valid under clock skew)
            if let Some(ref token) = token {
                let result = query_grok_quota(token, "grokbuild", RELOGIN_HINT).await?;
                if result.success {
                    return Ok(result);
                }
            }
            let message = message.unwrap_or_else(|| "Grok OAuth token has expired.".to_string());
            let message = if matches!(status, CredentialStatus::Expired) {
                format!("{message} {RELOGIN_HINT}")
            } else {
                message
            };
            Ok(SubscriptionQuota::error("grokbuild", status, message))
        }
        CredentialStatus::Valid => {
            let token = token.expect("token must be Some when status is Valid");
            query_grok_quota(&token, "grokbuild", RELOGIN_HINT).await
        }
    }
}

// ── Helper functions ──────────────────────────────────────────────

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── protobuf construction helpers ──

    fn varint(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let byte = (value & 0x7F) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
        out
    }

    fn field_varint(number: u64, value: u64) -> Vec<u8> {
        let mut out = varint(number << 3);
        out.extend(varint(value));
        out
    }

    fn field_float(number: u64, value: f32) -> Vec<u8> {
        let mut out = varint((number << 3) | 5);
        out.extend(value.to_bits().to_le_bytes());
        out
    }

    fn field_message(number: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = varint((number << 3) | 2);
        out.extend(varint(payload.len() as u64));
        out.extend(payload);
        out
    }

    fn grpc_web_frame(flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![flags];
        out.extend((payload.len() as u32).to_be_bytes());
        out.extend(payload);
        out
    }

    const NOW: i64 = 1_750_000_000;

    #[test]
    fn parses_percent_and_reset_from_framed_payload() {
        // message { 1: { 1: 37.5f, 5: { 1: reset_ts } } }
        let reset_ts = (NOW + 30 * 86400) as u64;
        let inner = [
            field_float(1, 37.5),
            field_message(5, &field_varint(1, reset_ts)),
        ]
        .concat();
        let payload = field_message(1, &inner);
        let data = grpc_web_frame(0, &payload);

        let snapshot = parse_billing_payload(&data, NOW).expect("parse ok");
        assert_eq!(snapshot.used_percent, 37.5);
        assert_eq!(snapshot.resets_at, Some(reset_ts as i64));
    }

    #[test]
    fn parses_bare_protobuf_without_frame_header() {
        let payload = field_message(1, &field_float(1, 12.0));
        let snapshot = parse_billing_payload(&payload, NOW).expect("parse ok");
        assert_eq!(snapshot.used_percent, 12.0);
        assert_eq!(snapshot.resets_at, None);
    }

    #[test]
    fn prefers_shallowest_percent_candidate() {
        // The deep [1,2,1]=99.0 should not override the shallow [1,1]=25.0
        let inner = [
            field_message(2, &field_float(1, 99.0)),
            field_float(1, 25.0),
        ]
        .concat();
        let payload = field_message(1, &inner);
        let data = grpc_web_frame(0, &payload);

        let snapshot = parse_billing_payload(&data, NOW).expect("parse ok");
        assert_eq!(snapshot.used_percent, 25.0);
    }

    #[test]
    fn zero_usage_period_without_percent_field_reads_as_zero() {
        // proto3 omits a percent with value 0: only the [1,5,1] reset time + the [1,6,1] period
        // marker
        let reset_ts = (NOW + 7 * 86400) as u64;
        let inner = [
            field_message(5, &field_varint(1, reset_ts)),
            field_message(6, &field_varint(1, 3)),
        ]
        .concat();
        let payload = field_message(1, &inner);
        let data = grpc_web_frame(0, &payload);

        let snapshot = parse_billing_payload(&data, NOW).expect("parse ok");
        assert_eq!(snapshot.used_percent, 0.0);
        assert_eq!(snapshot.resets_at, Some(reset_ts as i64));
    }

    #[test]
    fn missing_percent_without_period_marker_is_parse_error() {
        let payload = field_message(1, &field_varint(7, 42));
        let data = grpc_web_frame(0, &payload);
        assert!(parse_billing_payload(&data, NOW).is_err());
    }

    #[test]
    fn trailer_frames_are_excluded_from_payload_and_expose_status() {
        let payload = field_message(1, &field_float(1, 50.0));
        let mut data = grpc_web_frame(0, &payload);
        data.extend(grpc_web_frame(0x80, b"grpc-status: 0\r\ngrpc-message: ok"));

        let snapshot = parse_billing_payload(&data, NOW).expect("parse ok");
        assert_eq!(snapshot.used_percent, 50.0);

        let trailers = grpc_web_trailer_fields(&data);
        assert_eq!(trailers.get("grpc-status").map(String::as_str), Some("0"));
        assert_eq!(trailers.get("grpc-message").map(String::as_str), Some("ok"));
    }

    #[test]
    fn percent_decode_unescapes_grpc_message() {
        assert_eq!(percent_decode("no%20personal%20team"), "no personal team");
        assert_eq!(percent_decode("plain"), "plain");
        // Invalid sequences are kept as is
        assert_eq!(percent_decode("50%ZZ"), "50%ZZ");
        // '%' + ASCII + multibyte character: must not panic by slicing within a character
        // boundary
        assert_eq!(percent_decode("bad%1é"), "bad%1é");
        assert_eq!(percent_decode("%1é"), "%1é");
    }

    #[test]
    fn auth_json_prefers_oidc_entry_over_legacy() {
        let content = r#"{
            "https://accounts.x.ai/sign-in": {"key": "legacy-token"},
            "https://auth.x.ai::client-id": {"key": "oidc-token"}
        }"#;
        let (token, status, _) = parse_grok_auth_json(content);
        assert_eq!(token.as_deref(), Some("oidc-token"));
        assert!(matches!(status, CredentialStatus::Valid));
    }

    #[test]
    fn auth_json_empty_oidc_key_falls_back_to_legacy() {
        // An incomplete OIDC record does not shadow a healthy legacy entry
        let content = r#"{
            "https://auth.x.ai::client-id": {"key": ""},
            "https://accounts.x.ai/sign-in": {"key": "legacy-token"}
        }"#;
        let (token, status, _) = parse_grok_auth_json(content);
        assert_eq!(token.as_deref(), Some("legacy-token"));
        assert!(matches!(status, CredentialStatus::Valid));
    }

    #[test]
    fn auth_json_expired_entry_reports_expired() {
        let content = r#"{
            "https://auth.x.ai::client-id": {
                "key": "token",
                "expires_at": "2020-01-01T00:00:00.000Z"
            }
        }"#;
        let (token, status, message) = parse_grok_auth_json(content);
        assert_eq!(token.as_deref(), Some("token"));
        assert!(matches!(status, CredentialStatus::Expired));
        assert!(message.is_some());
    }

    #[test]
    fn auth_json_expired_entry_with_refresh_token_is_refresh_pending() {
        let status = |refresh_token: &str| {
            let content = serde_json::json!({
                "https://auth.x.ai::client-id": {
                    "key": "token",
                    "expires_at": "2020-01-01T00:00:00.000Z",
                    "refresh_token": refresh_token
                }
            })
            .to_string();
            parse_grok_auth_json(&content).1
        };
        assert!(matches!(status("rt"), CredentialStatus::RefreshPending));
        // An empty refresh token cannot get a new token: a re-login is really needed.
        assert!(matches!(status(""), CredentialStatus::Expired));
    }

    #[test]
    fn auth_json_without_usable_entry_is_parse_error() {
        let (token, status, _) = parse_grok_auth_json(r#"{"other-scope": {"key": "x"}}"#);
        assert!(token.is_none());
        assert!(matches!(status, CredentialStatus::ParseError));
    }

    #[test]
    fn tier_name_follows_reset_distance() {
        assert_eq!(
            tier_name_for_reset(Some(NOW + 7 * 86400), NOW),
            TIER_WEEKLY_LIMIT
        );
        assert_eq!(
            tier_name_for_reset(Some(NOW + 30 * 86400), NOW),
            TIER_MONTHLY
        );
        assert_eq!(tier_name_for_reset(Some(NOW + 86400), NOW), TIER_CREDITS);
        assert_eq!(tier_name_for_reset(None, NOW), TIER_CREDITS);
    }

    #[test]
    fn grpc_auth_and_team_failures_classify_correctly() {
        assert!(is_grpc_auth_failure(16, ""));
        assert!(is_grpc_auth_failure(7, "Bad-Credentials: token rejected"));
        assert!(!is_grpc_auth_failure(7, "quota exceeded"));
        assert!(is_team_billing_unavailable(9, " No Personal Team "));
        assert!(!is_team_billing_unavailable(9, "other precondition"));
    }

    #[test]
    fn transient_grpc_statuses_propagate_as_err() {
        // DEADLINE_EXCEEDED / UNAVAILABLE are unconditionally transient
        assert!(is_transient_grpc_status(4, ""));
        assert!(is_transient_grpc_status(14, ""));
        // CANCELLED is transient only with a timeout message
        assert!(is_transient_grpc_status(1, "context deadline exceeded"));
        assert!(!is_transient_grpc_status(1, "cancelled by user"));
        // Authentication/team/other statuses are not transient
        assert!(!is_transient_grpc_status(16, ""));
        assert!(!is_transient_grpc_status(9, "no personal team"));
        assert!(!is_transient_grpc_status(13, "internal"));

        // Transient → Err (frontend retry + keep-last-good), deterministic → Ok(success:false)
        assert!(grpc_status_failure(4, "deadline exceeded", "grokbuild", RELOGIN_HINT).is_err());
        assert!(grpc_status_failure(14, "unavailable", "grokbuild", RELOGIN_HINT).is_err());
        let determinate = grpc_status_failure(13, "internal", "grokbuild", RELOGIN_HINT)
            .expect("determinate is Ok");
        assert!(!determinate.success);
        // tool_label parameterization: the labels of both paths (CLI / OAuth managed by cc-switch
        // itself) land correctly in the snapshot
        let auth =
            grpc_status_failure(16, "", "xai_oauth", "re-login").expect("auth failure is Ok");
        assert!(matches!(auth.credential_status, CredentialStatus::Expired));
        assert_eq!(auth.tool, "xai_oauth");
    }
}

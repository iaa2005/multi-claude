//! Golden tests from before the refactor.
//!
//! The upcoming refactor changes switching for Claude Code / Codex / Gemini / Grok from "overwrite
//! live as a whole" to "replace only key fields", and turns local routing into two explicit modes,
//! direct and proxy. The premise of the refactor is that behavior is unchanged, so the behavior to
//! be preserved is first locked down here on the old code, and the new code must pass the same
//! tests:
//!
//! - (1) Locked by bytes (snapshots in `snapshots/`): content living in the same place as the
//!   modified files that the refactor shouldn't touch, such as the output of MCP projection, the
//!   raw DB rows written by deep link and first-run import, and the paths and permission bits of
//!   live files.
//! - (2) Locked by field (ordinary assertions): switch results of Claude key fields, Codex
//!   security red lines.
//! - (3) Replaced behaviors (whole-file overwrite, backfill, snippet merging, backup restore) are
//!   only recorded in the refactor plan and not locked here.
//!
//! The downgraded-old-version side (old versions recognize the takeover state by the
//! `PROXY_MANAGED` literal and rebuild live from the current provider when there is no backup row)
//! is retired together with the takeover backup mechanism; at release time, downgrade replay is
//! done with the previous official release's binary instead. The new version side is locked by the
//! `mode::controller` tests: the proxy contract keeps using this literal, and old backup rows are
//! deleted at startup.
//!
//! Update snapshots: `CC_SWITCH_UPDATE_GOLDEN=1 cargo test --test golden`, then review the diffs
//! one by one.
//! A changed snapshot means changed behavior, and you must be able to explain why.

#[allow(dead_code)]
#[path = "../support.rs"]
mod support;

mod claude_key_fields;
mod codex_red_lines;
mod file_modes;
mod import_rows;
mod mcp_bytes;
mod util;

//! Write Claude Code's `settings.json`: only replace key fields and exclusive fields, leaving all
//! other bytes untouched.
//!
//! All entry points that write Claude live (switching, adding the first provider, editing the
//! current provider, syncing, universal provider, entering / exiting the proxy) go through here:
//! take the app write lock first, then record pending and publish via `mode::operation`.
//! No backfill, no merging of common config snippets, no injection of context defaults: the user's
//! settings stay in live anyway.

use crate::app_config::AppType;
use crate::config::get_claude_settings_path;
use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::LiveFile;
use crate::live::patch::json::JsonPatch;
use crate::live::project::claude::{direct_patch, ClaudeProjection};
use crate::mode::operation::{AppWrite, FileChange, OperationReport};
use crate::mode::state::{op, PendingTarget};
use crate::provider::Provider;

fn app() -> &'static str {
    AppType::Claude.as_str()
}

/// `settings.json` (old installs may have `claude.json`). It contains keys, so it is written with
/// 0600.
pub(crate) fn settings_file() -> LiveFile {
    LiveFile::private(get_claude_settings_path())
}

/// Switch from `prev` to `target`: write live and then change the current provider to `target` in
/// the same operation.
///
/// `prev` is the provider live currently corresponds to (the one the direct pointer points to),
/// used to delete the exclusive fields it brought in.
pub(crate) fn switch_to(
    db: &Database,
    prev: Option<&Provider>,
    target: &Provider,
) -> Result<OperationReport, AppError> {
    write(db, prev, target, Some(&target.id))
}

/// Re-project the current provider `target` into live without changing the pointer. `prev` is the
/// version of the row that live currently corresponds to (the row before editing; itself if
/// unchanged).
pub(crate) fn reapply(
    db: &Database,
    prev: Option<&Provider>,
    target: &Provider,
) -> Result<OperationReport, AppError> {
    write(db, prev, target, None)
}

fn write(
    db: &Database,
    prev: Option<&Provider>,
    target: &Provider,
    pointer: Option<&str>,
) -> Result<OperationReport, AppError> {
    let prev = prev.map(|provider| ClaudeProjection::of(&provider.settings_config));
    let patch = direct_patch(
        prev.as_ref(),
        &ClaudeProjection::of(&target.settings_config),
    );
    run(
        db,
        if pointer.is_some() {
            op::SWITCH
        } else {
            op::APPLY
        },
        Some(&patch),
        PendingTarget::pointer(pointer.map(str::to_string)),
    )
}

/// Rewrite `settings.json` with `patch`, committed in the same operation as `target`; when `patch`
/// is empty, only settle the state without reading or writing files.
pub(crate) fn run(
    db: &Database,
    op: &str,
    patch: Option<&JsonPatch>,
    target: PendingTarget,
) -> Result<OperationReport, AppError> {
    // The patch is computed from the pointer the caller read (to delete the previous provider's
    // exclusive fields): complete the previous operation first.
    let write = AppWrite::begin(db, app())?;
    let changes: Vec<FileChange<'_>> = patch
        .into_iter()
        .map(|patch| FileChange {
            file: settings_file(),
            patch,
        })
        .collect();
    write.run(op, &changes, target)
}

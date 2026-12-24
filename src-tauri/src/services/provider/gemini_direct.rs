//! Writes Gemini CLI's `.env` and `settings.json`: replaces only the key fields and leaves other
//! lines, keys and comments untouched.
//!
//! All entry points that write Gemini live (switching, adding the first provider, editing the
//! current provider, syncing, universal provider, entering/leaving the proxy) go through here:
//! first take the app write lock, then record pending via `mode::operation`, and commit the two
//! files and the state in the same operation. No backfill, no merging of common config snippets:
//! the user's settings stay in live to begin with, and MCP in `settings.json` is unaffected.

use crate::app_config::AppType;
use crate::database::Database;
use crate::error::AppError;
use crate::gemini_config::{
    get_gemini_env_path, get_gemini_settings_path, validate_gemini_settings,
    validate_gemini_settings_strict,
};
use crate::live::engine::LiveFile;
use crate::live::project::gemini::GeminiProjection;
use crate::mode::operation::{AppWrite, FileChange, OperationReport};
use crate::mode::state::{op, PendingTarget};
use crate::provider::Provider;

use super::gemini_auth::is_google_official_gemini;
use super::gemini_editor::{EnvWrite, GeminiEdits, SettingsWrite};

fn app() -> &'static str {
    AppType::Gemini.as_str()
}

/// `~/.gemini/.env`: contains a Key, written with 0600.
pub(crate) fn env_file() -> LiveFile {
    LiveFile::private(get_gemini_env_path())
}

/// `~/.gemini/settings.json`。
pub(crate) fn settings_file() -> LiveFile {
    LiveFile::shared(get_gemini_settings_path())
}

/// Official card (Google login): category is official, or recognized as Google official by name or
/// promotion flag.
pub(crate) fn is_official(provider: &Provider) -> bool {
    provider.category.as_deref() == Some("official") || is_google_official_gemini(provider)
}

/// The provider's key fields. A third-party card must carry `GEMINI_API_KEY` (cards whose
/// environment variables are all empty go through Google login and do not require it); validate
/// before writing, and write nothing if validation fails.
pub(crate) fn projection(provider: &Provider) -> Result<GeminiProjection, AppError> {
    validate_gemini_settings(&provider.settings_config)?;
    let official = is_official(provider);
    if !official {
        validate_gemini_settings_strict(&provider.settings_config)?;
    }
    Ok(GeminiProjection::of(&provider.settings_config, official))
}

/// Switch to `target`: write live and then change the current provider to it in the same
/// operation.
pub(crate) fn switch_to(db: &Database, target: &Provider) -> Result<OperationReport, AppError> {
    let projection = projection(target)?;
    run(
        db,
        op::SWITCH,
        Some(&projection),
        PendingTarget::pointer(Some(target.id.clone())),
    )
}

/// Re-project the current provider into live without changing the pointer.
pub(crate) fn reapply(db: &Database, target: &Provider) -> Result<OperationReport, AppError> {
    let projection = projection(target)?;
    run(db, op::APPLY, Some(&projection), PendingTarget::default())
}

/// Writes `projection` into the two files, committed in the same operation as `target`; when
/// `projection` is empty, only settle the state without reading or writing files.
pub(crate) fn run(
    db: &Database,
    op: &str,
    projection: Option<&GeminiProjection>,
    target: PendingTarget,
) -> Result<OperationReport, AppError> {
    run_with_edits(db, op, projection, target, None)
}

/// Same as [`run`], and additionally writes the global changes saved by the editor in the same
/// write (changes first, then key fields).
pub(crate) fn run_with_edits(
    db: &Database,
    op: &str,
    projection: Option<&GeminiProjection>,
    target: PendingTarget,
    edits: Option<&GeminiEdits>,
) -> Result<OperationReport, AppError> {
    // Whether to write and as whom was determined by the caller from the pointer it read: first
    // complete the previous operation.
    let write = AppWrite::begin(db, app())?;
    let env = EnvWrite {
        edits,
        key_fields: projection.map(GeminiProjection::env_patch),
    };
    let settings = SettingsWrite {
        edits,
        key_fields: projection.map(GeminiProjection::settings_patch),
    };
    let mut changes: Vec<FileChange<'_>> = Vec::new();
    if projection.is_some() || edits.is_some_and(GeminiEdits::touches_env) {
        changes.push(FileChange {
            file: env_file(),
            patch: &env,
        });
    }
    if projection.is_some() || edits.is_some_and(GeminiEdits::touches_settings) {
        changes.push(FileChange {
            file: settings_file(),
            patch: &settings,
        });
    }
    write.run(op, &changes, target)
}

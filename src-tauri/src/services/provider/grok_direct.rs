//! Writes Grok Build's `config.toml`: replaces only `models.default` and the model table
//! MultiClaude writes, leaving all other bytes untouched.
//!
//! All entry points that write Grok live (switching, adding the first provider, editing the
//! current provider, syncing, universal provider, entering/leaving the proxy) go through here:
//! first take the app write lock, then record pending via `mode::operation`, and commit the file,
//! pointer and write record in the same operation. No backfill: the user's settings and MCP stay
//! in live to begin with.

use crate::app_config::AppType;
use crate::database::Database;
use crate::error::AppError;
use crate::grok_config::get_grok_config_path;

use crate::live::engine::{DeviceStore, LiveFile};
use crate::live::patch::toml::{TomlDocPatch, TomlSteps};
use crate::live::project::claude::PROXY_TOKEN_PLACEHOLDER;
use crate::live::project::grok::{GrokConfigPatch, GrokProjection};
use crate::mode::operation::{AppWrite, FileChange, OperationReport};
use crate::mode::state::{self, op, PendingTarget, Written};
use crate::provider::Provider;

use super::editor_toml::TomlEdits;

fn app() -> &'static str {
    AppType::GrokBuild.as_str()
}

/// `~/.grok/config.toml`: the model table contains a Key, written with 0600.
pub(crate) fn config_file() -> LiveFile {
    LiveFile::private(get_grok_config_path())
}

/// Official card: writes no model table; Grok falls back to the built-in model and its own xAI
/// login.
pub(crate) fn is_official(provider: &Provider) -> bool {
    provider.category.as_deref() == Some("official")
}

/// The model table the provider is to write. Validate before writing, and write nothing if
/// validation fails.
pub(crate) fn projection(provider: &Provider) -> Result<GrokProjection, AppError> {
    GrokProjection::of(&provider.settings_config, is_official(provider))
}

/// The table last written into live. If there is a write record, follow it; when the new version
/// has not yet written on this device (just upgraded from an old version), infer from how the old
/// version wrote: the old version wrote the `live_owner` row whole into live, and its
/// `models.default` points to MultiClaude's table. The old version also wrote back the user's
/// other tables as is, but they cannot be proven to be MultiClaude's, so they are not deleted.
pub(crate) fn retired_tables(
    store: &DeviceStore,
    live_owner: Option<&Provider>,
) -> Result<Vec<String>, AppError> {
    if let Some(written) = state::written(store, app())? {
        return Ok(written.tables);
    }
    let Some(owner) = live_owner.filter(|owner| !is_official(owner)) else {
        return Ok(Vec::new());
    };
    if let Ok(projection) = projection(owner) {
        return Ok(projection.written_tables());
    }
    // The row itself fails validation (e.g. old backfill changed the default model to a built-in
    // one), so delete by the name written in the row.
    Ok(owner
        .settings_config
        .get("config")
        .and_then(|config| config.as_str())
        .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
        .and_then(|doc| {
            doc.get("models")
                .and_then(|models| models.get("default"))
                .and_then(toml_edit::Item::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        })
        .into_iter()
        .collect())
}

/// Switch to `target`: in the same operation write live, change the pointer and record the table
/// written. `live_owner` is the provider live currently corresponds to (the direct pointer's),
/// used only to infer the old version's table when there is no write record.
pub(crate) fn switch_to(
    db: &Database,
    live_owner: Option<&Provider>,
    target: &Provider,
) -> Result<OperationReport, AppError> {
    write(db, op::SWITCH, live_owner, target, Some(&target.id))
}

/// Re-project the current provider into live without changing the pointer.
pub(crate) fn reapply(
    db: &Database,
    live_owner: Option<&Provider>,
    target: &Provider,
) -> Result<OperationReport, AppError> {
    write(db, op::APPLY, live_owner, target, None)
}

fn write(
    db: &Database,
    op: &str,
    live_owner: Option<&Provider>,
    target: &Provider,
    pointer: Option<&str>,
) -> Result<OperationReport, AppError> {
    let projection = projection(target)?;
    run(
        db,
        op,
        live_owner,
        Some(&projection),
        PendingTarget::pointer(pointer.map(str::to_string)),
    )
}

/// Writes `projection` into `config.toml`, committed in the same operation as `target`, and
/// records the table written; when `projection` is empty, only settle the state without reading or
/// writing files.
pub(crate) fn run(
    db: &Database,
    op: &str,
    live_owner: Option<&Provider>,
    projection: Option<&GrokProjection>,
    target: PendingTarget,
) -> Result<OperationReport, AppError> {
    run_with_edits(db, op, live_owner, projection, target, None)
}

/// Same as [`run`], and additionally writes the global changes saved by the editor in the same
/// write (changes first, then the model table).
pub(crate) fn run_with_edits(
    db: &Database,
    op: &str,
    live_owner: Option<&Provider>,
    projection: Option<&GrokProjection>,
    mut target: PendingTarget,
    edits: Option<&TomlEdits>,
) -> Result<OperationReport, AppError> {
    // First complete the previous unfinished operation: it may have changed the write record and
    // pointer, and the table below must be deleted by the latest record.
    let app_write = AppWrite::begin(db, app())?;
    let patch = match projection {
        Some(projection) => {
            target.written = Some(Written {
                tables: projection.written_tables(),
                ..Written::default()
            });
            Some(GrokConfigPatch::direct(
                projection,
                retired_tables(&app_write.store, live_owner)?,
                PROXY_TOKEN_PLACEHOLDER,
            ))
        }
        None => None,
    };
    let edits = edits.filter(|edits| !edits.is_empty());
    // First apply the editor's changes by three-way comparison, then swap the model table.
    let mut steps: Vec<&dyn TomlDocPatch> = Vec::new();
    if let Some(edits) = edits {
        steps.push(edits);
    }
    if let Some(patch) = &patch {
        steps.push(patch);
    }
    let write = TomlSteps(steps);
    let changes: Vec<FileChange<'_>> = (!write.0.is_empty())
        .then(|| FileChange {
            file: config_file(),
            patch: &write,
        })
        .into_iter()
        .collect();
    app_write.run(op, &changes, target)
}

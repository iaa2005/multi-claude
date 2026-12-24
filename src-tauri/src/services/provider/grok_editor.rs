//! Grok Build provider editor: the config.toml at the bottom is "what config.toml looks like after
//! switching to this provider".
//!
//! - Display: a switch projection applied to the current live in memory (using the same patch as
//!   switching): `models.default` and the model table MultiClaude writes are replaced by this
//!   provider's, and the rest is as in live.
//! - Save: `models.default` and the model table are written back to this provider's row (the rest
//!   of the row is kept as is); the other changes are Grok Build global settings, written into
//!   live through the engine, changing only keys the user touched. When editing the current
//!   provider in direct mode, the model table is also swapped into live in the same write.
//! - Three-way comparison: same as the Codex editor (`editor_toml`).
//!
//! Granularity of changes: top-level values; each key in top-level tables; each table in
//! `[model.*]` other than MultiClaude's tables.

use serde_json::{Map, Value};
use toml_edit::DocumentMut;

use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::{read_current, DeviceStore};
use crate::live::patch::toml::parse;
use crate::live::project::claude::PROXY_TOKEN_PLACEHOLDER;
use crate::live::project::grok::{GrokConfigPatch, GrokProjection};
use crate::mode::state::{op, PendingTarget};
use crate::provider::Provider;
use crate::store::AppState;

use super::claude_editor::{ConflictPolicy, EditorView, InactiveField};
use super::editor_toml::{self, config_text, Entry, TomlEdits};
use super::grok_direct;

fn parse_text(text: &str, what: &str) -> Result<DocumentMut, AppError> {
    editor_toml::parse_text(
        text,
        "provider.grokbuild.editor.invalid_toml",
        "Grok Build",
        what,
    )
}

/// Every location of global settings: `models.default` and `cc_tables` (the model tables
/// MultiClaude writes) do not count.
fn entries(doc: &DocumentMut, cc_tables: &[&str]) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (key, item) in doc.as_table().iter() {
        match item.as_table_like() {
            Some(table) => {
                for (child, child_item) in table.iter() {
                    if (key == "models" && child == "default")
                        || (key == "model" && cc_tables.contains(&child))
                    {
                        continue;
                    }
                    entries.push(Entry {
                        path: vec![key.to_string(), child.to_string()],
                        item: child_item.clone(),
                    });
                }
            }
            None => entries.push(Entry {
                path: vec![key.to_string()],
                item: item.clone(),
            }),
        }
    }
    entries
}

/// What the editor displays. `settings_config` is this provider's row; `category` is used to
/// recognize official cards.
///
/// When the row itself fails validation (e.g. after old backfill `models.default` points to no
/// table while the row has several tables), show the row content as is so the user can fix it in
/// the editor; validate again on save.
pub fn view(
    state: &AppState,
    settings_config: &Value,
    category: Option<&str>,
) -> Result<EditorView, AppError> {
    let official = category == Some("official");
    let Ok(projection) = GrokProjection::of(settings_config, official) else {
        return Ok(EditorView {
            settings: settings_config.clone(),
            inactive: Vec::new(),
        });
    };

    let file = grok_direct::config_file();
    let pre = read_current(&file.path)?;
    let mut doc = parse(&file.path, pre.as_deref())?;
    let live_owner =
        crate::mode::current::direct_provider(&state.db, &crate::app_config::AppType::GrokBuild)?;
    let retired = grok_direct::retired_tables(&DeviceStore::for_device(), live_owner.as_ref())?;
    GrokConfigPatch::direct(&projection, retired, PROXY_TOKEN_PLACEHOLDER)
        .apply_to(&file.path, &mut doc)?;

    let mut settings = settings_config
        .as_object()
        .cloned()
        .unwrap_or_else(Map::new);
    settings.insert("config".to_string(), Value::String(doc.to_string()));
    let row_table = row_table_name(settings_config);
    Ok(EditorView {
        inactive: inactive_fields(
            config_text(settings_config),
            &doc,
            row_table.as_deref(),
            projection.table_name(),
        ),
        settings: Value::Object(settings),
    })
}

/// MultiClaude's table name in the row (parsed by the projection rules; by `models.default` if it
/// cannot be parsed).
fn row_table_name(settings: &Value) -> Option<String> {
    if let Ok(projection) = GrokProjection::of(settings, false) {
        return projection.table_name().map(str::to_string);
    }
    config_text(settings)
        .parse::<DocumentMut>()
        .ok()?
        .get("models")?
        .get("default")?
        .as_str()
        .map(str::to_string)
}

/// Global settings stored in the row that do not take effect with switching.
fn inactive_fields(
    row_text: &str,
    display: &DocumentMut,
    row_table: Option<&str>,
    shown_table: Option<&str>,
) -> Vec<InactiveField> {
    let Ok(row) = row_text.parse::<DocumentMut>() else {
        return Vec::new();
    };
    let cc_tables: Vec<&str> = row_table.into_iter().chain(shown_table).collect();
    editor_toml::inactive_fields(entries(&row, &cc_tables), display)
}

/// One editor save: the content stored into the row, and the global changes to write into live.
pub(crate) struct GrokEditorPlan {
    pub row_settings: Value,
    pub edits: TomlEdits,
}

/// Splits the config in the editor: `models.default` and the model table are swapped into the row
/// (the rest of the row is kept as is), and the other parts are compared with `base` to get the
/// global settings the user changed. Official cards have no model table, so the row is kept as is.
pub(crate) fn plan_save(
    stored_row: Option<&Value>,
    edited: &Value,
    base: &Value,
    official: bool,
    on_conflict: ConflictPolicy,
) -> Result<GrokEditorPlan, AppError> {
    let edited_doc = parse_text(config_text(edited), "edited")?;
    let base_doc = parse_text(config_text(base), "base")?;
    let projection = GrokProjection::of(edited, official)?;
    let base_table = GrokProjection::of(base, official)
        .ok()
        .and_then(|base| base.table_name().map(str::to_string));
    let cc_tables: Vec<&str> = [projection.table_name(), base_table.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let edits = TomlEdits::between(
        &entries(&base_doc, &cc_tables),
        &entries(&edited_doc, &cc_tables),
        on_conflict,
    );
    let row_settings = if official {
        let mut row = edited.clone();
        row["config"] = Value::String(stored_row.map(config_text).unwrap_or_default().to_string());
        row
    } else {
        store_into_row(stored_row, edited, &projection)?
    };
    Ok(GrokEditorPlan {
        row_settings,
        edits,
    })
}

/// Stores the editor's `models.default` and model table back into the row: MultiClaude's original
/// table in the row is replaced by the editor's, the rest is kept as is (old versions use these
/// rows whole after a downgrade).
fn store_into_row(
    stored_row: Option<&Value>,
    edited: &Value,
    projection: &GrokProjection,
) -> Result<Value, AppError> {
    let mut row = edited.clone();
    let stored_text = stored_row.map(config_text).unwrap_or("");
    let mut doc = parse_text(stored_text, "stored")?;
    let retired: Vec<String> = stored_row.and_then(row_table_name).into_iter().collect();
    let patch = GrokConfigPatch {
        target: projection.table.clone(),
        retired,
        placeholder: None,
    };
    patch
        .apply_to(std::path::Path::new("config.toml"), &mut doc)
        .map_err(AppError::from)?;
    row["config"] = Value::String(doc.to_string());
    Ok(row)
}

/// Writes the changes saved by the editor into live. When `key_fields` has a value (editing the
/// current provider in direct mode), the model table is swapped to its one in the same write;
/// `prev` is the row before editing, used to infer the old table when there is no write record.
/// `set_pointer` is for adding the first provider, and the pointer settles with the operation.
pub(crate) fn write_live(
    db: &Database,
    edits: &TomlEdits,
    key_fields: Option<(Option<&Provider>, &Provider)>,
    set_pointer: bool,
) -> Result<(), AppError> {
    let (prev, projection) = match key_fields {
        Some((prev, target)) => (prev, Some(grok_direct::projection(target)?)),
        None => (None, None),
    };
    if projection.is_none() && edits.is_empty() {
        return Ok(());
    }
    let pointer = key_fields
        .filter(|_| set_pointer)
        .map(|(_, target)| target.id.clone());
    grok_direct::run_with_edits(
        db,
        if pointer.is_some() {
            op::SWITCH
        } else {
            op::APPLY
        },
        prev,
        projection.as_ref(),
        PendingTarget::pointer(pointer),
        Some(edits),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROW: &str = r#"[models]
default = "grok-4.5"

[model."grok-4.5"]
model = "a"
name = "A"
base_url = "https://a.example/v1"
api_key = "key-a"
api_backend = "responses"
context_window = 500000
"#;

    const LIVE: &str = r#"[ui]
theme = "dark"

[models]
default = "grok-4.5"
web_search = "grok-4.6"

[model."grok-4.5"]
model = "a"
name = "A"
base_url = "https://a.example/v1"
api_key = "key-a"
api_backend = "responses"
context_window = 500000

[model.mine]
model = "m"
"#;

    #[test]
    fn global_changes_skip_the_cc_switch_table_and_the_default() {
        let edited = LIVE
            .replace("theme = \"dark\"", "theme = \"light\"")
            .replace("model = \"a\"", "model = \"b\"")
            .replace("model = \"m\"", "model = \"n\"");
        let plan = plan_save(
            Some(&json!({ "config": ROW })),
            &json!({ "config": edited }),
            &json!({ "config": LIVE }),
            false,
            ConflictPolicy::Refuse,
        )
        .unwrap();
        assert_eq!(plan.edits.paths(), vec!["ui.theme", "model.mine"]);
        let row = plan.row_settings["config"].as_str().unwrap();
        assert!(row.contains("model = \"b\""), "{row}");
        assert!(!row.contains("[ui]"), "global settings go to live: {row}");
    }

    #[test]
    fn renaming_the_table_replaces_the_one_in_the_row() {
        let edited = LIVE.replace("grok-4.5", "grok-4.6");
        let plan = plan_save(
            Some(&json!({ "config": format!("{ROW}\n[mcp_servers.fs]\ncommand = \"x\"\n") })),
            &json!({ "config": edited }),
            &json!({ "config": LIVE }),
            false,
            ConflictPolicy::Refuse,
        )
        .unwrap();
        // Both the original grok-4.5 in the display and the new grok-4.6 are MultiClaude's tables
        // and do not count as global changes.
        assert!(plan.edits.is_empty(), "{:?}", plan.edits.paths());
        let row: toml::Table =
            toml::from_str(plan.row_settings["config"].as_str().unwrap()).unwrap();
        assert_eq!(row["models"]["default"].as_str(), Some("grok-4.6"));
        assert!(row["model"].get("grok-4.5").is_none());
        assert!(row["model"].get("grok-4.6").is_some());
        assert!(row.contains_key("mcp_servers"), "the rest of the row stays");
    }

    #[test]
    fn official_cards_keep_their_row() {
        let plan = plan_save(
            Some(&json!({ "config": "" })),
            &json!({ "config": "[ui]\ntheme = \"dark\"\n" }),
            &json!({ "config": "[ui]\ntheme = \"dark\"\n" }),
            true,
            ConflictPolicy::Refuse,
        )
        .unwrap();
        assert_eq!(plan.row_settings, json!({ "config": "" }));
        assert!(plan.edits.is_empty());
    }
}

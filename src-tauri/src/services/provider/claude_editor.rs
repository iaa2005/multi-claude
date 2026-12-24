//! Claude Code provider editor: the JSON at the bottom is "what settings.json looks like after
//! switching to this provider".
//!
//! - Display: do a switch projection on the current live in memory, with the same patch as
//!   switching: key fields and exclusive fields are replaced with this provider's, and the rest is
//!   live as is. The same applies whether editing the current provider, a non-current one or
//!   adding a new one.
//! - Save: key fields and exclusive fields are written back into this provider's row (the rest of
//!   the row is kept as is); changes to the remaining part are Claude Code's global settings and
//!   are written into live through the engine, changing only the keys the user touched. When
//!   editing the current provider in direct mode, key fields and exclusive fields are also put
//!   into live in the same write.
//! - Three-way comparison: every change carries the original value from when the editor was
//!   opened. If another program has since changed this key in live to a third value, that is a
//!   conflict and the user chooses which side to keep; unchanged keys are not submitted, so nobody
//!   else's changes get overwritten.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::app_config::AppType;
use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::read_current;
use crate::live::floor;
use crate::live::patch::json::{self as patch_json, JsonPatch};
use crate::live::patch::{KeyPath, LivePatch, LiveWriteError};
use crate::live::project::claude::{direct_patch, project_onto, store_into_row, ClaudeProjection};
use crate::mode::operation::{AppWrite, FileChange};
use crate::mode::state::{op, PendingTarget};
use crate::provider::Provider;
use crate::store::AppState;

use super::claude_direct;

/// Internal fields old versions kept in settings: never written into live, and not counted as
/// "fields that don't take effect on switching" either.
const INTERNAL_TOP: &[&str] = &[
    "api_format",
    "apiFormat",
    "openrouter_compat_mode",
    "openrouterCompatMode",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorView {
    /// The full config shown in the editor.
    pub settings: Value,
    /// Fields saved in the row but not taking effect on switching (listed only when the value
    /// differs from the one shown).
    pub inactive: Vec<InactiveField>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InactiveField {
    /// Key path, such as `["env", "API_TIMEOUT_MS"]` or `["hooks"]`.
    pub path: Vec<String>,
    pub value: Value,
}

/// What to do when a key in live was changed by another program during editing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictPolicy {
    /// Report a conflict and write nothing.
    #[default]
    Refuse,
    /// Overwrite with the value from the editor.
    KeepMine,
    /// Conflicting keys keep the external value; the other changes are written as usual.
    KeepTheirs,
}

impl ConflictPolicy {
    /// Three-way comparison: `conflict` gives the display name of a conflicting change (the
    /// current value in live is neither the one from when the editor was opened nor the one to be
    /// written). On conflict, according to the policy, reject as a whole, skip the conflicting
    /// changes or write anyway; returns the changes to write.
    pub(crate) fn resolve<'c, C>(
        self,
        path: &Path,
        changes: &'c [C],
        conflict: impl Fn(&C) -> Option<String>,
    ) -> Result<Vec<&'c C>, LiveWriteError> {
        let mut conflicts = Vec::new();
        let mut accepted = Vec::new();
        for change in changes {
            if let Some(key) = conflict(change) {
                conflicts.push(key);
                if self == Self::KeepTheirs {
                    continue;
                }
            }
            accepted.push(change);
        }
        if !conflicts.is_empty() && self == Self::Refuse {
            return Err(LiveWriteError::EditConflict {
                path: path.to_path_buf(),
                keys: conflicts,
            });
        }
        Ok(accepted)
    }
}

/// Context submitted along with the provider when the editor saves.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorSave {
    /// The full config shown when the editor was opened (in the add dialog, live without the
    /// preset applied yet).
    pub base: Value,
    /// Add dialog (Codex, Gemini CLI, Grok Build): the draft (preset or template) projected into
    /// `base`.
    /// Exclusive fields present in the display but not in the draft were brought in from live and
    /// don't belong to the new provider.
    #[serde(default)]
    pub draft: Option<Value>,
    #[serde(default)]
    pub on_conflict: ConflictPolicy,
}

/// Content shown by the editor. `settings_config` is this provider's row (an empty object when
/// adding).
pub fn view(state: &AppState, settings_config: &Value) -> Result<EditorView, AppError> {
    let file = claude_direct::settings_file();
    let pre = read_current(&file.path)?;
    let (live, _) = patch_json::parse(&file.path, pre.as_deref())?;
    let prev = live_exclusive_owner(state)?;
    let settings = project_onto(
        &file.path,
        &live,
        prev.as_ref(),
        &ClaudeProjection::of(settings_config),
    )?;
    Ok(EditorView {
        inactive: inactive_fields(settings_config, &settings),
        settings,
    })
}

/// Who brought in the exclusive fields in live: the proxy contract when attached to the proxy,
/// otherwise the provider the direct pointer points to.
fn live_exclusive_owner(state: &AppState) -> Result<Option<ClaudeProjection>, AppError> {
    let mode = crate::mode::current::mode_state(&AppType::Claude);
    if mode.attached {
        if let Some(contract) = mode.contract {
            return Ok(Some(ClaudeProjection {
                exclusive: contract.exclusive,
                ..ClaudeProjection::default()
            }));
        }
    }
    Ok(
        crate::mode::current::direct_provider(&state.db, &AppType::Claude)?
            .map(|row| ClaudeProjection::of(&row.settings_config)),
    )
}

fn inactive_fields(row: &Value, display: &Value) -> Vec<InactiveField> {
    let mut fields = Vec::new();
    if let Some(root) = row.as_object() {
        for (key, value) in root {
            if key == "env" || floor::claude_floor_top(key) || INTERNAL_TOP.contains(&key.as_str())
            {
                continue;
            }
            if display.get(key) != Some(value) {
                fields.push(InactiveField {
                    path: vec![key.clone()],
                    value: value.clone(),
                });
            }
        }
    }
    if let Some(env) = row.get("env").and_then(Value::as_object) {
        for (key, value) in env {
            if floor::claude_floor_env(key) || floor::claude_exclusive_env(key) {
                continue;
            }
            if display.get("env").and_then(|env| env.get(key)) != Some(value) {
                fields.push(InactiveField {
                    path: vec!["env".to_string(), key.clone()],
                    value: value.clone(),
                });
            }
        }
    }
    fields
}

/// One change to the JSON global settings in the editor.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JsonChange {
    pub path: KeyPath,
    /// Value when the editor was opened; `None` means the key didn't exist then.
    pub before: Option<Value>,
    /// Value saved; `None` means delete.
    pub after: Option<Value>,
}

impl JsonChange {
    /// This position in live is now `now`: neither the value from when the editor was opened nor
    /// the value to be written.
    pub(crate) fn conflicts_with(&self, now: Option<&Value>) -> Option<String> {
        (now != self.before.as_ref() && now != self.after.as_ref()).then(|| self.path.to_string())
    }

    /// Gather the changes to write into one patch.
    pub(crate) fn patch(changes: &[&Self]) -> JsonPatch {
        let mut patch = JsonPatch::default();
        for change in changes {
            match &change.after {
                Some(value) => patch.set.push((change.path.clone(), value.clone())),
                None => patch.remove.push(change.path.clone()),
            }
        }
        patch
    }
}

/// One editor save: the content to store in the row, and the global changes to write into live.
#[derive(Debug, Clone)]
pub(crate) struct EditorPlan {
    pub row_settings: Value,
    changes: Vec<JsonChange>,
}

/// Split the full config in the editor: key fields and exclusive fields go into `stored_row`
/// (`None` when adding), and the rest is compared with `base` to get the global settings the user
/// changed.
///
/// Exclusive fields present in the display but not in the row were brought in from live (written
/// by the user themselves, or left by the previous provider with the value since changed) and
/// don't belong to this provider: if the user didn't touch them they aren't collected into the
/// row, otherwise switching away would delete the user's own settings; if the user deleted them
/// they are deleted from live. The add dialog's `base` is live without the preset applied, so
/// exclusive fields that come with the preset are not in it.
pub(crate) fn plan_save(
    stored_row: Option<&Value>,
    edited: &Value,
    base: &Value,
) -> Result<EditorPlan, AppError> {
    for (name, doc) in [("edited", edited), ("base", base)] {
        let shaped = doc.is_object()
            && doc
                .get("env")
                .is_none_or(|env| env.is_object() || env.is_null());
        if !shaped {
            return Err(AppError::localized(
                "provider.claude.editor.invalid_shape",
                format!("Claude 配置必须是 JSON 对象，env 也必须是对象（{name}）"),
                format!("Claude configuration and its env must be JSON objects ({name})"),
            ));
        }
    }
    let empty = Value::Object(Map::new());
    let stored = stored_row.unwrap_or(&empty);
    let env_value = |doc: &Value, key: &str| doc.get("env").and_then(|env| env.get(key)).cloned();
    let from_live: Vec<String> = base
        .get("env")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(Map::keys)
        .filter(|key| floor::claude_exclusive_env(key) && env_value(stored, key).is_none())
        .cloned()
        .collect();

    let mut projection = ClaudeProjection::of(edited);
    projection.exclusive.retain(|key, value| {
        !from_live.contains(key) || env_value(base, key).as_ref() != Some(value)
    });
    let removed_from_live: Vec<String> = from_live
        .into_iter()
        .filter(|key| env_value(edited, key).is_none())
        .collect();
    Ok(EditorPlan {
        row_settings: store_into_row(stored, &projection),
        changes: global_changes(base, edited, &removed_from_live),
    })
}

/// `removed_from_live`: exclusive fields brought in from live that the user deleted, to be deleted
/// from live. The other exclusive fields belong to the provider row and don't count as global
/// changes.
fn global_changes(base: &Value, edited: &Value, removed_from_live: &[String]) -> Vec<JsonChange> {
    let top = |doc: &Value| doc.as_object().cloned().unwrap_or_default();
    let env = |doc: &Value| {
        doc.get("env")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };

    let mut changes = Vec::new();
    diff_level(
        &KeyPath::root(),
        &top(base),
        &top(edited),
        |key| key == "env" || floor::claude_floor_top(key) || INTERNAL_TOP.contains(&key),
        &mut changes,
    );
    diff_level(
        &KeyPath::new(&["env"]),
        &env(base),
        &env(edited),
        |key| {
            floor::claude_floor_env(key)
                || (floor::claude_exclusive_env(key)
                    && !removed_from_live.iter().any(|removed| removed == key))
        },
        &mut changes,
    );
    changes
}

/// Keys changed at the same level: first in their original order, with newly added keys following
/// in the order they appear in the editor.
fn diff_level(
    parent: &KeyPath,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
    skip: impl Fn(&str) -> bool,
    changes: &mut Vec<JsonChange>,
) {
    let keys = before
        .keys()
        .chain(after.keys().filter(|key| !before.contains_key(*key)));
    for key in keys {
        if skip(key) || before.get(key) == after.get(key) {
            continue;
        }
        changes.push(JsonChange {
            path: parent.child(key),
            before: before.get(key).cloned(),
            after: after.get(key).cloned(),
        });
    }
}

struct EditorPatch<'a> {
    changes: &'a [JsonChange],
    on_conflict: ConflictPolicy,
    key_fields: Option<JsonPatch>,
}

impl LivePatch for EditorPatch<'_> {
    fn apply(&self, path: &Path, pre: Option<&[u8]>) -> Result<Vec<u8>, LiveWriteError> {
        let (mut doc, style) = patch_json::parse(path, pre)?;
        let accepted = self.on_conflict.resolve(path, self.changes, |change| {
            change.conflicts_with(patch_json::value_at(&doc, &change.path))
        })?;
        JsonChange::patch(&accepted).apply_to(path, &mut doc)?;
        if let Some(key_fields) = &self.key_fields {
            key_fields.apply_to(path, &mut doc)?;
        }
        patch_json::serialize(path, &doc, &style)
    }
}

/// Whether to also put the key fields into live in the same write.
pub(crate) struct KeyFieldWrite<'a> {
    /// The version of the row live currently corresponds to (the row before editing; `None` when
    /// adding the first provider).
    pub prev: Option<&'a Provider>,
    pub target: &'a Provider,
    /// Also change the current provider to `target` (adding the first provider).
    pub set_pointer: bool,
}

/// Write the changes saved by the editor into live. Do nothing when there is nothing to write.
pub(crate) fn write_live(
    db: &Database,
    plan: &EditorPlan,
    on_conflict: ConflictPolicy,
    key_fields: Option<KeyFieldWrite<'_>>,
) -> Result<(), AppError> {
    if plan.changes.is_empty() && key_fields.is_none() {
        return Ok(());
    }
    let pointer = key_fields
        .as_ref()
        .filter(|write| write.set_pointer)
        .map(|write| write.target.id.clone());
    let key_patch = key_fields.map(|write| {
        let prev = write
            .prev
            .map(|provider| ClaudeProjection::of(&provider.settings_config));
        direct_patch(
            prev.as_ref(),
            &ClaudeProjection::of(&write.target.settings_config),
        )
    });
    let patch = EditorPatch {
        changes: &plan.changes,
        on_conflict,
        key_fields: key_patch,
    };

    // The key field patch is computed from the row the caller read: complete the previous
    // operation first.
    AppWrite::begin(db, AppType::Claude.as_str())?.run(
        if pointer.is_some() {
            op::SWITCH
        } else {
            op::APPLY
        },
        &[FileChange {
            file: claude_direct::settings_file(),
            patch: &patch,
        }],
        PendingTarget::pointer(pointer),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn apply(
        changes: &[JsonChange],
        policy: ConflictPolicy,
        live: &Value,
    ) -> Result<Value, LiveWriteError> {
        let patch = EditorPatch {
            changes,
            on_conflict: policy,
            key_fields: None,
        };
        let out = patch.apply(
            Path::new("settings.json"),
            Some(live.to_string().as_bytes()),
        )?;
        Ok(serde_json::from_slice(&out).expect("json"))
    }

    #[test]
    fn only_global_settings_count_as_live_changes() {
        let base = json!({
            "env": { "ANTHROPIC_BASE_URL": "https://a.example", "DEBUG": "1" },
            "hooks": { "Stop": [] }
        });
        let edited = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://b.example",
                "CLAUDE_CODE_DISABLE_ARTIFACT": "1",
                "EXTRA": "x"
            },
            "hooks": { "Stop": [] },
            "alwaysThinkingEnabled": false,
            "apiFormat": "openai_chat"
        });
        let changes = global_changes(&base, &edited, &[]);
        assert_eq!(
            changes,
            vec![
                JsonChange {
                    path: KeyPath::new(&["alwaysThinkingEnabled"]),
                    before: None,
                    after: Some(json!(false)),
                },
                JsonChange {
                    path: KeyPath::new(&["env", "DEBUG"]),
                    before: Some(json!("1")),
                    after: None,
                },
                JsonChange {
                    path: KeyPath::new(&["env", "EXTRA"]),
                    before: None,
                    after: Some(json!("x")),
                },
            ]
        );
    }

    #[test]
    fn saving_splits_the_row_from_the_global_settings() {
        let stored = json!({
            "env": { "ANTHROPIC_BASE_URL": "https://old.example", "API_TIMEOUT_MS": "300000" },
            "hooks": { "Stop": ["from backfill"] }
        });
        let base = json!({ "env": { "ANTHROPIC_BASE_URL": "https://old.example" } });
        let edited = json!({
            "env": { "ANTHROPIC_BASE_URL": "https://new.example", "DEBUG": "1" }
        });
        let plan = plan_save(Some(&stored), &edited, &base).expect("plan");
        assert_eq!(
            plan.row_settings,
            json!({
                "env": { "ANTHROPIC_BASE_URL": "https://new.example", "API_TIMEOUT_MS": "300000" },
                "hooks": { "Stop": ["from backfill"] }
            })
        );
        assert_eq!(plan.changes.len(), 1);

        let err = plan_save(None, &json!({ "env": "oops" }), &base).expect_err("bad shape");
        assert!(err.to_string().contains("env"), "{err}");
    }

    #[test]
    fn a_key_changed_elsewhere_is_a_conflict_unless_the_user_picks_a_side() {
        let changes = vec![
            JsonChange {
                path: KeyPath::new(&["x"]),
                before: Some(json!(1)),
                after: Some(json!(2)),
            },
            JsonChange {
                path: KeyPath::new(&["y"]),
                before: None,
                after: Some(json!("mine")),
            },
        ];
        // x=1 when the window was opened, Claude Code then changed it to 3; the user changed it
        // to 2 in the old window.
        let live = json!({ "x": 3, "z": true });
        match apply(&changes, ConflictPolicy::Refuse, &live) {
            Err(LiveWriteError::EditConflict { keys, .. }) => assert_eq!(keys, vec!["x"]),
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert_eq!(
            apply(&changes, ConflictPolicy::KeepMine, &live).unwrap(),
            json!({ "x": 2, "z": true, "y": "mine" })
        );
        assert_eq!(
            apply(&changes, ConflictPolicy::KeepTheirs, &live).unwrap(),
            json!({ "x": 3, "z": true, "y": "mine" })
        );
        // The external side has already changed it to the same value: not a conflict.
        assert_eq!(
            apply(&changes, ConflictPolicy::Refuse, &json!({ "x": 2 })).unwrap(),
            json!({ "x": 2, "y": "mine" })
        );
    }

    #[test]
    fn inactive_fields_list_row_values_that_would_not_show_up() {
        let row = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://a.example",
                "API_TIMEOUT_MS": "300000",
                "ENABLE_TOOL_SEARCH": "true"
            },
            "hooks": { "Stop": [] },
            "theme": "dark",
            "apiFormat": "anthropic"
        });
        let display = json!({
            "env": { "ANTHROPIC_BASE_URL": "https://a.example", "ENABLE_TOOL_SEARCH": "true" },
            "hooks": { "Stop": [] }
        });
        assert_eq!(
            inactive_fields(&row, &display),
            vec![
                InactiveField {
                    path: vec!["theme".into()],
                    value: json!("dark"),
                },
                InactiveField {
                    path: vec!["env".into(), "API_TIMEOUT_MS".into()],
                    value: json!("300000"),
                },
            ]
        );
    }
}

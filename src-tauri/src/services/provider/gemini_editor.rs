//! Gemini CLI provider editor: the environment variables and settings.json at the bottom are "what
//! these two files look like after switching to this provider".
//!
//! - Display: a switch projection applied to the current live in memory (using the same patch as
//!   switching): the key fields in `.env` are replaced by this provider's, only the auth method
//!   and model name in `settings.json` are changed, and the rest is as in live.
//! - Save: key fields are written back to this provider's row (the rest of the row is kept as is);
//!   the other changes are Gemini CLI global settings, written into live through the engine,
//!   changing only keys the user touched. When editing the current provider in direct mode, the
//!   key fields are also swapped into live in the same write.
//! - Three-way comparison: every change carries the original value from when the editor was
//!   opened; if live has been changed to a third value by another program, it is a conflict, and
//!   the user chooses which side to keep.
//!
//! Granularity of changes: `.env` by variable; settings.json by leaf (descend when both sides are
//! objects). The auth method and model name are key fields and do not count as global changes; the
//! auth method is determined by the provider type, so editing it in the editor is not saved
//! either.

use std::path::Path;

use serde_json::{Map, Value};

use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::read_current;
use crate::live::floor;
use crate::live::patch::dotenv::{self, DotenvPatch};
use crate::live::patch::json::{self as patch_json, value_at, JsonPatch};
use crate::live::patch::{KeyPath, LivePatch, LiveWriteError};
use crate::live::project::gemini::GeminiProjection;
use crate::mode::state::{op, PendingTarget};
use crate::provider::Provider;
use crate::store::AppState;

use super::claude_editor::{ConflictPolicy, EditorView, InactiveField, JsonChange};
use super::gemini_direct;

fn floor_paths() -> impl Iterator<Item = KeyPath> {
    floor::GEMINI_FLOOR_SETTINGS
        .iter()
        .map(|segments| KeyPath::new(segments))
}

fn env_of(settings: &Value) -> Map<String, Value> {
    settings
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn config_of(settings: &Value) -> Value {
    match settings.get("config") {
        Some(config) if config.is_object() => config.clone(),
        _ => Value::Object(Map::new()),
    }
}

/// What the editor displays. `settings_config` is this provider's row; `category` is used to
/// recognize official cards.
pub fn view(
    _state: &AppState,
    settings_config: &Value,
    category: Option<&str>,
) -> Result<EditorView, AppError> {
    let projection = GeminiProjection::of(settings_config, category == Some("official"));

    let env_file = gemini_direct::env_file();
    let env_pre = read_current(&env_file.path)?;
    let env_bytes = projection
        .env_patch()
        .apply(&env_file.path, env_pre.as_deref())?;
    let env: Map<String, Value> = dotenv::entries(&String::from_utf8_lossy(&env_bytes))
        .into_iter()
        .map(|(key, value)| (key, Value::String(value)))
        .collect();

    let settings_file = gemini_direct::settings_file();
    let settings_pre = read_current(&settings_file.path)?;
    let (mut config, _) = patch_json::parse(&settings_file.path, settings_pre.as_deref())?;
    projection
        .settings_patch()
        .apply_to(&settings_file.path, &mut config)?;

    let mut shown = settings_config.as_object().cloned().unwrap_or_default();
    shown.insert("env".to_string(), Value::Object(env.clone()));
    shown.insert("config".to_string(), config.clone());
    Ok(EditorView {
        inactive: inactive_fields(settings_config, &env, &config),
        settings: Value::Object(shown),
    })
}

/// Settings stored in the row that do not take effect with switching (listed only when the value
/// differs from the displayed one): non-key environment variables, and top-level keys of
/// settings.json (compared after removing key fields).
fn inactive_fields(row: &Value, env: &Map<String, Value>, config: &Value) -> Vec<InactiveField> {
    let mut fields = Vec::new();
    for (key, value) in env_of(row) {
        if floor::gemini_floor_env(&key) || !value.is_string() {
            continue;
        }
        if env.get(&key) != Some(&value) {
            fields.push(InactiveField {
                path: vec!["env".to_string(), key],
                value,
            });
        }
    }
    let row_config = strip_floor(&KeyPath::root(), &config_of(row)).unwrap_or_default();
    let shown = strip_floor(&KeyPath::root(), config).unwrap_or_default();
    if let Some(row_config) = row_config.as_object() {
        for (key, value) in row_config {
            if shown.get(key) != Some(value) {
                fields.push(InactiveField {
                    path: vec!["config".to_string(), key.clone()],
                    value: value.clone(),
                });
            }
        }
    }
    fields
}

/// `value` is at `at`; remove the key fields under it, and remove objects that become empty as a
/// result. Returns `None` when `value` itself becomes empty: same as when opening the editor, an
/// object with only key fields is treated as nonexistent.
fn strip_floor(at: &KeyPath, value: &Value) -> Option<Value> {
    let mut value = value.clone();
    for floor_path in floor_paths() {
        let Some(rest) = floor_path.0.strip_prefix(at.0.as_slice()) else {
            continue;
        };
        if rest.is_empty() || remove_pruning(&mut value, rest) {
            return None;
        }
    }
    Some(value)
}

/// Deletes `path`, along with parent objects that become empty as a result. Returns whether
/// `value` itself became empty because of it.
fn remove_pruning(value: &mut Value, path: &[String]) -> bool {
    let Some((first, rest)) = path.split_first() else {
        return false;
    };
    let Some(map) = value.as_object_mut() else {
        return false;
    };
    if rest.is_empty() {
        if map.shift_remove(first).is_none() {
            return false;
        }
    } else {
        let Some(child) = map.get_mut(first) else {
            return false;
        };
        if !remove_pruning(child, rest) {
            return false;
        }
        map.shift_remove(first);
    }
    map.is_empty()
}

/// Puts the key fields back in place (filling in missing parent objects); if the user changed some
/// level into a non-object they cannot be put back, so skip.
fn restore(doc: &mut Value, path: &[String], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut current = doc;
    for segment in parents {
        let Some(map) = current.as_object_mut() else {
            return;
        };
        current = map
            .entry(segment.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    if let Some(map) = current.as_object_mut() {
        map.insert(last.clone(), value);
    }
}

/// A change of one variable in `.env`.
#[derive(Debug, Clone, PartialEq)]
struct EnvChange {
    key: String,
    /// Value when the editor was opened; `None` means it did not exist then.
    before: Option<String>,
    /// Saved value; `None` means delete.
    after: Option<String>,
}

/// The global changes one editor save writes into live.
#[derive(Debug, Clone)]
pub(crate) struct GeminiEdits {
    env: Vec<EnvChange>,
    settings: Vec<JsonChange>,
    on_conflict: ConflictPolicy,
}

impl GeminiEdits {
    pub(crate) fn touches_env(&self) -> bool {
        !self.env.is_empty()
    }

    pub(crate) fn touches_settings(&self) -> bool {
        !self.settings.is_empty()
    }
}

fn env_changes(base: &Map<String, Value>, edited: &Map<String, Value>) -> Vec<EnvChange> {
    let text = |map: &Map<String, Value>, key: &str| {
        map.get(key).and_then(Value::as_str).map(str::to_string)
    };
    base.keys()
        .chain(edited.keys().filter(|key| !base.contains_key(*key)))
        .filter(|key| !floor::gemini_floor_env(key))
        .filter_map(|key| {
            let before = text(base, key);
            let after = text(edited, key);
            (before != after).then(|| EnvChange {
                key: key.clone(),
                before,
                after,
            })
        })
        .collect()
}

fn json_changes(base: &Value, edited: &Value) -> Vec<JsonChange> {
    let object = |doc: &Value| {
        strip_floor(&KeyPath::root(), doc)
            .and_then(|doc| doc.as_object().cloned())
            .unwrap_or_default()
    };
    let mut changes = Vec::new();
    diff_objects(
        &KeyPath::root(),
        &object(base),
        &object(edited),
        &mut changes,
    );
    changes
}

/// Descend when both sides are objects; otherwise the whole value counts as one change. Keeps the
/// original order first, with newly added keys after.
fn diff_objects(
    parent: &KeyPath,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
    changes: &mut Vec<JsonChange>,
) {
    let keys = before
        .keys()
        .chain(after.keys().filter(|key| !before.contains_key(*key)));
    for key in keys {
        match (before.get(key), after.get(key)) {
            (Some(Value::Object(old)), Some(Value::Object(new))) => {
                diff_objects(&parent.child(key), old, new, changes)
            }
            (old, new) if old != new => changes.push(JsonChange {
                path: parent.child(key),
                before: old.cloned(),
                after: new.cloned(),
            }),
            _ => {}
        }
    }
}

/// Writes `.env`: first apply the editor's changes by three-way comparison, then swap the key
/// fields.
pub(crate) struct EnvWrite<'a> {
    pub edits: Option<&'a GeminiEdits>,
    pub key_fields: Option<DotenvPatch>,
}

impl LivePatch for EnvWrite<'_> {
    fn apply(&self, path: &Path, pre: Option<&[u8]>) -> Result<Vec<u8>, LiveWriteError> {
        let mut bytes = pre.map(<[u8]>::to_vec);
        if let Some(edits) = self.edits.filter(|edits| edits.touches_env()) {
            let text = match pre {
                Some(bytes) => crate::live::patch::decode_utf8(path, bytes)?,
                None => "",
            };
            let current = dotenv::entries(text);
            let current_of = |key: &str| {
                current
                    .iter()
                    .find(|(existing, _)| existing == key)
                    .map(|(_, value)| value.clone())
            };
            let accepted = edits.on_conflict.resolve(path, &edits.env, |change| {
                let now = current_of(&change.key);
                (now != change.before && now != change.after)
                    .then(|| format!(".env {}", change.key))
            })?;
            let mut patch = DotenvPatch::default();
            for change in accepted {
                match &change.after {
                    Some(value) => patch.set.push((change.key.clone(), value.clone())),
                    None => patch.remove.push(change.key.clone()),
                }
            }
            bytes = Some(patch.apply(path, bytes.as_deref())?);
        }
        match &self.key_fields {
            Some(key_fields) => key_fields.apply(path, bytes.as_deref()),
            None => Ok(bytes.unwrap_or_default()),
        }
    }
}

/// Writes `settings.json`: first apply the editor's changes by three-way comparison (when a change
/// replaces a whole object, keep the key fields inside at live's original values), then swap the
/// key fields.
pub(crate) struct SettingsWrite<'a> {
    pub edits: Option<&'a GeminiEdits>,
    pub key_fields: Option<JsonPatch>,
}

impl LivePatch for SettingsWrite<'_> {
    fn apply(&self, path: &Path, pre: Option<&[u8]>) -> Result<Vec<u8>, LiveWriteError> {
        let (mut doc, style) = patch_json::parse(path, pre)?;
        if let Some(edits) = self.edits.filter(|edits| edits.touches_settings()) {
            let accepted = edits.on_conflict.resolve(path, &edits.settings, |change| {
                let now =
                    value_at(&doc, &change.path).and_then(|value| strip_floor(&change.path, value));
                change.conflicts_with(now.as_ref())
            })?;
            let patch = JsonChange::patch(&accepted);
            let kept: Vec<(KeyPath, Value)> = floor_paths()
                .filter_map(|floor_path| {
                    let value = value_at(&doc, &floor_path)?.clone();
                    Some((floor_path, value))
                })
                .collect();
            patch.apply_to(path, &mut doc)?;
            for (floor_path, value) in kept {
                restore(&mut doc, &floor_path.0, value);
            }
        }
        if let Some(key_fields) = &self.key_fields {
            key_fields.apply_to(path, &mut doc)?;
        }
        patch_json::serialize(path, &doc, &style)
    }
}

/// One editor save: the content stored into the row, and the global changes to write into live.
pub(crate) struct GeminiEditorPlan {
    pub row_settings: Value,
    pub edits: GeminiEdits,
}

/// Splits the config in the editor: key fields are swapped into the row (the rest of the row is
/// kept as is), and the other parts are compared with `base` to get the global settings the user
/// changed.
pub(crate) fn plan_save(
    stored_row: Option<&Value>,
    edited: &Value,
    base: &Value,
    on_conflict: ConflictPolicy,
) -> Result<GeminiEditorPlan, AppError> {
    for (name, doc) in [("edited", edited), ("base", base)] {
        crate::gemini_config::validate_gemini_settings(doc).map_err(|err| {
            AppError::localized(
                "provider.gemini.editor.invalid_shape",
                format!("Gemini 配置格式错误（{name}）：{err}"),
                format!("Invalid Gemini configuration ({name}): {err}"),
            )
        })?;
    }
    Ok(GeminiEditorPlan {
        row_settings: store_into_row(stored_row, edited),
        edits: GeminiEdits {
            env: env_changes(&env_of(base), &env_of(edited)),
            settings: json_changes(&config_of(base), &config_of(edited)),
            on_conflict,
        },
    })
}

/// Stores the editor's key fields back into the row: the key fields of `env` and
/// `config.model.name` are replaced by the editor's, the rest is kept as is (old versions use
/// these rows whole after a downgrade). The auth method is determined by the provider type and is
/// not stored.
fn store_into_row(stored_row: Option<&Value>, edited: &Value) -> Value {
    let mut row = stored_row
        .filter(|row| row.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let root = row.as_object_mut().expect("row is an object");

    let mut env = root
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    env.retain(|key, _| !floor::gemini_floor_env(key));
    for (key, value) in env_of(edited) {
        if floor::gemini_floor_env(&key) && value.is_string() {
            env.insert(key, value);
        }
    }
    root.insert("env".to_string(), Value::Object(env));

    let model_name = edited
        .pointer("/config/model/name")
        .filter(|name| !name.is_null())
        .cloned();
    let mut config = root
        .get("config")
        .filter(|config| config.is_object())
        .cloned();
    match model_name {
        Some(name) => {
            let config = config.get_or_insert_with(|| Value::Object(Map::new()));
            let model = config
                .as_object_mut()
                .expect("config is an object")
                .entry("model")
                .or_insert_with(|| Value::Object(Map::new()));
            if !model.is_object() {
                *model = Value::Object(Map::new());
            }
            model
                .as_object_mut()
                .expect("model is an object")
                .insert("name".to_string(), name);
        }
        None => {
            if let Some(config) = config.as_mut() {
                remove_pruning(config, &["model".to_string(), "name".to_string()]);
            }
        }
    }
    if let Some(config) = config {
        root.insert("config".to_string(), config);
    }
    row
}

/// Writes the changes saved by the editor into live. When `key_fields` has a value (editing the
/// current provider in direct mode), the key fields are swapped to its ones in the same write;
/// `set_pointer` is for adding the first provider, and the pointer settles with the operation.
pub(crate) fn write_live(
    db: &Database,
    edits: &GeminiEdits,
    key_fields: Option<&Provider>,
    set_pointer: bool,
) -> Result<(), AppError> {
    let projection = key_fields.map(gemini_direct::projection).transpose()?;
    if projection.is_none() && !edits.touches_env() && !edits.touches_settings() {
        return Ok(());
    }
    let pointer = key_fields
        .filter(|_| set_pointer)
        .map(|target| target.id.clone());
    gemini_direct::run_with_edits(
        db,
        if pointer.is_some() {
            op::SWITCH
        } else {
            op::APPLY
        },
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

    fn settings_apply(edits: &GeminiEdits, live: &Value) -> Result<Value, LiveWriteError> {
        let out = SettingsWrite {
            edits: Some(edits),
            key_fields: None,
        }
        .apply(
            Path::new("settings.json"),
            Some(live.to_string().as_bytes()),
        )?;
        Ok(serde_json::from_slice(&out).unwrap())
    }

    #[test]
    fn key_fields_are_not_global_changes() {
        let base = json!({
            "env": {"GEMINI_API_KEY": "a", "GEMINI_SANDBOX": "docker"},
            "config": {"model": {"name": "m-a", "compressionThreshold": 0.5}, "security": {"auth": {"selectedType": "gemini-api-key"}}, "ui": {"theme": "dark"}},
        });
        let edited = json!({
            "env": {"GEMINI_API_KEY": "b", "DEBUG": "1"},
            "config": {"model": {"name": "m-b", "compressionThreshold": 0.6}, "security": {"auth": {"selectedType": "oauth-personal"}}, "ui": {"theme": "dark"}},
        });
        let plan = plan_save(None, &edited, &base, ConflictPolicy::Refuse).unwrap();
        assert_eq!(
            plan.edits.env,
            vec![
                EnvChange {
                    key: "GEMINI_SANDBOX".into(),
                    before: Some("docker".into()),
                    after: None
                },
                EnvChange {
                    key: "DEBUG".into(),
                    before: None,
                    after: Some("1".into())
                },
            ]
        );
        assert_eq!(
            plan.edits.settings,
            vec![JsonChange {
                path: KeyPath::new(&["model", "compressionThreshold"]),
                before: Some(json!(0.5)),
                after: Some(json!(0.6)),
            }]
        );
        assert_eq!(plan.row_settings["env"], json!({"GEMINI_API_KEY": "b"}));
        assert_eq!(
            plan.row_settings["config"],
            json!({"model": {"name": "m-b"}})
        );
    }

    #[test]
    fn saving_keeps_the_rest_of_the_row() {
        let stored = json!({
            "env": {"GEMINI_API_KEY": "a", "GEMINI_MODEL": "old", "HTTPS_PROXY": "x"},
            "config": {"model": {"name": "old", "maxSessionTurns": 3}, "mcpServers": {"fs": {}}},
        });
        let edited = json!({"env": {"GEMINI_API_KEY": "b"}, "config": {}});
        let plan = plan_save(Some(&stored), &edited, &edited, ConflictPolicy::Refuse).unwrap();
        assert_eq!(
            plan.row_settings,
            json!({
                "env": {"HTTPS_PROXY": "x", "GEMINI_API_KEY": "b"},
                "config": {"model": {"maxSessionTurns": 3}, "mcpServers": {"fs": {}}},
            })
        );
    }

    #[test]
    fn replacing_a_whole_object_keeps_the_live_key_fields() {
        let base = json!({"config": {"security": {"auth": {"selectedType": "gemini-api-key"}}}});
        let edited = json!({"config": {"security": "reset"}});
        let plan = plan_save(None, &edited, &base, ConflictPolicy::Refuse).unwrap();
        // A security with only key fields is treated as nonexistent: this is an addition, live
        // also has only key fields, so it is not a conflict. The user changed it into a
        // non-object, so the key fields cannot be put back.
        let live = json!({"security": {"auth": {"selectedType": "oauth-personal"}}});
        assert_eq!(
            settings_apply(&plan.edits, &live).unwrap(),
            json!({"security": "reset"})
        );

        let base = json!({"config": {"model": {"name": "m", "compressionThreshold": 0.5}}});
        let edited = json!({"config": {}});
        let plan = plan_save(None, &edited, &base, ConflictPolicy::Refuse).unwrap();
        let live = json!({"model": {"name": "live-m", "compressionThreshold": 0.5}, "ui": {}});
        assert_eq!(
            settings_apply(&plan.edits, &live).unwrap(),
            json!({"model": {"name": "live-m"}, "ui": {}})
        );
    }

    #[test]
    fn edits_detect_three_way_conflicts_in_the_env_file() {
        let base = json!({"env": {"DEBUG": "1"}});
        let edited = json!({"env": {"DEBUG": "2"}});
        let plan = plan_save(None, &edited, &base, ConflictPolicy::Refuse).unwrap();
        let write = EnvWrite {
            edits: Some(&plan.edits),
            key_fields: None,
        };
        let err = write
            .apply(Path::new(".env"), Some(b"# mine\nDEBUG=3\n"))
            .unwrap_err();
        assert!(matches!(err, LiveWriteError::EditConflict { .. }));
        let out = write
            .apply(Path::new(".env"), Some(b"# mine\nDEBUG=1\nX=y\n"))
            .unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "# mine\nDEBUG=2\nX=y\n");
    }
}

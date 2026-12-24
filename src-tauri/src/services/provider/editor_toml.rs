//! Shared part of the TOML config editors (the `config.toml` of Codex and Grok Build): splits the
//! config into locations that can be changed separately, computes which global settings the user
//! changed after opening the editor, and writes them into live by three-way comparison.
//!
//! Which locations count as global settings is decided by each app's editor (key fields and tables
//! MultiClaude writes do not count).

use std::path::Path;

use serde_json::Value;
use toml_edit::{DocumentMut, Item, Table, TableLike};

use crate::error::AppError;
use crate::live::patch::toml::TomlDocPatch;
use crate::live::patch::LiveWriteError;

use super::claude_editor::{ConflictPolicy, InactiveField};

/// The TOML text in the row (or editor content).
pub(crate) fn config_text(settings: &Value) -> &str {
    settings.get("config").and_then(Value::as_str).unwrap_or("")
}

/// Parses the TOML in the editor. `key` and `app` are used for errors, `what` states which one it
/// is.
pub(crate) fn parse_text(
    text: &str,
    key: &'static str,
    app: &str,
    what: &str,
) -> Result<DocumentMut, AppError> {
    text.parse::<DocumentMut>().map_err(|err| {
        AppError::localized(
            key,
            format!("{app} 配置不是合法的 TOML（{what}）：{err}"),
            format!("The {app} configuration is not valid TOML ({what}): {err}"),
        )
    })
}

/// Global settings stored in the row that do not take effect with switching (listed only when the
/// value differs from the displayed one). Values are TOML that can be copied as is.
pub(crate) fn inactive_fields(
    row_entries: Vec<Entry>,
    display: &DocumentMut,
) -> Vec<InactiveField> {
    row_entries
        .into_iter()
        .filter(|entry| item_at(display, &entry.path).map(render) != Some(render(&entry.item)))
        .map(|entry| {
            let mut fragment = DocumentMut::new();
            insert_at(&mut fragment, &entry.path, entry.item.clone());
            InactiveField {
                path: entry.path,
                value: Value::String(fragment.to_string()),
            }
        })
        .collect()
}

/// One separately changeable location and its content.
pub(crate) struct Entry {
    pub path: Vec<String>,
    pub item: Item,
}

/// Canonical text for comparison: ignores whitespace and comments on both sides.
pub(crate) fn render(item: &Item) -> String {
    let mut doc = DocumentMut::new();
    let mut item = item.clone();
    match &mut item {
        Item::Value(value) => value.decor_mut().clear(),
        Item::Table(table) => {
            table.decor_mut().clear();
            table.set_implicit(false);
        }
        _ => {}
    }
    doc.insert("v", item);
    doc.to_string().trim().to_string()
}

pub(crate) fn item_at<'a>(doc: &'a DocumentMut, path: &[String]) -> Option<&'a Item> {
    let (last, parents) = path.split_last()?;
    let mut current: &dyn TableLike = doc.as_table();
    for segment in parents {
        current = current.get(segment)?.as_table_like()?;
    }
    current.get(last)
}

/// One change to a global setting in the editor.
#[derive(Debug, Clone)]
struct Change {
    path: Vec<String>,
    /// Content when the editor was opened; `None` means it did not exist then.
    before: Option<String>,
    /// Saved content; `None` means delete.
    after: Option<Item>,
}

/// The global changes one editor save writes into live.
#[derive(Debug, Clone)]
pub(crate) struct TomlEdits {
    changes: Vec<Change>,
    on_conflict: ConflictPolicy,
}

impl TomlEdits {
    /// Computes the changes from the global settings at open and at save.
    pub(crate) fn between(base: &[Entry], edited: &[Entry], on_conflict: ConflictPolicy) -> Self {
        Self {
            changes: changes(base, edited),
            on_conflict,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Changed locations (`a.b`), in order.
    #[cfg(test)]
    pub(crate) fn paths(&self) -> Vec<String> {
        self.changes
            .iter()
            .map(|change| change.path.join("."))
            .collect()
    }

    /// Applies the changes to the live document by three-way comparison.
    pub(crate) fn apply_to(
        &self,
        path: &Path,
        doc: &mut DocumentMut,
    ) -> Result<(), LiveWriteError> {
        let accepted = self.on_conflict.resolve(path, &self.changes, |change| {
            let current = item_at(doc, &change.path).map(render);
            let after = change.after.as_ref().map(render);
            (current != change.before && current != after).then(|| change.path.join("."))
        })?;
        for change in accepted {
            match &change.after {
                Some(item) => insert_at(doc, &change.path, item.clone()),
                None => remove_at(doc, &change.path),
            }
        }
        Ok(())
    }
}

impl TomlDocPatch for TomlEdits {
    fn apply_to(&self, path: &Path, doc: &mut DocumentMut) -> Result<(), LiveWriteError> {
        Self::apply_to(self, path, doc)
    }
}

pub(crate) fn insert_at(doc: &mut DocumentMut, path: &[String], item: Item) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut current: &mut dyn TableLike = doc.as_table_mut();
    // An inline table (`model_providers = { … }`) can only hold values: tables must be converted
    // to inline tables.
    let mut inline = false;
    for segment in parents {
        if current.get(segment).and_then(Item::as_table_like).is_none() {
            current.insert(segment, Item::Table(Table::new()));
        }
        let child = current.get_mut(segment).expect("just ensured a table");
        inline = matches!(child, Item::Value(_));
        current = child.as_table_like_mut().expect("just ensured a table");
    }
    let item = match item {
        Item::Table(table) if inline => {
            Item::Value(toml_edit::Value::InlineTable(table.into_inline_table()))
        }
        other => other,
    };
    match current.get_mut(last) {
        Some(slot) => {
            let decor = match &*slot {
                Item::Value(value) => Some(value.decor().clone()),
                _ => None,
            };
            *slot = item;
            if let (Some(decor), Item::Value(value)) = (decor, slot) {
                *value.decor_mut() = decor;
            }
        }
        None => {
            current.insert(last, item);
        }
    }
}

pub(crate) fn remove_at(doc: &mut DocumentMut, path: &[String]) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut current: &mut dyn TableLike = doc.as_table_mut();
    for segment in parents {
        let Some(next) = current.get_mut(segment).and_then(Item::as_table_like_mut) else {
            return;
        };
        current = next;
    }
    current.remove(last);
}

fn changes(base_entries: &[Entry], edited_entries: &[Entry]) -> Vec<Change> {
    let render_of = |entries: &[Entry], path: &[String]| {
        entries
            .iter()
            .find(|entry| entry.path == path)
            .map(|entry| (render(&entry.item), entry.item.clone()))
    };
    let mut paths: Vec<Vec<String>> = base_entries
        .iter()
        .map(|entry| entry.path.clone())
        .collect();
    for entry in edited_entries {
        if !paths.contains(&entry.path) {
            paths.push(entry.path.clone());
        }
    }
    paths
        .into_iter()
        .filter_map(|path| {
            let before = render_of(base_entries, &path);
            let after = render_of(edited_entries, &path);
            if before.as_ref().map(|(text, _)| text) == after.as_ref().map(|(text, _)| text) {
                return None;
            }
            Some(Change {
                path,
                before: before.map(|(text, _)| text),
                after: after.map(|(_, item)| item),
            })
        })
        .collect()
}

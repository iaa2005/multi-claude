//! Grok Build projection: provider row -> `models.default` in `config.toml` and the whole
//! `[model."<name>"]` table written by MultiClaude.
//!
//! "Whole table" means all keys in the table (`model`, `base_url`, `api_key` / `env_key`, as well
//! as `reasoning_summary`, `extra_headers`, etc.): swapping only some of them would leave the
//! previous provider's `env_key` and model name, and after changing providers in the same table
//! the old credentials might still be used. The user's own other `[model.*]` tables are not
//! touched.
//!
//! When switching away, delete the table according to the write record, not by looking up
//! `models.default` in live: Grok's `/settings` changes it to a built-in model, and looking it up
//! that way would fail to delete the previous provider's table (see `mode::state::Written`).
//!
//! Grok has no provider-exclusive fields: the compatibility options are all in the model table and
//! switch with the whole table.

use std::path::Path;

use serde_json::{json, Value};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, TableLike};

use crate::error::AppError;
use crate::live::patch::toml::TomlDocPatch;
use crate::live::patch::{KeyPath, LiveWriteError};

/// The interface type the proxy contract writes into the model table (the local proxy only offers
/// Responses).
pub const PROXY_API_BACKEND: &str = "responses";

/// What a provider owns in `config.toml`.
#[derive(Debug, Clone)]
pub struct GrokProjection {
    /// The table name `models.default` points to and the whole table; the official card has none
    /// (Grok falls back to the built-in model and its own xAI login).
    pub table: Option<(String, Table)>,
}

impl GrokProjection {
    /// Extract the model table to write from a provider row. `official` is determined by the
    /// caller from the category.
    ///
    /// When the row's `models.default` does not resolve to a table (older versions' backfill saved
    /// a built-in model the user selected in Grok), take the only `[model.*]` table in the row; if
    /// there are several, report an error and let the user choose in the editor.
    pub fn of(settings: &Value, official: bool) -> Result<Self, AppError> {
        if official {
            return Ok(Self { table: None });
        }
        let text = settings
            .get("config")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AppError::localized(
                    "provider.grokbuild.config.missing",
                    "Grok Build 配置缺少 config 字段",
                    "Grok Build configuration is missing the config field",
                )
            })?;
        let doc = text.parse::<DocumentMut>().map_err(|error| {
            AppError::localized(
                "provider.grokbuild.config.invalid_toml",
                format!("Grok Build config.toml 格式错误: {error}"),
                format!("Invalid Grok Build config.toml: {error}"),
            )
        })?;
        let name = resolve_table_name(&doc)?;
        let table = doc
            .get("model")
            .and_then(Item::as_table_like)
            .and_then(|models| models.get(&name))
            .and_then(fresh_table)
            .expect("resolve_table_name 只返回存在的表");

        // Shape validation follows the existing rules (model, base_url, name, api_key / env_key,
        // api_backend, context_window), applied to this one normalized table.
        crate::grok_config::validate_config_toml(&normalized_text(&name, &table))?;
        Ok(Self {
            table: Some((name, table)),
        })
    }

    pub fn table_name(&self) -> Option<&str> {
        self.table.as_ref().map(|(name, _)| name.as_str())
    }

    /// Proxy contract: the routed provider's table, with address, Key and interface type replaced
    /// by the local proxy's. `env_key` is kept as is: Grok prefers the `api_key` in the table. The
    /// official card has no model table and cannot be a route (xAI login does not go through the
    /// local proxy).
    pub fn proxy_contract(
        route: &Self,
        proxy_base_url: &str,
        placeholder: &str,
    ) -> Result<Self, AppError> {
        let (name, table) = route.table.as_ref().ok_or_else(|| {
            AppError::localized(
                "provider.grokbuild.proxy.official",
                "Grok Build 官方账号不能经本地路由使用",
                "The official Grok Build account cannot be used through local routing",
            )
        })?;
        let mut table = table.clone();
        table.insert("base_url", toml_edit::value(proxy_base_url));
        table.insert("api_key", toml_edit::value(placeholder));
        table.insert("api_backend", toml_edit::value(PROXY_API_BACKEND));
        Ok(Self {
            table: Some((name.clone(), table)),
        })
    }

    /// Canonical form used for digests.
    pub fn to_value(&self) -> Value {
        match &self.table {
            Some((name, table)) => json!({"table": name, "toml": normalized_text(name, table)}),
            None => Value::Null,
        }
    }

    /// Table name in the write record.
    pub fn written_tables(&self) -> Vec<String> {
        self.table_name().map(str::to_string).into_iter().collect()
    }
}

/// Name of the table to write from the row: use `models.default` if it resolves to a table,
/// otherwise take the only table.
fn resolve_table_name(doc: &DocumentMut) -> Result<String, AppError> {
    let tables: Vec<String> = doc
        .get("model")
        .and_then(Item::as_table_like)
        .map(|models| {
            models
                .iter()
                .filter(|(_, item)| item.is_table_like())
                .map(|(name, _)| name.to_string())
                .collect()
        })
        .unwrap_or_default();
    let default = doc
        .get("models")
        .and_then(|models| models.get("default"))
        .and_then(Item::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if let Some(default) = default {
        if tables.iter().any(|name| name == default) {
            return Ok(default.to_string());
        }
    }
    match tables.as_slice() {
        [only] => Ok(only.clone()),
        [] => Err(AppError::localized(
            "provider.grokbuild.model.missing",
            "Grok Build 配置缺少 [model.<name>]",
            "Grok Build configuration is missing [model.<name>]",
        )),
        _ => Err(AppError::localized(
            "provider.grokbuild.default_model.ambiguous",
            format!(
                "Grok Build 配置的 models.default 指不到模型表，而行里有多张表（{}），请在编辑器里把 models.default 设成要用的那张",
                tables.join("、")
            ),
            format!(
                "models.default in this Grok Build configuration does not name a model table and there are several ({}); set models.default to the one to use in the editor",
                tables.join(", ")
            ),
        )),
    }
}

/// `[models] default = <name>` plus this one table, for validation and digests.
fn normalized_text(name: &str, table: &Table) -> String {
    let mut doc = DocumentMut::new();
    let mut models = Table::new();
    models.insert("default", toml_edit::value(name));
    doc.insert("models", Item::Table(models));
    let mut model = Table::new();
    model.set_implicit(true);
    model.insert(name, Item::Table(table.clone()));
    doc.insert("model", Item::Table(model));
    doc.to_string()
}

/// Copy a table in the row (standard or inline) into a new table without the original document's
/// layout and position.
///
/// Position numbers are computed against the original document; carried into live, they would sort
/// interleaved with live's own tables by number. A newly created table has no position and is
/// output after the preceding table.
fn fresh_table(item: &Item) -> Option<Table> {
    let source = item.as_table_like()?;
    Some(copy_table(source))
}

fn copy_table(source: &dyn TableLike) -> Table {
    let mut table = Table::new();
    for (key, item) in source.iter() {
        let copied = match item {
            Item::Value(value) => {
                let mut value = value.clone();
                value.decor_mut().clear();
                Item::Value(value)
            }
            Item::Table(sub) => Item::Table(copy_table(sub)),
            Item::ArrayOfTables(array) => {
                let mut copy = ArrayOfTables::new();
                for sub in array.iter() {
                    copy.push(copy_table(sub));
                }
                Item::ArrayOfTables(copy)
            }
            Item::None => continue,
        };
        table.insert(key, copied);
    }
    table
}

/// Patch: change `models.default` to the target table name (delete it for the official card),
/// delete the previous provider's table according to the write record, and write the target's
/// whole table.
#[derive(Debug, Clone, Default)]
pub struct GrokConfigPatch {
    pub target: Option<(String, Table)>,
    /// Tables in the last write record. The target's own table is not deleted; the whole-table
    /// replacement overwrites it.
    pub retired: Vec<String>,
    /// Tables with this value as `api_key` are all leftovers of MultiClaude's proxy contract and
    /// are always deleted (except the target's own table).
    pub placeholder: Option<String>,
}

impl GrokConfigPatch {
    pub fn direct(target: &GrokProjection, retired: Vec<String>, placeholder: &str) -> Self {
        Self {
            target: target.table.clone(),
            retired,
            placeholder: Some(placeholder.to_string()),
        }
    }

    pub fn apply_to(&self, path: &Path, doc: &mut DocumentMut) -> Result<(), LiveWriteError> {
        let target_name = self.target.as_ref().map(|(name, _)| name.as_str());
        let root = doc.as_table_mut();

        match target_name {
            Some(name) => {
                let models = table_mut(path, root, "models", true)?.expect("created");
                match models.get_mut("default") {
                    Some(Item::Value(slot)) => {
                        let decor = slot.decor().clone();
                        *slot = name.into();
                        *slot.decor_mut() = decor;
                    }
                    _ => {
                        models.insert("default", toml_edit::value(name));
                    }
                }
            }
            None => {
                if let Some(models) = table_mut(path, root, "models", false)? {
                    models.remove("default");
                }
            }
        }

        // Tables deleted this time (those in the write record, plus those left by the proxy
        // contract)
        let mut retired_here: Vec<String> = Vec::new();
        if let Some(tables) = table_mut(path, root, "model", false)? {
            let placeholder = self.placeholder.as_deref();
            let doomed: Vec<String> = tables
                .iter()
                .filter(|(name, item)| {
                    Some(*name) != target_name
                        && (self.retired.iter().any(|retired| retired == name)
                            || placeholder.is_some_and(|placeholder| {
                                item.as_table_like()
                                    .and_then(|table| table.get("api_key"))
                                    .and_then(Item::as_str)
                                    == Some(placeholder)
                            }))
                })
                .map(|(name, _)| name.to_string())
                .collect();
            for name in &doomed {
                tables.remove(name);
            }
            retired_here = doomed;
        }
        self.follow_session_summary(path, root, target_name, &retired_here)?;

        if let Some((name, table)) = &self.target {
            let tables = table_mut(path, root, "model", true)?.expect("created");
            let mut table = table.clone();
            match tables.get_mut(name) {
                Some(slot) => {
                    if let Item::Table(old) = slot {
                        *table.decor_mut() = old.decor().clone();
                        if let Some(position) = old.position() {
                            table.set_position(position);
                        }
                    }
                    *slot = Item::Table(table);
                }
                None => {
                    tables.insert(name, Item::Table(table));
                }
            }
        }

        // Also remove `[models]` and `[model]` when they end up empty: Grok recognizes the
        // official state by "these two tables are absent".
        for key in ["model", "models"] {
            if root
                .get(key)
                .and_then(Item::as_table_like)
                .is_some_and(|table| table.is_empty())
            {
                root.remove(key);
            }
        }
        Ok(())
    }
}

impl GrokConfigPatch {
    /// `models.session_summary`: the model Grok uses to generate session titles and summaries.
    /// When unset, Grok (tested on 1.0.50) uses the built-in `grok-4.6`, but sends the request to
    /// the address of the default model table; a third-party upstream does not know this model
    /// name, so title generation fails (#7003).
    ///
    /// When unset, or pointing to a table written by MultiClaude (the target table, one in the
    /// write record, one deleted this time), it follows the target: if there is a target, point to
    /// it; when switching to official, delete it. When it points to the user's own table or a
    /// built-in model, leave it.
    fn follow_session_summary(
        &self,
        path: &Path,
        root: &mut Table,
        target_name: Option<&str>,
        retired_here: &[String],
    ) -> Result<(), LiveWriteError> {
        let current = root
            .get("models")
            .and_then(|models| models.get("session_summary"))
            .and_then(Item::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        let follows = match current.as_deref() {
            None => true,
            Some(name) => {
                Some(name) == target_name
                    || self.retired.iter().any(|retired| retired == name)
                    || retired_here.iter().any(|retired| retired == name)
            }
        };
        if !follows {
            return Ok(());
        }
        match target_name {
            Some(name) => {
                let models = table_mut(path, root, "models", true)?.expect("created");
                match models.get_mut("session_summary") {
                    Some(Item::Value(slot)) => {
                        let decor = slot.decor().clone();
                        *slot = name.into();
                        *slot.decor_mut() = decor;
                    }
                    _ => {
                        models.insert("session_summary", toml_edit::value(name));
                    }
                }
            }
            None => {
                if let Some(models) = table_mut(path, root, "models", false)? {
                    models.remove("session_summary");
                }
            }
        }
        Ok(())
    }
}

impl TomlDocPatch for GrokConfigPatch {
    fn apply_to(&self, path: &Path, doc: &mut DocumentMut) -> Result<(), LiveWriteError> {
        Self::apply_to(self, path, doc)
    }
}

/// A table under the root; with `create`, it is created if missing (`model` is created as an
/// implicit table, so only `[model."<name>"]` is output).
fn table_mut<'a>(
    path: &Path,
    root: &'a mut Table,
    key: &str,
    create: bool,
) -> Result<Option<&'a mut dyn TableLike>, LiveWriteError> {
    if !root.contains_key(key) {
        if !create {
            return Ok(None);
        }
        let mut table = Table::new();
        table.set_implicit(key == "model");
        root.insert(key, Item::Table(table));
    }
    root.get_mut(key)
        .and_then(Item::as_table_like_mut)
        .map(Some)
        .ok_or_else(|| LiveWriteError::Shape {
            path: path.to_path_buf(),
            key_path: KeyPath::new(&[key]),
            expected: "表",
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::patch::LivePatch;

    const PLACEHOLDER: &str = "PROXY_MANAGED";

    fn row(config: &str) -> Value {
        json!({ "config": config })
    }

    fn apply(patch: &GrokConfigPatch, pre: &str) -> String {
        String::from_utf8(
            patch
                .apply(Path::new("config.toml"), Some(pre.as_bytes()))
                .unwrap(),
        )
        .unwrap()
    }

    const ROW_A: &str = r#"[models]
default = "grok-4.5"

[model."grok-4.5"]
model = "a-model"
name = "A"
base_url = "https://a.example/v1"
api_key = "key-a"
api_backend = "responses"
context_window = 500000
reasoning_summary = "none"
"#;

    const ROW_B: &str = r#"[models]
default = "b"

[model.b]
model = "b-model"
name = "B"
base_url = "https://b.example/v1"
env_key = "B_KEY"
api_backend = "chat_completions"
context_window = 200000
"#;

    /// #7003: when session_summary is unset, Grok generates titles with a built-in model, which
    /// third-party upstreams do not recognize.
    #[test]
    fn session_summary_follows_the_written_table() {
        let b = GrokProjection::of(&row(ROW_B), false).unwrap();
        let summary = |out: &str| {
            let doc: DocumentMut = out.parse().unwrap();
            doc.get("models")
                .and_then(|models| models.get("session_summary"))
                .and_then(Item::as_str)
                .map(str::to_string)
        };

        // Unset: point to the target table
        let out = apply(&GrokConfigPatch::direct(&b, vec![], PLACEHOLDER), "");
        assert_eq!(summary(&out).as_deref(), Some("b"), "{out}");

        // Points to a table the previous provider wrote: follow the switch
        let live = ROW_A.replace(
            "default = \"grok-4.5\"\n",
            "default = \"grok-4.5\"\nsession_summary = \"grok-4.5\" # titles\n",
        );
        let out = apply(
            &GrokConfigPatch::direct(&b, vec!["grok-4.5".into()], PLACEHOLDER),
            &live,
        );
        assert_eq!(summary(&out).as_deref(), Some("b"), "{out}");
        assert!(
            out.contains("session_summary = \"b\" # titles"),
            "keeps the comment: {out}"
        );

        // Points to a model the user chose: leave it
        let live = ROW_A.replace(
            "default = \"grok-4.5\"\n",
            "default = \"grok-4.5\"\nsession_summary = \"grok-4.6\"\n",
        );
        let out = apply(
            &GrokConfigPatch::direct(&b, vec!["grok-4.5".into()], PLACEHOLDER),
            &live,
        );
        assert_eq!(summary(&out).as_deref(), Some("grok-4.6"), "{out}");

        // Switching to official: delete the one pointing to the previous provider, so no name
        // that resolves to no table is left behind
        let official = GrokProjection::of(&row(""), true).unwrap();
        let live = ROW_A.replace(
            "default = \"grok-4.5\"\n",
            "default = \"grok-4.5\"\nsession_summary = \"grok-4.5\"\n",
        );
        let out = apply(
            &GrokConfigPatch::direct(&official, vec!["grok-4.5".into()], PLACEHOLDER),
            &live,
        );
        assert_eq!(out, "");
    }

    #[test]
    fn a_default_that_points_nowhere_falls_back_to_the_only_table() {
        let polluted = ROW_A.replace("default = \"grok-4.5\"", "default = \"grok-4.6\"");
        let projection = GrokProjection::of(&row(&polluted), false).unwrap();
        assert_eq!(projection.table_name(), Some("grok-4.5"));

        let two = format!("{polluted}\n[model.other]\nmodel = \"x\"\n");
        let err = GrokProjection::of(&row(&two), false).unwrap_err();
        assert!(err.to_string().contains("grok-4.5"), "{err}");
    }

    #[test]
    fn switching_replaces_the_whole_table_and_keeps_user_tables() {
        let live = format!(
            "# mine\n[ui]\ntheme = \"dark\"\n\n{ROW_A}\n[model.mine]\nmodel = \"m\"\n\n[mcp_servers.fs]\ncommand = \"fs\"\n"
        );
        let b = GrokProjection::of(&row(ROW_B), false).unwrap();
        let out = apply(
            &GrokConfigPatch::direct(&b, vec!["grok-4.5".into()], PLACEHOLDER),
            &live,
        );
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(doc["models"]["default"].as_str(), Some("b"));
        assert!(doc["model"].get("grok-4.5").is_none(), "{out}");
        assert_eq!(doc["model"]["mine"]["model"].as_str(), Some("m"));
        assert_eq!(doc["model"]["b"]["env_key"].as_str(), Some("B_KEY"));
        assert!(out.starts_with("# mine\n[ui]\ntheme = \"dark\"\n"), "{out}");
        assert!(out.contains("[mcp_servers.fs]"), "{out}");
    }

    #[test]
    fn the_client_changing_the_default_does_not_hide_the_old_table() {
        // The user changed the default model in Grok to the built-in grok-4.6: grok-4.5 is still
        // deleted according to the write record.
        let live = ROW_A.replace("default = \"grok-4.5\"", "default = \"grok-4.6\"");
        let official = GrokProjection::of(&row(""), true).unwrap();
        let out = apply(
            &GrokConfigPatch::direct(&official, vec!["grok-4.5".into()], PLACEHOLDER),
            &live,
        );
        assert_eq!(out, "");
    }

    #[test]
    fn a_renamed_table_replaces_the_one_written_before() {
        let live = ROW_A.to_string();
        let renamed = ROW_A.replace("grok-4.5", "grok-4.6");
        let target = GrokProjection::of(&row(&renamed), false).unwrap();
        let out = apply(
            &GrokConfigPatch::direct(&target, vec!["grok-4.5".into()], PLACEHOLDER),
            &live,
        );
        let doc: DocumentMut = out.parse().unwrap();
        let names: Vec<&str> = doc["model"]
            .as_table_like()
            .unwrap()
            .iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, vec!["grok-4.6"]);
        assert_eq!(doc["models"]["default"].as_str(), Some("grok-4.6"));
    }

    #[test]
    fn stale_proxy_tables_are_removed_and_user_keys_in_models_stay() {
        let live = r#"[models]
default = "grok-4.5"
web_search = "grok-4.6"

[model."grok-4.5"]
model = "a"
base_url = "http://127.0.0.1:15721/grokbuild/v1"
api_key = "PROXY_MANAGED"
"#;
        let official = GrokProjection::of(&row(""), true).unwrap();
        let out = apply(
            &GrokConfigPatch::direct(&official, Vec::new(), PLACEHOLDER),
            live,
        );
        assert_eq!(out, "[models]\nweb_search = \"grok-4.6\"\n");
    }

    #[test]
    fn proxy_contract_keeps_env_key_and_points_at_the_proxy() {
        let b = GrokProjection::of(&row(ROW_B), false).unwrap();
        let contract =
            GrokProjection::proxy_contract(&b, "http://127.0.0.1:15721/grokbuild/v1", PLACEHOLDER)
                .unwrap();
        let (name, table) = contract.table.unwrap();
        assert_eq!(name, "b");
        assert_eq!(table["api_key"].as_str(), Some(PLACEHOLDER));
        assert_eq!(table["env_key"].as_str(), Some("B_KEY"));
        assert_eq!(table["api_backend"].as_str(), Some("responses"));
    }

    #[test]
    fn sub_tables_follow_their_parent() {
        let with_headers = format!("{ROW_B}\n[model.b.extra_headers]\nX-Team = \"t\"\n");
        let target = GrokProjection::of(&row(&with_headers), false).unwrap();
        let live = "[a]\nx = 1\n\n[b]\ny = 2\n\n[c]\nz = 3\n";
        let out = apply(
            &GrokConfigPatch::direct(&target, Vec::new(), PLACEHOLDER),
            live,
        );
        let headers = out.find("[model.b.extra_headers]").unwrap();
        let table = out.find("[model.b]").unwrap();
        assert!(out.starts_with(live), "{out}");
        assert!(table < headers, "{out}");
    }
}

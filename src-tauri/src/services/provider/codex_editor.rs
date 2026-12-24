//! Codex provider editor: the config.toml at the bottom is "what config.toml looks like after
//! switching to this provider".
//!
//! - Display: a switch projection applied to the current live in memory (using the same patch as
//!   switching), with the key fields and exclusive fields replaced by this provider's and the rest
//!   as in live. The Key is shown in the API Key input (the row's `auth`) and is not repeated in
//!   the TOML.
//! - Save: key fields and exclusive fields are written back to this provider's row (the rest of
//!   the row is kept as is); changes to the other parts are Codex global settings, written into
//!   live through the engine, changing only keys the user touched. When editing the current
//!   provider in direct mode, the key fields and exclusive fields are also swapped into live in
//!   the same write.
//! - Three-way comparison: every change carries the original value from when the editor was
//!   opened; if this key in live has been changed to a third value by another program, it is a
//!   conflict, and the user chooses which side to keep.
//!
//! Granularity of changes: top-level values; each key in top-level tables (sub-tables like
//! `[mcp_servers.fs]` count as a whole); each table under `[model_providers]` other than
//! MultiClaude's route table. Model names embedded in user tables are key fields and do not count
//! as global changes.

use std::sync::Arc;

use serde_json::{Map, Value};
use toml_edit::{DocumentMut, Item};

use crate::app_config::AppType;
use crate::codex_config::get_codex_config_path;
use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::{read_current, LiveFile};
use crate::live::floor;
use crate::live::patch::toml::parse;
use crate::live::project::codex::{
    is_keyless_fallback, CodexProjection, Route, RowInput, OFFICIAL_PROXY_ROUTE_ID, ROUTE_ID,
};
use crate::mode::operation::{AppWrite, FileChange};
use crate::mode::state::{op, PendingTarget};
use crate::provider::{Provider, ProviderMeta};
use crate::proxy::providers::codex_oauth_auth::CodexOAuthManager;
use crate::store::AppState;

use super::claude_editor::{ConflictPolicy, EditorView, InactiveField};
use super::codex_direct::{self, Owner, Prepared, Target};
use super::editor_toml::{self, config_text, insert_at, render, Entry, TomlEdits};

fn app() -> &'static str {
    AppType::Codex.as_str()
}

fn is_nested_floor(parent: &str, key: &str) -> bool {
    floor::CODEX_FLOOR_NESTED
        .iter()
        .any(|segments| segments.len() == 2 && segments[0] == parent && segments[1] == key)
}

/// Every location of global settings: key fields, exclusive fields and MultiClaude's route table
/// do not count. `skip_routes` is the route table selected by the config: it belongs to the
/// provider (collapsed into the custom table by content during projection) and does not count
/// either.
fn entries(doc: &DocumentMut, skip_routes: &[&str]) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (key, item) in doc.as_table().iter() {
        if floor::CODEX_FLOOR_TOP.contains(&key) || floor::CODEX_EXCLUSIVE_TOP.contains(&key) {
            continue;
        }
        if key == "model_providers" {
            if let Some(providers) = item.as_table_like() {
                for (id, table) in providers.iter() {
                    if id == ROUTE_ID || id == OFFICIAL_PROXY_ROUTE_ID || skip_routes.contains(&id)
                    {
                        continue;
                    }
                    entries.push(Entry {
                        path: vec![key.to_string(), id.to_string()],
                        item: table.clone(),
                    });
                }
            }
            continue;
        }
        match item.as_table_like() {
            Some(table) => {
                for (child, child_item) in table.iter() {
                    if is_nested_floor(key, child) {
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

fn parse_text(text: &str, what: &str) -> Result<DocumentMut, AppError> {
    editor_toml::parse_text(text, "provider.codex.editor.invalid_toml", "Codex", what)
}

fn selected_route(doc: &DocumentMut) -> Option<&str> {
    doc.get("model_provider").and_then(Item::as_str)
}

/// What the editor displays. `settings_config` is this provider's row (an empty object when
/// adding).
pub fn view(
    state: &AppState,
    settings_config: &Value,
    category: Option<&str>,
    meta: Option<&ProviderMeta>,
) -> Result<EditorView, AppError> {
    let path = get_codex_config_path();
    let pre = read_current(&path)?;
    let mut doc = parse(&path, pre.as_deref())?;

    let mut provider =
        Provider::with_id(String::new(), String::new(), settings_config.clone(), None);
    provider.category = category.map(str::to_string);
    provider.meta = meta.cloned();
    let live_owner = LiveOwner::read(state)?;
    let planned = plan_for_view(&state.db, &live_owner.owner(), &provider)?;
    planned.config().apply_to(&path, &mut doc)?;

    // The Key is in the API Key input (the row's auth) and is not repeated in the TOML.
    let row_key = settings_config
        .get("auth")
        .and_then(crate::codex_config::extract_codex_auth_api_key);
    if let Some(route) = doc
        .get_mut("model_providers")
        .and_then(Item::as_table_like_mut)
        .and_then(|providers| providers.get_mut(ROUTE_ID))
        .and_then(Item::as_table_like_mut)
    {
        let injected = route
            .get("experimental_bearer_token")
            .and_then(Item::as_str)
            .map(str::to_string);
        if injected.is_some() && (injected == row_key || injected.as_deref() == Some(PENDING_KEY)) {
            route.remove("experimental_bearer_token");
        }
    }

    let display = doc.to_string();
    let mut settings = settings_config
        .as_object()
        .cloned()
        .unwrap_or_else(Map::new);
    settings.insert("config".to_string(), Value::String(display.clone()));
    settings
        .entry("auth".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    Ok(EditorView {
        inactive: inactive_fields(config_text(settings_config), &doc),
        settings: Value::Object(settings),
    })
}

/// Placeholder Key used when a row without a Key is projected as "Key filled in". It appears only
/// in in-memory projections: removed before display and before saving the row, never written to
/// disk.
const PENDING_KEY: &str = "cc-switch-editor-pending-key";

/// Puts the placeholder Key into `settings` (adding an `auth` if missing).
fn with_pending_key(settings: &Value) -> Option<Value> {
    let mut settings = settings.clone();
    let auth = settings
        .as_object_mut()?
        .entry("auth")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()?;
    auth.insert(
        "OPENAI_API_KEY".to_string(),
        Value::String(PENDING_KEY.to_string()),
    );
    Some(settings)
}

/// Projection for editor display. The add dialog projects the custom template as soon as it opens,
/// and choosing a third-party preset also projects, when the Key is not yet filled in:
/// `requires_openai_auth = true` in the row (or a top-level `openai_base_url`) would be rejected
/// by the switching safety gate. Display should not refuse: the Key is not shown in the TOML
/// anyway, so it looks the same whether filled or not. Only for this one error, project once more
/// with the placeholder Key; if that still fails, report the original error. The safety gate stays
/// where live is written (switching, editing the current provider, rewriting the proxy contract),
/// all of which use the real rows.
fn plan_for_view(
    db: &Database,
    owner: &Owner<'_>,
    provider: &Provider,
) -> Result<codex_direct::Planned, AppError> {
    let plan = |provider: &Provider| {
        codex_direct::plan(
            db,
            owner,
            &Target::Direct(Some(provider)),
            &Prepared::default(),
        )
    };
    let error = match plan(provider) {
        Err(error) if is_keyless_fallback(&error) => error,
        other => return other,
    };
    let Some(settings) = with_pending_key(&provider.settings_config) else {
        return Err(error);
    };
    let mut pending = provider.clone();
    pending.settings_config = settings;
    plan(&pending).map_err(|_| error)
}

/// Projection used to split the row on save. A row without a Key can still be saved (same as
/// adding without the editor, the form confirms once first): saving the row does not write live.
/// When the row goes into live (editing the direct current provider, adding the first provider, it
/// being the proxy route provider), the write projects once more from the real row, the safety
/// gate blocks there, and the row is rolled back.
fn project_for_save(input: &RowInput<'_>) -> Result<CodexProjection, AppError> {
    let error = match CodexProjection::of(input) {
        Err(error) if is_keyless_fallback(&error) => error,
        other => return other,
    };
    let Some(settings) = with_pending_key(input.settings) else {
        return Err(error);
    };
    let mut projection = CodexProjection::of(&RowInput {
        settings: &settings,
        official: input.official,
        proxy_injected_oauth: input.proxy_injected_oauth,
    })
    .map_err(|_| error)?;
    if let Route::Custom { table, .. } = &mut projection.route {
        if table
            .get("experimental_bearer_token")
            .and_then(Item::as_str)
            == Some(PENDING_KEY)
        {
            table.remove("experimental_bearer_token");
        }
    }
    Ok(projection)
}

/// Global settings stored in the row that do not take effect with switching.
fn inactive_fields(row_text: &str, display: &DocumentMut) -> Vec<InactiveField> {
    let Ok(row) = row_text.parse::<DocumentMut>() else {
        return Vec::new();
    };
    editor_toml::inactive_fields(entries(&row, selected_route(&row).as_slice()), display)
}

/// One editor save: the content stored into the row, and the global changes to write into live.
pub(crate) struct CodexEditorPlan {
    pub row_settings: Value,
    pub edits: TomlEdits,
}

/// Who live belongs to now: the contract when the proxy is attached, otherwise the direct
/// pointer's provider.
struct LiveOwner {
    mode: crate::mode::state::ModeState,
    direct: Option<Provider>,
}

impl LiveOwner {
    fn read(state: &AppState) -> Result<Self, AppError> {
        Ok(Self {
            mode: crate::mode::current::mode_state(&AppType::Codex),
            direct: crate::mode::current::direct_provider(&state.db, &AppType::Codex)?,
        })
    }

    fn owner(&self) -> Owner<'_> {
        match (&self.mode.contract, self.mode.attached) {
            (Some(contract), true) => Owner::Contract {
                contract,
                route: None,
            },
            _ => self.direct.as_ref().map_or(Owner::None, Owner::Provider),
        }
    }
}

/// The user's own exclusive fields in live: those brought in by the provider live currently
/// corresponds to (with the same value) do not count. Only for adding where the draft is unknown
/// (see [`Origin::Live`]).
///
/// Only reads live and removes that provider's by value, without projecting: projection validates
/// the effective profile, while an empty row writes no `model_provider`, so a profile selecting
/// the route table would be rejected as overriding the route.
pub(crate) fn live_exclusive(state: &AppState) -> Result<Vec<Entry>, AppError> {
    let path = get_codex_config_path();
    let pre = read_current(&path)?;
    let doc = parse(&path, pre.as_deref())?;
    let owned = codex_direct::outgoing_exclusive(&LiveOwner::read(state)?.owner());
    Ok(exclusive_entries(&doc)
        .into_iter()
        .filter(|entry| {
            !owned.iter().any(|(key, value)| {
                entry.path[0] == *key && render(&entry.item) == render(&Item::Value(value.clone()))
            })
        })
        .collect())
}

fn exclusive_entries(doc: &DocumentMut) -> Vec<Entry> {
    floor::CODEX_EXCLUSIVE_TOP
        .iter()
        .filter_map(|key| {
            Some(Entry {
                path: vec![(*key).to_string()],
                item: doc.get(key)?.clone(),
            })
        })
        .collect()
}

/// Where the exclusive fields in the editor display come from: what is shown is a config projected
/// onto live, and exclusive fields not in that config were brought in from live.
pub(crate) enum Origin {
    /// The config used as the base of the projection: its row when editing an existing provider,
    /// the preset draft when adding.
    Row(DocumentMut),
    /// The draft is unknown when adding (old callers): compare with the values of the user's own
    /// exclusive fields in live; if live was modified after opening, they cannot be told apart
    /// reliably.
    Live(Vec<Entry>),
}

impl Origin {
    /// `settings` is the `settings_config` of the row or draft.
    pub(crate) fn row(settings: &Value) -> Result<Self, AppError> {
        Ok(Self::Row(parse_text(config_text(settings), "origin")?))
    }
}

/// Splits the full config in the editor: key fields and exclusive fields are swapped into the row
/// (the rest of the row is kept as is), and the other parts are compared with `base` to get the
/// global settings the user changed. A row that cannot be parsed errors here; a missing Key does
/// not block (see [`project_for_save`]).
///
/// Exclusive fields brought in from live do not belong to this provider: if the user did not touch
/// them, they are neither collected into the row nor written (otherwise switching away would
/// delete the user's own settings, and values changed by the client after the editor opened would
/// be overwritten); if the user deleted them, they are deleted from live. See [`Origin`] for which
/// were brought in from live.
pub(crate) fn plan_save(
    stored_row: Option<&Value>,
    edited: &Value,
    base: &Value,
    origin: &Origin,
    official: bool,
    proxy_injected_oauth: bool,
    on_conflict: ConflictPolicy,
) -> Result<CodexEditorPlan, AppError> {
    let edited_doc = parse_text(config_text(edited), "edited")?;
    let base_doc = parse_text(config_text(base), "base")?;
    let mut projection = project_for_save(&RowInput {
        settings: edited,
        official,
        proxy_injected_oauth,
    })?;

    let rendered = |doc: &DocumentMut, key: &str| doc.get(key).map(render);
    let from_live: Vec<Entry> = exclusive_entries(&base_doc)
        .into_iter()
        .filter(|entry| match origin {
            Origin::Row(row) => row.get(&entry.path[0]).is_none(),
            Origin::Live(live_exclusive) => live_exclusive
                .iter()
                .any(|live| live.path == entry.path && render(&live.item) == render(&entry.item)),
        })
        .collect();
    projection.exclusive.retain(|(key, _)| {
        !from_live.iter().any(|entry| entry.path[0] == *key)
            || rendered(&edited_doc, key) != rendered(&base_doc, key)
    });
    let removed_from_live = from_live
        .into_iter()
        .filter(|entry| edited_doc.get(&entry.path[0]).is_none());

    // The route tables selected at open and at save both belong to the provider: if the user
    // renames custom to another table in the editor, that table, with the Key in it, must not be
    // left in live as a global setting.
    let routes: Vec<&str> = [selected_route(&base_doc), selected_route(&edited_doc)]
        .into_iter()
        .flatten()
        .collect();
    let mut base_entries = entries(&base_doc, &routes);
    base_entries.extend(removed_from_live);
    Ok(CodexEditorPlan {
        row_settings: store_into_row(stored_row, edited, &projection)?,
        edits: TomlEdits::between(&base_entries, &entries(&edited_doc, &routes), on_conflict),
    })
}

/// Stores the editor's key fields and exclusive fields back into the row: these two kinds of keys
/// in the row's `config` are replaced by the editor's and the rest is kept as is (old versions use
/// these rows whole after a downgrade); form fields such as `auth` and the model catalog are taken
/// from the editor.
fn store_into_row(
    stored_row: Option<&Value>,
    edited: &Value,
    projection: &CodexProjection,
) -> Result<Value, AppError> {
    let mut row = edited.clone();
    let stored_text = stored_row.map(config_text).unwrap_or("");
    let mut doc = parse_text(stored_text, "stored")?;

    let stored_route = doc
        .get("model_provider")
        .and_then(Item::as_str)
        .map(str::to_string);
    let root = doc.as_table_mut();
    for key in floor::CODEX_FLOOR_TOP
        .iter()
        .chain(floor::CODEX_EXCLUSIVE_TOP.iter())
    {
        root.remove(key);
    }
    for segments in floor::CODEX_FLOOR_NESTED {
        if let Some(table) = root.get_mut(segments[0]).and_then(Item::as_table_like_mut) {
            table.remove(segments[1]);
        }
    }
    if let Some(providers) = root
        .get_mut("model_providers")
        .and_then(Item::as_table_like_mut)
    {
        for id in [Some(ROUTE_ID), stored_route.as_deref()]
            .into_iter()
            .flatten()
        {
            providers.remove(id);
        }
        if providers.is_empty() {
            root.remove("model_providers");
        }
    }

    for (key, value) in projection.top.iter().chain(&projection.exclusive) {
        root.insert(key, Item::Value(value.clone()));
    }
    for (path, value) in &projection.nested {
        let segments: Vec<String> = path.clone();
        insert_at(&mut doc, &segments, Item::Value(value.clone()));
    }
    let key = edited
        .get("auth")
        .and_then(crate::codex_config::extract_codex_auth_api_key);
    match &projection.route {
        Route::Custom { table, .. } => {
            let mut table = table.clone();
            let token = table
                .get("experimental_bearer_token")
                .and_then(Item::as_str)
                .map(str::to_string);
            if token.is_some() && token == key {
                table.remove("experimental_bearer_token");
            }
            doc["model_provider"] = toml_edit::value(ROUTE_ID);
            insert_at(
                &mut doc,
                &["model_providers".to_string(), ROUTE_ID.to_string()],
                Item::Table(table),
            );
        }
        Route::BuiltIn { id, table } => {
            doc["model_provider"] = toml_edit::value(id.as_str());
            if let Some(table) = table {
                insert_at(
                    &mut doc,
                    &["model_providers".to_string(), id.clone()],
                    Item::Table(table.clone()),
                );
            }
        }
        Route::Official | Route::Default => {}
    }
    row["config"] = Value::String(doc.to_string());
    Ok(row)
}

/// Besides the editor's changes, whether to also swap the key fields into live in the same write.
pub(crate) enum KeyFields<'a> {
    /// Write only the global changes.
    None,
    /// Editing the current provider in direct mode: `prev` is the row before editing,
    /// `set_pointer` is for adding the first provider.
    Direct {
        prev: Option<&'a Provider>,
        target: &'a Provider,
        set_pointer: bool,
    },
}

/// Writes the changes saved by the editor into live. Does nothing if there is nothing to write.
pub(crate) fn write_live(
    db: &Database,
    manager: &Arc<CodexOAuthManager>,
    edits: &TomlEdits,
    key_fields: KeyFields<'_>,
) -> Result<(), AppError> {
    match key_fields {
        KeyFields::Direct {
            prev,
            target,
            set_pointer,
        } => {
            let owner = prev.map_or(Owner::None, Owner::Provider);
            let spec = Target::Direct(Some(target));
            let prepared = codex_direct::prepare(manager, &owner, &spec)?;
            let planned = codex_direct::plan(db, &owner, &spec, &prepared)?;
            codex_direct::run_with_edits(
                db,
                if set_pointer { op::SWITCH } else { op::APPLY },
                planned,
                &prepared,
                PendingTarget::pointer(set_pointer.then(|| target.id.clone())),
                Some(edits),
            )?;
            Ok(())
        }
        KeyFields::None => {
            if edits.is_empty() {
                return Ok(());
            }
            AppWrite::begin(db, app())?.run(
                op::APPLY,
                &[FileChange {
                    file: LiveFile::private(get_codex_config_path()),
                    patch: edits,
                }],
                PendingTarget::default(),
            )?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::patch::LiveWriteError;
    use serde_json::json;
    use std::path::Path;

    fn doc(text: &str) -> DocumentMut {
        text.parse().unwrap()
    }

    fn global_changes(base: &DocumentMut, edited: &DocumentMut) -> TomlEdits {
        TomlEdits::between(
            &entries(base, &[]),
            &entries(edited, &[]),
            ConflictPolicy::Refuse,
        )
    }

    const LIVE: &str = "approval_policy = \"on-request\"\nmodel = \"gpt-a\"\n\n[agents]\ndefault_subagent_model = \"mini\"\nmax_threads = 4\n\n[mcp_servers.fs]\ncommand = \"fs\"\n";

    #[test]
    fn global_changes_skip_key_fields_and_nested_model_names() {
        let base = doc(LIVE);
        let edited = doc(&LIVE
            .replace("gpt-a", "gpt-b")
            .replace("\"mini\"", "\"maxi\"")
            .replace("max_threads = 4", "max_threads = 8")
            .replace("command = \"fs\"", "command = \"fs2\""));
        let changes = global_changes(&base, &edited);
        let paths = changes.paths();
        assert_eq!(paths, vec!["agents.max_threads", "mcp_servers.fs"]);
    }

    #[test]
    fn edits_detect_three_way_conflicts() {
        let base = doc(LIVE);
        let edited = doc(&LIVE.replace("on-request", "never"));
        let edits = global_changes(&base, &edited);
        // Another program changed it to a third value while editing.
        let mut live = doc(&LIVE.replace("on-request", "untrusted"));
        let err = edits
            .apply_to(Path::new("config.toml"), &mut live)
            .expect_err("conflict");
        assert!(matches!(err, LiveWriteError::EditConflict { .. }));

        // Not changed by anyone else: write as is, leaving other bytes untouched.
        let mut live = doc(LIVE);
        edits.apply_to(Path::new("config.toml"), &mut live).unwrap();
        assert_eq!(live.to_string(), LIVE.replace("on-request", "never"));
    }

    #[test]
    fn saving_puts_key_fields_into_the_row_and_keeps_the_rest_of_it() {
        let stored = json!({
            "auth": { "OPENAI_API_KEY": "sk-old" },
            "config": "model_provider = \"relay\"\nmodel = \"gpt-a\"\n\n[model_providers.relay]\nname = \"Relay\"\nbase_url = \"https://old.example/v1\"\n\n[mcp_servers.legacy]\ncommand = \"x\"\n"
        });
        let edited = json!({
            "auth": { "OPENAI_API_KEY": "sk-new" },
            "config": "approval_policy = \"never\"\nmodel_provider = \"custom\"\nmodel = \"gpt-b\"\n\n[model_providers.custom]\nname = \"Relay\"\nbase_url = \"https://new.example/v1\"\n"
        });
        let plan = plan_save(
            Some(&stored),
            &edited,
            &edited,
            &Origin::row(&stored).unwrap(),
            false,
            false,
            ConflictPolicy::Refuse,
        )
        .unwrap();
        let row = &plan.row_settings;
        assert_eq!(row["auth"]["OPENAI_API_KEY"], "sk-new");
        let text = row["config"].as_str().unwrap();
        let parsed: toml::Table = toml::from_str(text).unwrap();
        assert_eq!(parsed["model"].as_str(), Some("gpt-b"));
        assert_eq!(parsed["model_provider"].as_str(), Some("custom"));
        assert_eq!(
            parsed["model_providers"]["custom"]["base_url"].as_str(),
            Some("https://new.example/v1")
        );
        assert!(parsed["model_providers"].get("relay").is_none());
        assert!(
            !text.contains("sk-new"),
            "the key stays in auth, not the config: {text}"
        );
        assert!(
            text.contains("[mcp_servers.legacy]"),
            "the row's other content stays for older versions: {text}"
        );
        assert!(
            !text.contains("approval_policy"),
            "global settings go to live, not the row: {text}"
        );
    }

    /// #8039: rows in the old shape with a top-level base_url are saved as is; the address must
    /// not be lost, so it is normalized into the custom table.
    #[test]
    fn saving_a_top_level_base_url_row_keeps_the_address() {
        let stored = json!({
            "auth": { "OPENAI_API_KEY": "sk-relay" },
            "config": "base_url = \"https://relay.example.com/v1\"\nmodel = \"gpt-a\"\nwire_api = \"responses\"\n"
        });
        let plan = plan_save(
            Some(&stored),
            &stored,
            &stored,
            &Origin::row(&stored).unwrap(),
            false,
            false,
            ConflictPolicy::Refuse,
        )
        .unwrap();
        let text = plan.row_settings["config"].as_str().unwrap();
        let parsed: toml::Table = toml::from_str(text).unwrap();
        assert_eq!(parsed["model_provider"].as_str(), Some("custom"));
        assert_eq!(
            parsed["model_providers"]["custom"]["base_url"].as_str(),
            Some("https://relay.example.com/v1")
        );
        assert!(parsed.get("base_url").is_none(), "{text}");
        assert!(parsed.get("wire_api").is_none(), "{text}");
        assert_eq!(parsed["model"].as_str(), Some("gpt-a"));
        assert_eq!(
            crate::codex_config::extract_codex_base_url(text).as_deref(),
            Some("https://relay.example.com/v1"),
            "the proxy still finds the address"
        );
    }
}

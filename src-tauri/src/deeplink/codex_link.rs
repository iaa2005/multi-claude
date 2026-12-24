//! The `config.toml` attached to a Codex provider link: only the parts that belong to this
//! provider are accepted.
//!
//! A link is untrusted input. An imported row is written into `~/.codex/config.toml` by projection
//! when switching, and after a downgrade the old version writes the row's whole config in as well,
//! so acceptance here is by allowlist: the connection-related keys of the routing table, plus the
//! top-level key fields, exclusive fields and nested model names that projection writes. The
//! user's own global settings (`[features]`, `[tools]`, MCP, sandbox, notify and so on) are not
//! accepted; switching never writes them anyway.
//!
//! Keys that make Codex obtain credentials from the local machine or execute commands are rejected
//! outright; they must not be silently swapped for another authentication method. `env_key` is
//! dropped, and the Key given by the link itself is used.

use toml_edit::{DocumentMut, Item, Table, TableLike, Value};
use url::Url;

use crate::error::AppError;
use crate::live::floor;
use crate::live::project::codex::{ROUTE_ID, ROW_TOP_FIELDS};

/// Keys of the routing table that may be brought in from a link (Codex 0.162's
/// `ModelProviderInfo`, minus the two categories below).
const TABLE_KEYS: &[&str] = &[
    "name",
    "base_url",
    "wire_api",
    "requires_openai_auth",
    "experimental_bearer_token",
    "model_catalog_url",
    "capabilities",
    "query_params",
    "http_headers",
    "request_max_retries",
    "stream_max_retries",
    "stream_idle_timeout_ms",
    "websocket_connect_timeout_ms",
    "supports_websockets",
    "supports_standalone_web_search",
];

/// These make Codex obtain credentials by executing commands (`auth`) or by reading local cloud
/// credentials (`aws`, `gateway_oauth`) or environment variables (`env_http_headers`). A link that
/// carries them is refused import.
const REJECTED_TABLE_KEYS: &[&str] = &["auth", "aws", "gateway_oauth", "env_http_headers"];

/// Takes the Key from an environment variable: drop it and use the Key given by the link instead.
/// When the link gives only this and no Key, the caller reports an error.
const ENV_KEY_FIELDS: &[&str] = &["env_key", "env_key_instructions"];

/// The Codex config text in the link's config parameter.
///
/// Two forms: `{"auth": {...}, "config": "<toml 文本>"}` (same shape as a provider row), or the
/// whole thing is `config.toml` (`configFormat=toml`, or the same content written as JSON).
/// Returns `None` when there is only `auth`.
pub(super) fn config_text(config: &serde_json::Value) -> Result<Option<String>, AppError> {
    if let Some(text) = config.get("config").and_then(serde_json::Value::as_str) {
        return Ok(Some(text.to_string()));
    }
    let Some(object) = config.as_object() else {
        return Ok(None);
    };
    if object.is_empty() || object.contains_key("auth") || object.contains_key("config") {
        return Ok(None);
    }
    let value: toml::Value = serde_json::from_value(config.clone())
        .map_err(|e| AppError::InvalidInput(format!("Invalid Codex config: {e}")))?;
    toml::to_string(&value)
        .map(Some)
        .map_err(|e| AppError::InvalidInput(format!("Invalid Codex config: {e}")))
}

/// The Codex config from the link, already filtered by the allowlist.
pub(super) struct CodexLinkConfig {
    /// The provider table selected by the link.
    table: Option<Table>,
    /// Top-level key fields and exclusive fields, in projection order.
    top: Vec<(&'static str, Value)>,
    /// Model names nested in `[agents]` and `[memories]`.
    nested: Vec<(&'static [&'static str], Value)>,
    /// The selected table takes its Key via `env_key`.
    pub declares_env_key: bool,
}

impl CodexLinkConfig {
    pub(super) fn parse(text: &str) -> Result<Self, AppError> {
        let doc = text
            .parse::<DocumentMut>()
            .map_err(|e| AppError::InvalidInput(format!("Invalid Codex config.toml: {e}")))?;

        let mut declares_env_key = false;
        let table = match selected_table(&doc) {
            Some(source) => {
                if let Some(key) = REJECTED_TABLE_KEYS
                    .iter()
                    .find(|key| source.get(key).is_some())
                {
                    return Err(AppError::InvalidInput(format!(
                        "The Codex config uses '{key}', which makes Codex run a command or read \
                         credentials from this computer; it cannot be imported from a link. Add \
                         the provider manually instead."
                    )));
                }
                declares_env_key = ENV_KEY_FIELDS.iter().any(|key| source.get(key).is_some());
                let mut table = Table::new();
                for key in TABLE_KEYS {
                    if let Some(item) = source.get(key) {
                        table.insert(key, undecorated(item));
                    }
                }
                Some(table)
            }
            None => None,
        };

        let top = ROW_TOP_FIELDS
            .iter()
            .chain(floor::CODEX_EXCLUSIVE_TOP)
            .filter_map(|key| {
                let value = doc.get(key)?.as_value()?;
                Some((*key, undecorated_value(value)))
            })
            .collect();
        let nested = floor::CODEX_FLOOR_NESTED
            .iter()
            .filter_map(|segments| {
                let value = value_at(doc.as_table(), segments)?;
                Some((*segments, undecorated_value(value)))
            })
            .collect();

        Ok(Self {
            table,
            top,
            nested,
            declares_env_key,
        })
    }

    /// The address in the selected table.
    pub(super) fn base_url(&self) -> Option<String> {
        non_empty_str(self.table.as_ref()?.get("base_url"))
    }

    pub(super) fn model(&self) -> Option<String> {
        self.top
            .iter()
            .find(|(key, _)| *key == "model")
            .and_then(|(_, value)| value.as_str())
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
    }

    /// Write the provider row's `config`: it always routes to `[model_providers.custom]`. Link
    /// parameters take precedence: address, model name and Key use the merged values (URL
    /// parameters have already overridden those in the config).
    pub(super) fn render(
        &self,
        display_name: &str,
        endpoint: &str,
        model: &str,
        api_key: &str,
    ) -> Result<String, AppError> {
        let mut doc = DocumentMut::new();
        doc["model_provider"] = toml_edit::value(ROUTE_ID);
        doc["model"] = toml_edit::value(model);
        for (key, value) in self.top.iter().filter(|(key, _)| *key != "model") {
            doc[*key] = Item::Value(value.clone());
        }
        for (segments, value) in &self.nested {
            let (last, parents) = segments.split_last().expect("nested path is not empty");
            let mut current = doc.as_table_mut();
            for segment in parents {
                current = current
                    .entry(segment)
                    .or_insert_with(|| Item::Table(Table::new()))
                    .as_table_mut()
                    .expect("nested parent is a table");
            }
            current.insert(last, Item::Value(value.clone()));
        }

        let source = self.table.clone().unwrap_or_default();
        let mut table = Table::new();
        table.insert(
            "name",
            match non_empty_str(source.get("name")) {
                Some(name) => toml_edit::value(name),
                None => toml_edit::value(display_name),
            },
        );
        table.insert("base_url", toml_edit::value(endpoint));
        table.insert(
            "wire_api",
            source
                .get("wire_api")
                .cloned()
                .unwrap_or_else(|| toml_edit::value("responses")),
        );
        table.insert(
            "requires_openai_auth",
            source
                .get("requires_openai_auth")
                .cloned()
                .unwrap_or_else(|| toml_edit::value(true)),
        );
        for (key, item) in source.iter() {
            if table.contains_key(key) {
                continue;
            }
            if key == "experimental_bearer_token" {
                // Keep only one copy of the Key: the same value as in auth, so that after a
                // downgrade the old version writing it to live does not get an expired Key.
                table.insert(key, toml_edit::value(api_key));
            } else {
                table.insert(key, item.clone());
            }
        }
        if let Some(catalog) = non_empty_str(table.get("model_catalog_url")) {
            check_catalog_origin(&catalog, endpoint)?;
        }

        let mut providers = Table::new();
        providers.set_implicit(true);
        providers.insert(ROUTE_ID, Item::Table(table));
        doc["model_providers"] = Item::Table(providers);
        Ok(doc.to_string())
    }
}

/// Codex fetches the model catalog with this provider's authentication, so the catalog address
/// must have the same origin as the request address; a link must not be able to send the Key
/// somewhere that the confirmation dialog did not show.
fn check_catalog_origin(catalog: &str, endpoint: &str) -> Result<(), AppError> {
    let same_origin = match (Url::parse(catalog), Url::parse(endpoint)) {
        (Ok(catalog), Ok(endpoint)) => catalog.origin() == endpoint.origin(),
        _ => false,
    };
    if same_origin {
        Ok(())
    } else {
        Err(AppError::InvalidInput(format!(
            "'model_catalog_url' must be on the same origin as the endpoint '{endpoint}', got \
             '{catalog}'"
        )))
    }
}

/// The provider table selected by the link: the one `model_provider` points to, or the only one
/// when no routing is written.
fn selected_table(doc: &DocumentMut) -> Option<&dyn TableLike> {
    let providers = doc.get("model_providers")?.as_table_like()?;
    match non_empty_str(doc.get("model_provider")) {
        Some(id) => providers.get(&id)?.as_table_like(),
        None if providers.len() == 1 => providers.iter().next()?.1.as_table_like(),
        None => None,
    }
}

fn value_at<'a>(root: &'a Table, segments: &[&str]) -> Option<&'a Value> {
    let (last, parents) = segments.split_last()?;
    let mut current: &dyn TableLike = root;
    for segment in parents {
        current = current.get(segment)?.as_table_like()?;
    }
    current.get(last)?.as_value()
}

fn non_empty_str(item: Option<&Item>) -> Option<String> {
    item.and_then(Item::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn undecorated_value(value: &Value) -> Value {
    let mut value = value.clone();
    value.decor_mut().clear();
    value
}

/// Strip the original comments and whitespace; sub-tables stay sub-tables
/// (`[model_providers.custom.http_headers]`).
fn undecorated(item: &Item) -> Item {
    match item {
        Item::Value(value) => Item::Value(undecorated_value(value)),
        Item::Table(table) => {
            let mut table = table.clone();
            table.decor_mut().clear();
            table.set_implicit(false);
            for (_, value) in table.iter_mut() {
                if let Some(value) = value.as_value_mut() {
                    value.decor_mut().clear();
                }
            }
            Item::Table(table)
        }
        other => other.clone(),
    }
}

//! Codex MCP sync and import module
//!
//! Contains Codex MCP configuration management:
//! - Import from ~/.codex/config.toml
//! - Sync to ~/.codex/config.toml
//! - JSON to TOML conversion logic

use serde_json::{json, Value};
use std::collections::HashMap;

use crate::app_config::{McpApps, McpConfig, McpServer, MultiAppConfig};
use crate::error::AppError;

use super::validation::{extract_server_spec, validate_server_spec};

fn should_sync_codex_mcp() -> bool {
    // When Codex is not installed/initialized: the ~/.codex directory does not exist. Per user
    // preference: skip writing/deleting when the directory is missing and create no files or
    // directories.
    crate::codex_config::get_codex_config_dir().exists()
}

/// Return the enabled MCP servers (filtered by enabled==true)
fn collect_enabled_servers(cfg: &McpConfig) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    for (id, entry) in cfg.servers.iter() {
        let enabled = entry
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !enabled {
            continue;
        }
        match extract_server_spec(entry) {
            Ok(spec) => {
                out.insert(id.clone(), spec);
            }
            Err(err) => {
                log::warn!("跳过无效的 MCP 条目 '{id}': {err}");
            }
        }
    }
    out
}

/// Infer the transport type of a Codex `[mcp_servers.*]` entry.
///
/// Codex has no `type` field: the transport is inferred from `command` (stdio) or `url`
/// (streamable HTTP). Hand-written configurations and those written by newer tools may both have
/// only `command`/`url`, so when an explicit `type` is missing, fall back based on whether `url`
/// exists, to avoid an HTTP server being misjudged as stdio and losing its `url`.
fn codex_entry_transport_type(entry_tbl: &toml::value::Table) -> &str {
    if let Some(explicit) = entry_tbl.get("type").and_then(|v| v.as_str()) {
        return explicit;
    }
    if entry_tbl.contains_key("url") {
        "http"
    } else {
        "stdio"
    }
}

/// Import MCP from ~/.codex/config.toml into the unified structure (v3.7.0+)
///
/// Supported formats:
/// - Correct format: [mcp_servers.*] (the official Codex standard)
/// - Wrong format: [mcp.servers.*] (read tolerantly, to migrate wrongly written configurations)
///
/// Existing servers get the Codex app enabled, without overwriting other fields or app states
pub fn import_from_codex(config: &mut MultiAppConfig) -> Result<usize, AppError> {
    let text = crate::codex_config::read_and_validate_codex_config_text()?;
    if text.trim().is_empty() {
        return Ok(0);
    }

    let root: toml::Table = toml::from_str(&text)
        .map_err(|e| AppError::McpValidation(format!("解析 ~/.codex/config.toml 失败: {e}")))?;

    // Make sure the new structure exists
    let servers = config.mcp.servers.get_or_insert_with(HashMap::new);

    let mut changed_total = 0usize;

    // helper: process one group of servers tables
    let mut import_servers_tbl = |servers_tbl: &toml::value::Table| {
        let mut changed = 0usize;
        for (id, entry_val) in servers_tbl.iter() {
            let Some(entry_tbl) = entry_val.as_table() else {
                continue;
            };

            // Transport type: an explicit `type` takes priority; when missing, infer from
            // command/url (see helper)
            let typ = codex_entry_transport_type(entry_tbl);

            // Build the JSON spec
            let mut spec = serde_json::Map::new();
            spec.insert("type".into(), json!(typ));

            // Core fields (fields that need manual handling)
            let core_fields = match typ {
                "stdio" => vec!["type", "command", "args", "env", "cwd"],
                // The unified spec in the DB uses headers, while Codex TOML uses http_headers.
                // Both must be treated as core fields, to keep auth values from falling into the
                // generic logging path.
                "http" | "sse" => vec!["type", "url", "headers", "http_headers"],
                _ => vec!["type"],
            };

            // 1. Handle core fields (strongly typed)
            match typ {
                "stdio" => {
                    if let Some(cmd) = entry_tbl.get("command").and_then(|v| v.as_str()) {
                        spec.insert("command".into(), json!(cmd));
                    }
                    if let Some(args) = entry_tbl.get("args").and_then(|v| v.as_array()) {
                        let arr = args
                            .iter()
                            .filter_map(|x| x.as_str())
                            .map(|s| json!(s))
                            .collect::<Vec<_>>();
                        if !arr.is_empty() {
                            spec.insert("args".into(), serde_json::Value::Array(arr));
                        }
                    }
                    if let Some(cwd) = entry_tbl.get("cwd").and_then(|v| v.as_str()) {
                        if !cwd.trim().is_empty() {
                            spec.insert("cwd".into(), json!(cwd));
                        }
                    }
                    if let Some(env_tbl) = entry_tbl.get("env").and_then(|v| v.as_table()) {
                        let mut env_json = serde_json::Map::new();
                        for (k, v) in env_tbl.iter() {
                            if let Some(sv) = v.as_str() {
                                env_json.insert(k.clone(), json!(sv));
                            }
                        }
                        if !env_json.is_empty() {
                            spec.insert("env".into(), serde_json::Value::Object(env_json));
                        }
                    }
                }
                "http" | "sse" => {
                    if let Some(url) = entry_tbl.get("url").and_then(|v| v.as_str()) {
                        spec.insert("url".into(), json!(url));
                    }
                    // Read from http_headers (correct Codex format) or headers (legacy) with priority to http_headers
                    let headers_tbl = entry_tbl
                        .get("http_headers")
                        .and_then(|v| v.as_table())
                        .or_else(|| entry_tbl.get("headers").and_then(|v| v.as_table()));

                    if let Some(headers_tbl) = headers_tbl {
                        let mut headers_json = serde_json::Map::new();
                        for (k, v) in headers_tbl.iter() {
                            if let Some(sv) = v.as_str() {
                                headers_json.insert(k.clone(), json!(sv));
                            }
                        }
                        if !headers_json.is_empty() {
                            spec.insert("headers".into(), serde_json::Value::Object(headers_json));
                        }
                    }
                }
                _ => {
                    log::warn!("跳过未知类型 '{typ}' 的 Codex MCP 项 '{id}'");
                    return changed;
                }
            }

            // 2. Handle extension fields and other unknown fields (generic TOML -> JSON
            //    conversion)
            for (key, toml_val) in entry_tbl.iter() {
                // Skip core fields already handled
                if core_fields.contains(&key.as_str()) {
                    continue;
                }

                // Generic TOML value to JSON value conversion
                let json_val = match toml_val {
                    toml::Value::String(s) => Some(json!(s)),
                    toml::Value::Integer(i) => Some(json!(i)),
                    toml::Value::Float(f) => Some(json!(f)),
                    toml::Value::Boolean(b) => Some(json!(b)),
                    toml::Value::Array(arr) => {
                        // Only arrays of simple types are supported
                        let json_arr: Vec<serde_json::Value> = arr
                            .iter()
                            .filter_map(|item| match item {
                                toml::Value::String(s) => Some(json!(s)),
                                toml::Value::Integer(i) => Some(json!(i)),
                                toml::Value::Float(f) => Some(json!(f)),
                                toml::Value::Boolean(b) => Some(json!(b)),
                                _ => None,
                            })
                            .collect();
                        if !json_arr.is_empty() {
                            Some(serde_json::Value::Array(json_arr))
                        } else {
                            log::debug!("跳过复杂数组字段 '{key}' (TOML → JSON)");
                            None
                        }
                    }
                    toml::Value::Table(tbl) => {
                        // Convert a shallow table to a JSON object (only string values are
                        // supported)
                        let mut json_obj = serde_json::Map::new();
                        for (k, v) in tbl.iter() {
                            if let Some(s) = v.as_str() {
                                json_obj.insert(k.clone(), json!(s));
                            }
                        }
                        if !json_obj.is_empty() {
                            Some(serde_json::Value::Object(json_obj))
                        } else {
                            log::debug!("跳过复杂对象字段 '{key}' (TOML → JSON)");
                            None
                        }
                    }
                    toml::Value::Datetime(_) => {
                        log::debug!("跳过日期时间字段 '{key}' (TOML → JSON)");
                        None
                    }
                };

                if let Some(val) = json_val {
                    spec.insert(key.clone(), val);
                    log::debug!("导入扩展字段 '{key}'（值已省略）");
                }
            }

            let spec_v = serde_json::Value::Object(spec);

            // Validation: continue when a single item fails
            if let Err(e) = validate_server_spec(&spec_v) {
                log::warn!("跳过无效 Codex MCP 项 '{id}': {e}");
                continue;
            }

            if let Some(existing) = servers.get_mut(id) {
                // Already exists: only enable the Codex app
                if !existing.apps.codex {
                    existing.apps.codex = true;
                    changed += 1;
                    log::info!("MCP 服务器 '{id}' 已启用 Codex 应用");
                }
            } else {
                // New server: only Codex is enabled by default
                servers.insert(
                    id.clone(),
                    McpServer {
                        id: id.clone(),
                        name: id.clone(),
                        server: spec_v,
                        apps: McpApps {
                            claude: false,
                            codex: true,
                            gemini: false,
                            grokbuild: false,
                            opencode: false,
                            hermes: false,
                            mcode: false,
                            pi: false,
                        },
                        description: None,
                        homepage: None,
                        docs: None,
                        tags: Vec::new(),
                    },
                );
                changed += 1;
                log::info!("导入新 MCP 服务器 '{id}'");
            }
        }
        changed
    };

    // 1) Process mcp.servers
    if let Some(mcp_val) = root.get("mcp") {
        if let Some(mcp_tbl) = mcp_val.as_table() {
            if let Some(servers_val) = mcp_tbl.get("servers") {
                if let Some(servers_tbl) = servers_val.as_table() {
                    changed_total += import_servers_tbl(servers_tbl);
                }
            }
        }
    }

    // 2) Process mcp_servers
    if let Some(servers_val) = root.get("mcp_servers") {
        if let Some(servers_tbl) = servers_val.as_table() {
            changed_total += import_servers_tbl(servers_tbl);
        }
    }

    Ok(changed_total)
}

/// Write the Codex items with enabled==true in config.json to ~/.codex/config.toml as TOML
///
/// Format strategy:
/// - The only correct format: the [mcp_servers] top-level table (the official Codex standard)
/// - Automatically clean up the wrong format: [mcp.servers] (if present)
/// - Read the existing config.toml; report an error if the syntax is invalid and do not try to
///   overwrite
/// - Update only the `mcp_servers` table, keeping other keys
/// - Write only enabled items; clean up the mcp_servers table when there are none
pub fn sync_enabled_to_codex(config: &MultiAppConfig) -> Result<(), AppError> {
    if !should_sync_codex_mcp() {
        return Ok(());
    }
    use toml_edit::{Item, Table};

    // 1) Collect enabled items (Codex dimension)
    let enabled = collect_enabled_servers(&config.mcp.codex);

    // 2) Read the existing config.toml text; keep returning an error for invalid TOML (do not
    // overwrite the file)
    let base_text = crate::codex_config::read_and_validate_codex_config_text()?;

    // 3) Parse with toml_edit (an empty file is allowed)
    let mut doc = if base_text.trim().is_empty() {
        toml_edit::DocumentMut::default()
    } else {
        base_text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| AppError::McpValidation(format!("解析 config.toml 失败: {e}")))?
    };

    // 4) Clean up the possibly existing wrong format [mcp.servers]
    if let Some(mcp_item) = doc.get_mut("mcp") {
        if let Some(tbl) = mcp_item.as_table_like_mut() {
            if tbl.contains_key("servers") {
                log::warn!("检测到错误的 MCP 格式 [mcp.servers]，正在清理并迁移到 [mcp_servers]");
                tbl.remove("servers");
            }
        }
    }

    // 5) Build the target servers table (stable key order)
    if enabled.is_empty() {
        // No enabled items: remove the mcp_servers table
        doc.as_table_mut().remove("mcp_servers");
    } else {
        // Build the servers table
        let mut servers_tbl = Table::new();
        let mut ids: Vec<_> = enabled.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let spec = enabled.get(&id).expect("spec must exist");
            // Reuse the generic conversion function (already includes extension field support)
            match json_server_to_toml_table(spec) {
                Ok(table) => {
                    servers_tbl[&id[..]] = Item::Table(table);
                }
                Err(err) => {
                    log::error!("跳过无效的 MCP 服务器 '{id}': {err}");
                }
            }
        }
        // Use the only correct format: [mcp_servers]
        doc["mcp_servers"] = Item::Table(servers_tbl);
    }

    // 6) Write back (only TOML is changed, auth.json is not touched); toml_edit preserves
    // comments/whitespace/order of unchanged areas as far as possible
    let new_text = doc.to_string();
    let path = crate::codex_config::get_codex_config_path();
    crate::config::write_text_file(&path, &new_text)?;
    Ok(())
}

/// Sync a single MCP server to the Codex live configuration. Always use the official Codex format
/// [mcp_servers] and clean up the possibly existing wrong format [mcp.servers].
/// Write a single MCP server table into `[mcp_servers]`, making sure that key is a "table".
///
/// `~/.codex/config.toml` can be edited by the user: if `mcp_servers` exists but is not a table
/// (e.g. `mcp_servers = "x"` / `[]`), checking only `contains_key` would skip rebuilding it, and
/// the subsequent `doc["mcp_servers"][id] = …` would trigger toml_edit's `IndexMut` panic (the
/// panic happens inside a Tauri command, unwinding across FFI). Normalize it here before
/// inserting.
fn upsert_mcp_server_table(
    doc: &mut toml_edit::DocumentMut,
    id: &str,
    table: toml_edit::Table,
) -> Result<(), AppError> {
    if doc
        .get_mut("mcp_servers")
        .and_then(toml_edit::Item::as_table_like_mut)
        .is_none()
    {
        // When the key exists but is not a table, normalizing discards the value the user wrote
        // by hand, so a trace must be left; otherwise the user only sees their change vanish for
        // no reason.
        if doc.get("mcp_servers").is_some_and(|item| !item.is_none()) {
            log::warn!("config.toml 的 mcp_servers 不是表，已重置为空表");
        }
        doc["mcp_servers"] = toml_edit::table();
    }
    let servers = doc
        .get_mut("mcp_servers")
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or_else(|| AppError::McpValidation("config.toml 的 mcp_servers 不是表".to_string()))?;
    servers.insert(id, toml_edit::Item::Table(table));
    Ok(())
}

/// Delete a single MCP server from `[mcp_servers]` (and the historical wrong format
/// `[mcp.servers]`).
///
/// Uses `as_table_like_mut`, symmetrically with `upsert_mcp_server_table`: if the user wrote the
/// configuration as an inline table (`mcp_servers = { foo = {...} }`, valid TOML), `as_table_mut`
/// returns None and the deletion **silently fails**: the UI says it was removed, but the entry is
/// still in the file, and Codex loads it again on the next start. This is more hidden than a
/// panic, because users often turn an MCP off precisely because they found something wrong with
/// it.
///
/// Separated from writing into a pure doc-level function, so the guard can be unit-tested without
/// the real `~/.codex/config.toml`.
fn remove_mcp_server_from_doc(doc: &mut toml_edit::DocumentMut, id: &str) {
    if let Some(item) = doc.get_mut("mcp_servers") {
        // `Item::None` is toml_edit's placeholder form, not a value the user wrote, so warning
        // about it is noise. It must be computed before taking the mutable borrow.
        let user_authored = !item.is_none();
        match item.as_table_like_mut() {
            Some(mcp_servers) => {
                mcp_servers.remove(id);
            }
            None if user_authored => {
                log::warn!("config.toml 的 mcp_servers 不是表，无法删除服务器 '{id}'");
            }
            None => {}
        }
    }

    // Also clean up data that may exist in the wrong place: [mcp.servers] (if present)
    if let Some(mcp_table) = doc.get_mut("mcp").and_then(|t| t.as_table_like_mut()) {
        if let Some(servers) = mcp_table
            .get_mut("servers")
            .and_then(|s| s.as_table_like_mut())
        {
            if servers.remove(id).is_some() {
                log::warn!("从错误的 MCP 格式 [mcp.servers] 中清理了服务器 '{id}'");
            }
        }
    }
}

pub fn sync_single_server_to_codex(
    _config: &MultiAppConfig,
    id: &str,
    server_spec: &Value,
) -> Result<(), AppError> {
    if !should_sync_codex_mcp() {
        return Ok(());
    }

    // Read the existing config.toml
    let config_path = crate::codex_config::get_codex_config_path();

    let mut doc = if config_path.exists() {
        let content =
            std::fs::read_to_string(&config_path).map_err(|e| AppError::io(&config_path, e))?;
        // A parse failure must be reported as an error rather than substituting an empty
        // document: writing back an empty document would wipe out all the other sections of the
        // user's config.toml (model/model_providers/comments, etc.)
        content
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| AppError::McpValidation(format!("解析 config.toml 失败: {e}")))?
    } else {
        toml_edit::DocumentMut::new()
    };

    // Clean up the possibly existing wrong format [mcp.servers]
    if let Some(mcp_item) = doc.get_mut("mcp") {
        if let Some(tbl) = mcp_item.as_table_like_mut() {
            if tbl.contains_key("servers") {
                log::warn!("检测到错误的 MCP 格式 [mcp.servers]，正在清理并迁移到 [mcp_servers]");
                tbl.remove("servers");
            }
        }
    }

    // Convert the JSON server spec to a TOML table
    let toml_table = json_server_to_toml_table(server_spec)?;
    upsert_mcp_server_table(&mut doc, id, toml_table)?;

    // Write back the file
    let new_text = doc.to_string();
    crate::config::write_text_file(&config_path, &new_text)?;

    Ok(())
}

/// Remove a single MCP server from the Codex live configuration. Delete it from the correct
/// [mcp_servers] table, and also clean up data that may exist in the wrong place [mcp.servers].
pub fn remove_server_from_codex(id: &str) -> Result<(), AppError> {
    if !should_sync_codex_mcp() {
        return Ok(());
    }
    let config_path = crate::codex_config::get_codex_config_path();

    if !config_path.exists() {
        return Ok(()); // The file does not exist, nothing to delete
    }

    let content =
        std::fs::read_to_string(&config_path).map_err(|e| AppError::io(&config_path, e))?;

    // Try to parse the existing configuration; if that fails, just return (you can't delete what
    // doesn't exist)
    let mut doc = match content.parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc,
        Err(e) => {
            log::warn!("解析 Codex config.toml 失败: {e}，跳过删除操作");
            return Ok(());
        }
    };

    remove_mcp_server_from_doc(&mut doc, id);

    // Write back the file
    let new_text = doc.to_string();
    crate::config::write_text_file(&config_path, &new_text)?;

    Ok(())
}

// ============================================================================
// TOML conversion helper functions
// ============================================================================

/// Generic JSON value to TOML value converter (supports simple types and shallow nesting)
///
/// Supported conversions:
/// - String → TOML String
/// - Number (i64) → TOML Integer
/// - Number (f64) → TOML Float
/// - Boolean → TOML Boolean
/// - Array[simple types] → TOML Array
/// - Object → TOML Inline Table (string values only)
///
/// Unsupported types (returns None):
/// - null
/// - Deeply nested objects
/// - Mixed-type arrays
fn json_value_to_toml_item(value: &Value, field_name: &str) -> Option<toml_edit::Item> {
    use toml_edit::{Array, InlineTable, Item};

    match value {
        Value::String(s) => Some(toml_edit::value(s.as_str())),

        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(toml_edit::value(i))
            } else if let Some(f) = n.as_f64() {
                Some(toml_edit::value(f))
            } else {
                log::warn!("跳过字段 '{field_name}': 无法转换的数字类型 {n}");
                None
            }
        }

        Value::Bool(b) => Some(toml_edit::value(*b)),

        Value::Array(arr) => {
            // Only arrays of simple types are supported (strings, numbers, booleans)
            let mut toml_arr = Array::default();
            let mut all_same_type = true;

            for item in arr {
                match item {
                    Value::String(s) => toml_arr.push(s.as_str()),
                    Value::Number(n) if n.is_i64() => {
                        if let Some(i) = n.as_i64() {
                            toml_arr.push(i);
                        } else {
                            all_same_type = false;
                            break;
                        }
                    }
                    Value::Number(n) if n.is_f64() => {
                        if let Some(f) = n.as_f64() {
                            toml_arr.push(f);
                        } else {
                            all_same_type = false;
                            break;
                        }
                    }
                    Value::Bool(b) => toml_arr.push(*b),
                    _ => {
                        all_same_type = false;
                        break;
                    }
                }
            }

            if all_same_type && !toml_arr.is_empty() {
                Some(Item::Value(toml_edit::Value::Array(toml_arr)))
            } else {
                log::warn!("跳过字段 '{field_name}': 不支持的数组类型（混合类型或嵌套结构）");
                None
            }
        }

        Value::Object(obj) => {
            // Only shallow objects are supported (all values are strings) → TOML Inline Table
            let mut inline_table = InlineTable::new();
            let mut all_strings = true;

            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    // InlineTable needs the Value type; toml_edit::value() returns an Item, so
                    // the inner Value has to be extracted
                    inline_table.insert(k, s.into());
                } else {
                    all_strings = false;
                    break;
                }
            }

            if all_strings && !inline_table.is_empty() {
                Some(Item::Value(toml_edit::Value::InlineTable(inline_table)))
            } else {
                log::warn!("跳过字段 '{field_name}': 对象值包含非字符串类型，建议使用子表语法");
                None
            }
        }

        Value::Null => {
            log::debug!("跳过字段 '{field_name}': TOML 不支持 null 值");
            None
        }
    }
}

/// Transport type on the write side, symmetric with [`codex_entry_transport_type`] on the import
/// side.
///
/// The spec may have no `type` (pasting `{"url": …}` in the panel's JSON mode and deeplinks don't
/// add it), and it can't always be treated as stdio then: that would write `command = ""` along
/// with `url`, for which Codex reports `url is not supported for stdio`; the whole config.toml
/// fails to load and the other working MCPs stop working too. The same goes for a spec that
/// explicitly says stdio but only has `url`.
fn spec_transport_type(spec: &Value) -> &str {
    let has = |key: &str| {
        spec.get(key)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
    };
    let explicit = spec.get("type").and_then(|v| v.as_str());
    if matches!(explicit, None | Some("stdio")) && !has("command") && has("url") {
        return "http";
    }
    explicit.unwrap_or("stdio")
}

/// Helper: convert a JSON MCP server spec into a toml_edit::Table
///
/// Strategy:
/// 1. Core fields (command, args, url, headers, env, cwd) are handled with strong types
/// 2. Extension fields (timeout, retry, etc.) are converted automatically via an allowlist
/// 3. Other unknown fields are converted with the generic converter where possible
///
/// Note: **do not write `type` out to Codex**. `[mcp_servers.*]` has no `type` field; Codex infers
/// the transport from `command` (stdio) or `url` (streamable HTTP). Writing `type = "stdio"` would
/// be flagged as an unknown field by the configuration validation of Codex 0.158+ (`unknown
/// configuration field mcp_servers.<id>.type`). The DB still keeps `type` so that the same server
/// spec can be shared between clients.
pub(super) fn json_server_to_toml_table(spec: &Value) -> Result<toml_edit::Table, AppError> {
    use toml_edit::{Array, Item, Table};

    let mut t = Table::new();
    let typ = spec_transport_type(spec);

    // Fields that don't go through generic conversion: those already handled with strong types
    // below for this transport (`type` is skipped only for compatibility with the DB spec), plus
    // those exclusive to the other transport. Codex first decides the transport from `command` /
    // `url`, then checks each of the other side's exclusive fields, and refuses to load the whole
    // configuration if any matches (`<field> is not supported for stdio|streamable_http`), so
    // only the fields of the chosen transport may be written. Both lists were tested on Codex
    // 0.160; `scopes` is accepted by both sides and is not in them.
    let skipped_fields: &[&str] = match typ {
        "stdio" => &[
            "type",
            "command",
            "args",
            "env",
            "cwd",
            // Belongs only to url entries
            "url",
            "headers",
            "http_headers",
            "env_http_headers",
            "http_headers_helper",
            "bearer_token_env_var",
            "oauth_resource",
        ],
        "http" | "sse" => &[
            "type",
            "url",
            "headers",
            "http_headers",
            // Belongs only to stdio entries
            "command",
            "args",
            "env",
            "env_vars",
            "cwd",
        ],
        _ => &["type"],
    };

    // Define the extension field allowlist (common optional Codex fields)
    let extended_fields = [
        // Common fields
        "timeout",
        "timeout_ms",
        "startup_timeout_ms",
        "startup_timeout_sec",
        "connection_timeout",
        "read_timeout",
        "debug",
        "log_level",
        "disabled",
        // stdio-specific
        "shell",
        "encoding",
        "working_dir",
        "restart_on_exit",
        "max_restart_count",
        // http/sse-specific
        "retry_count",
        "max_retry_attempts",
        "retry_delay",
        "cache_tools_list",
        "verify_ssl",
        "insecure",
        "proxy",
    ];

    // 1. Handle core fields (strongly typed)
    match typ {
        "stdio" => {
            let cmd = spec.get("command").and_then(|v| v.as_str()).unwrap_or("");
            t["command"] = toml_edit::value(cmd);

            if let Some(args) = spec.get("args").and_then(|v| v.as_array()) {
                let mut arr_v = Array::default();
                for a in args.iter().filter_map(|x| x.as_str()) {
                    arr_v.push(a);
                }
                if !arr_v.is_empty() {
                    t["args"] = Item::Value(toml_edit::Value::Array(arr_v));
                }
            }

            if let Some(cwd) = spec.get("cwd").and_then(|v| v.as_str()) {
                if !cwd.trim().is_empty() {
                    t["cwd"] = toml_edit::value(cwd);
                }
            }

            if let Some(env) = spec.get("env").and_then(|v| v.as_object()) {
                let mut env_tbl = Table::new();
                for (k, v) in env.iter() {
                    if let Some(s) = v.as_str() {
                        env_tbl[&k[..]] = toml_edit::value(s);
                    }
                }
                if !env_tbl.is_empty() {
                    t["env"] = Item::Table(env_tbl);
                }
            }
        }
        "http" | "sse" => {
            let url = spec.get("url").and_then(|v| v.as_str()).unwrap_or("");
            t["url"] = toml_edit::value(url);

            if let Some(headers) = spec.get("headers").and_then(|v| v.as_object()) {
                let mut h_tbl = Table::new();
                for (k, v) in headers.iter() {
                    if let Some(s) = v.as_str() {
                        h_tbl[&k[..]] = toml_edit::value(s);
                    }
                }
                if !h_tbl.is_empty() {
                    t["http_headers"] = Item::Table(h_tbl);
                }
            }
        }
        _ => {}
    }

    // 2. Handle extension fields and other unknown fields
    if let Some(obj) = spec.as_object() {
        for (key, value) in obj {
            // Skip fields already handled and fields exclusive to the other transport
            if skipped_fields.contains(&key.as_str()) {
                continue;
            }

            // Try the generic converter
            if let Some(toml_item) = json_value_to_toml_item(value, key) {
                t[&key[..]] = toml_item;

                // Log only the field name: unknown fields may also carry a token / secret.
                if extended_fields.contains(&key.as_str()) {
                    log::debug!("已转换扩展字段 '{key}'（值已省略）");
                } else {
                    log::debug!("已转换自定义字段 '{key}'（值已省略）");
                }
            }
        }
    }

    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_normalizes_non_table_mcp_servers_without_panicking() {
        // A config.toml the user edited by hand: mcp_servers is a string instead of a table.
        // Before the fix, `doc["mcp_servers"][id] = …` would panic.
        for malformed in [
            "mcp_servers = \"x\"\n",
            "mcp_servers = []\n",
            "mcp_servers = 42\n",
        ] {
            let mut doc = malformed
                .parse::<toml_edit::DocumentMut>()
                .expect("fixture parses");
            let table = json_server_to_toml_table(&json!({
                "type": "stdio",
                "command": "npx"
            }))
            .expect("server table");

            upsert_mcp_server_table(&mut doc, "echo", table)
                .unwrap_or_else(|e| panic!("upsert must not fail for {malformed:?}: {e}"));

            let servers = doc
                .get("mcp_servers")
                .and_then(|item| item.as_table_like())
                .unwrap_or_else(|| panic!("mcp_servers must be normalized to a table"));
            assert!(servers.contains_key("echo"));
        }
    }

    #[test]
    fn upsert_preserves_existing_servers_in_a_valid_table() {
        let mut doc = "[mcp_servers.keep]\ncommand = \"keep\"\n"
            .parse::<toml_edit::DocumentMut>()
            .expect("fixture parses");
        let table = json_server_to_toml_table(&json!({
            "type": "stdio",
            "command": "npx"
        }))
        .expect("server table");

        upsert_mcp_server_table(&mut doc, "added", table).expect("upsert");

        let servers = doc
            .get("mcp_servers")
            .and_then(|item| item.as_table_like())
            .expect("table");
        assert!(servers.contains_key("keep"), "existing server must survive");
        assert!(servers.contains_key("added"));
    }

    #[test]
    fn remove_deletes_from_inline_table_form_too() {
        // An inline table is valid TOML, but as_table_mut() returns None for it. Using it as the
        // guard would make deletion silently fail: the UI says removal succeeded, but the entry
        // is still there and Codex loads it again on the next start.
        let mut doc = "mcp_servers = { drop = { command = \"x\" }, keep = { command = \"y\" } }\n"
            .parse::<toml_edit::DocumentMut>()
            .expect("fixture parses");

        remove_mcp_server_from_doc(&mut doc, "drop");

        let servers = doc
            .get("mcp_servers")
            .and_then(|item| item.as_table_like())
            .expect("mcp_servers must still be table-like");
        assert!(
            !servers.contains_key("drop"),
            "removal must work on the inline-table form"
        );
        assert!(servers.contains_key("keep"), "siblings must survive");
    }

    #[test]
    fn remove_is_a_noop_on_non_table_mcp_servers() {
        // Must neither panic nor quietly erase the value the user wrote by hand
        let mut doc = "mcp_servers = 42\n"
            .parse::<toml_edit::DocumentMut>()
            .expect("fixture parses");

        remove_mcp_server_from_doc(&mut doc, "whatever");

        assert_eq!(doc.to_string(), "mcp_servers = 42\n");
    }

    #[test]
    fn http_headers_are_only_written_to_codex_http_headers() {
        let table = json_server_to_toml_table(&json!({
            "type": "http",
            "url": "https://mcp.example.com",
            "headers": {
                "Authorization": "Bearer top-secret",
                "X-Api-Key": "also-secret"
            },
            "timeout": 30
        }))
        .unwrap();

        let headers = table
            .get("http_headers")
            .and_then(|item| item.as_table())
            .expect("Codex http_headers table should be written");
        assert_eq!(
            headers.get("Authorization").and_then(|item| item.as_str()),
            Some("Bearer top-secret")
        );
        assert!(
            table.get("headers").is_none(),
            "legacy headers must not be emitted a second time"
        );
        assert_eq!(
            table.get("timeout").and_then(|item| item.as_integer()),
            Some(30)
        );
    }

    #[test]
    fn codex_mcp_table_omits_type_field() {
        // Codex's [mcp_servers.*] has no `type` field: the transport is inferred from command /
        // url. Writing `type` would be flagged by Codex 0.158+ as an unknown configuration field.
        for spec in [
            json!({ "type": "stdio", "command": "echo", "args": ["hi"] }),
            json!({ "type": "http", "url": "https://mcp.example.com/mcp" }),
        ] {
            let table = json_server_to_toml_table(&spec).unwrap();
            assert!(
                table.get("type").is_none(),
                "Codex MCP table must not contain a `type` field"
            );
        }
    }

    #[test]
    fn spec_without_type_is_written_by_its_url_or_command() {
        // `{"url": …}` pasted in the panel's JSON mode carries no type: it must be written as
        // url, not as `command = ""` + `url` (Codex would refuse to load the whole
        // configuration).
        let remote = json_server_to_toml_table(&json!({
            "url": "https://mcp.example.com/mcp",
            "headers": { "Authorization": "Bearer t" }
        }))
        .unwrap();
        assert_eq!(
            remote.get("url").and_then(|item| item.as_str()),
            Some("https://mcp.example.com/mcp")
        );
        assert!(remote.get("command").is_none());
        assert!(remote.get("http_headers").is_some());
        assert!(remote.get("headers").is_none());

        // Explicit stdio with only a url: likewise written as url.
        let mislabeled = json_server_to_toml_table(&json!({
            "type": "stdio",
            "command": "",
            "url": "https://mcp.example.com/mcp"
        }))
        .unwrap();
        assert!(mislabeled.get("command").is_none());
        assert!(mislabeled.get("url").is_some());

        // No type, only command: still stdio.
        let local =
            json_server_to_toml_table(&json!({ "command": "npx", "args": ["-y", "x"] })).unwrap();
        assert_eq!(
            local.get("command").and_then(|item| item.as_str()),
            Some("npx")
        );
        assert!(local.get("url").is_none());
    }

    #[test]
    fn codex_mcp_table_only_carries_the_chosen_transports_fields() {
        // Codex refuses to load entries that have both command and url, and url entries that have
        // args/env.
        let stdio = json_server_to_toml_table(&json!({
            "type": "stdio",
            "command": "npx",
            "url": "https://stray.example.com",
            "headers": { "X": "y" }
        }))
        .unwrap();
        assert!(stdio.get("url").is_none());
        assert!(stdio.get("headers").is_none());
        assert!(stdio.get("http_headers").is_none());

        let remote = json_server_to_toml_table(&json!({
            "type": "http",
            "url": "https://mcp.example.com/mcp",
            "command": "stray",
            "args": ["a"],
            "env": { "A": "b" },
            "cwd": "/tmp"
        }))
        .unwrap();
        for key in ["command", "args", "env", "cwd"] {
            assert!(remote.get(key).is_none(), "{key} must not be written");
        }
    }

    #[test]
    fn codex_only_fields_follow_their_transport() {
        // Exclusive fields imported from Codex are stored as is in the spec. Those left over
        // after the transport was changed by hand would likewise make Codex refuse to load the
        // whole configuration; under the applicable transport they must be written as usual.
        let stdio_only = json!({ "env_vars": ["TOKEN"] });
        let url_only = json!({
            "env_http_headers": { "X-Key": "TOKEN" },
            "http_headers_helper": "helper",
            "bearer_token_env_var": "TOKEN",
            "oauth_resource": "https://mcp.example.com"
        });
        let spec = |base: Value| {
            let mut spec = base;
            for extra in [&stdio_only, &url_only] {
                for (key, value) in extra.as_object().unwrap() {
                    spec[key] = value.clone();
                }
            }
            spec["scopes"] = json!(["read"]);
            spec
        };
        let keys = |fields: &Value| {
            fields
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };

        let stdio =
            json_server_to_toml_table(&spec(json!({ "type": "stdio", "command": "npx" }))).unwrap();
        for key in keys(&stdio_only) {
            assert!(stdio.get(&key).is_some(), "{key} belongs to stdio entries");
        }
        for key in keys(&url_only) {
            assert!(
                stdio.get(&key).is_none(),
                "{key} must not reach a stdio entry"
            );
        }
        assert!(stdio.get("scopes").is_some());

        let remote = json_server_to_toml_table(&spec(
            json!({ "type": "http", "url": "https://mcp.example.com/mcp" }),
        ))
        .unwrap();
        for key in keys(&url_only) {
            assert!(remote.get(&key).is_some(), "{key} belongs to url entries");
        }
        for key in keys(&stdio_only) {
            assert!(
                remote.get(&key).is_none(),
                "{key} must not reach a url entry"
            );
        }
        assert!(remote.get("scopes").is_some());
    }

    #[test]
    fn codex_entry_transport_type_infers_from_url() {
        // An explicit type takes priority
        let explicit: toml::value::Table =
            toml::from_str("type = \"sse\"\nurl = \"https://x/sse\"\n").expect("fixture parses");
        assert_eq!(codex_entry_transport_type(&explicit), "sse");

        // No type: has url → http (otherwise an HTTP server would be misjudged as stdio)
        let http: toml::value::Table =
            toml::from_str("url = \"https://x/mcp\"\n").expect("fixture parses");
        assert_eq!(codex_entry_transport_type(&http), "http");

        // No type: only command → stdio
        let stdio: toml::value::Table =
            toml::from_str("command = \"npx\"\nargs = [\"-y\", \"server\"]\n")
                .expect("fixture parses");
        assert_eq!(codex_entry_transport_type(&stdio), "stdio");
    }
}

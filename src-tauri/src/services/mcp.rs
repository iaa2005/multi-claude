use indexmap::IndexMap;
use std::collections::HashMap;

use crate::app_config::{AppType, McpServer};
use crate::error::AppError;
use crate::mcp;
use crate::store::AppState;

/// MCP business logic (unified structure since v3.7.0)
pub struct McpService;

/// Result for a single app in "重新同步到各应用" (resync to all apps)
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppSyncOutcome {
    pub app: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl McpService {
    /// Get all MCP servers (unified structure)
    pub fn get_all_servers(state: &AppState) -> Result<IndexMap<String, McpServer>, AppError> {
        state.db.get_all_mcp_servers()
    }

    /// Add or update an MCP server
    pub fn upsert_server(state: &AppState, server: McpServer) -> Result<(), AppError> {
        // Read the old state: used to handle the case of "unchecking an app while editing" (it
        // has to be removed from the corresponding live config)
        let prev_apps = state
            .db
            .get_all_mcp_servers()?
            .get(&server.id)
            .map(|s| s.apps.clone())
            .unwrap_or_default();

        // MCode / Pi files and the database are committed together: if any step fails, everything
        // is restored
        let save_with_pi = || {
            if server.apps.pi || prev_apps.pi {
                mcp::pi::sync_and_commit(
                    &server.id,
                    mcp::pi::PiChange::from_enabled(server.apps.pi.then_some(&server.server)),
                    || state.db.save_mcp_server(&server),
                )
            } else {
                state.db.save_mcp_server(&server)
            }
        };
        if server.apps.mcode || prev_apps.mcode {
            mcp::mcode::sync_and_commit(
                &server.id,
                server.apps.mcode.then_some(&server.server),
                save_with_pi,
            )?;
        } else {
            save_with_pi()?;
        }

        // Handle disabling: if the old version had it enabled and the new one unchecks it, remove
        // it from that app's live config
        if prev_apps.claude && !server.apps.claude {
            Self::remove_server_from_app(state, &server.id, &AppType::Claude)?;
        }
        if prev_apps.codex && !server.apps.codex {
            Self::remove_server_from_app(state, &server.id, &AppType::Codex)?;
        }
        if prev_apps.gemini && !server.apps.gemini {
            Self::remove_server_from_app(state, &server.id, &AppType::Gemini)?;
        }
        if prev_apps.grokbuild && !server.apps.grokbuild {
            Self::remove_server_from_app(state, &server.id, &AppType::GrokBuild)?;
        }
        if prev_apps.opencode && !server.apps.opencode {
            Self::remove_server_from_app(state, &server.id, &AppType::OpenCode)?;
        }
        if prev_apps.hermes && !server.apps.hermes {
            Self::remove_server_from_app(state, &server.id, &AppType::Hermes)?;
        }

        // Sync to each enabled app
        Self::sync_server_to_apps(state, &server)?;

        Ok(())
    }

    /// Delete an MCP server
    pub fn delete_server(state: &AppState, id: &str) -> Result<bool, AppError> {
        let server = state.db.get_all_mcp_servers()?.shift_remove(id);

        if let Some(server) = server {
            let delete_with_pi = || {
                if server.apps.pi {
                    mcp::pi::sync_and_commit(id, mcp::pi::PiChange::Remove, || {
                        state.db.delete_mcp_server(id)
                    })
                } else {
                    state.db.delete_mcp_server(id)
                }
            };
            if server.apps.mcode {
                mcp::mcode::sync_and_commit(id, None, delete_with_pi)?;
            } else {
                delete_with_pi()?;
            }
            if !server.apps.pi {
                // Unchecking only disables it in Pi and keeps the entry: once the server is
                // deleted, clean that up too (best effort)
                if let Err(err) = mcp::pi::remove_disabled_if_managed(id, &server.server) {
                    log::warn!("清理 Pi 中已禁用的 MCP 条目 '{id}' 失败: {err}");
                }
            }

            // Remove from the live config of all apps
            Self::remove_server_from_all_apps(state, id, &server)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Toggle the enabled state for the given app
    pub fn toggle_app(
        state: &AppState,
        server_id: &str,
        app: AppType,
        enabled: bool,
    ) -> Result<(), AppError> {
        if matches!(app, AppType::Mcode | AppType::Pi) {
            if let Some(server) = state.db.get_all_mcp_servers()?.get(server_id) {
                let spec = enabled.then_some(&server.server);
                let commit = || {
                    state
                        .db
                        .update_mcp_server_app_enabled(server_id, &app, enabled)
                };
                if app == AppType::Mcode {
                    mcp::mcode::sync_and_commit(server_id, spec, commit)?;
                } else {
                    mcp::pi::sync_and_commit(
                        server_id,
                        mcp::pi::PiChange::from_enabled(spec),
                        commit,
                    )?;
                }
            }
            return Ok(());
        }
        if let Some(server) = state
            .db
            .update_mcp_server_app_enabled(server_id, &app, enabled)?
        {
            // Sync to the corresponding app
            if enabled {
                Self::sync_server_to_app(state, &server, &app)?;
            } else {
                Self::remove_server_from_app(state, server_id, &app)?;
            }
        }

        Ok(())
    }

    /// Sync an MCP server to all enabled apps
    fn sync_server_to_apps(_state: &AppState, server: &McpServer) -> Result<(), AppError> {
        for app in server.apps.enabled_apps() {
            if matches!(app, AppType::Mcode | AppType::Pi) {
                continue; // Already written before saving the managed state.
            }
            Self::sync_server_to_app_no_config(server, &app)?;
        }

        Ok(())
    }

    /// Sync an MCP server to the given app
    fn sync_server_to_app(
        _state: &AppState,
        server: &McpServer,
        app: &AppType,
    ) -> Result<(), AppError> {
        Self::sync_server_to_app_no_config(server, app)
    }

    fn sync_server_to_app_no_config(server: &McpServer, app: &AppType) -> Result<(), AppError> {
        match app {
            AppType::Claude => {
                mcp::sync_single_server_to_claude(&Default::default(), &server.id, &server.server)?;
            }
            AppType::ClaudeDesktop | AppType::ClaudeScience => {
                log::debug!("3P clients do not use MultiClaude MCP sync, skipping");
            }
            AppType::Codex => {
                // Codex uses TOML format, must use the correct function
                mcp::sync_single_server_to_codex(&Default::default(), &server.id, &server.server)?;
            }
            AppType::Gemini => {
                mcp::sync_single_server_to_gemini(&Default::default(), &server.id, &server.server)?;
            }
            AppType::GrokBuild => {
                mcp::sync_single_server_to_grokbuild(
                    &Default::default(),
                    &server.id,
                    &server.server,
                )?;
            }
            AppType::OpenCode => {
                mcp::sync_single_server_to_opencode(
                    &Default::default(),
                    &server.id,
                    &server.server,
                )?;
            }
            AppType::OpenClaw => {
                // OpenClaw MCP support is still in development (Issue #4834)
                // Skip for now
                log::debug!("OpenClaw MCP support is still in development, skipping sync");
            }
            AppType::Hermes => {
                mcp::sync_single_server_to_hermes(&Default::default(), &server.id, &server.server)?;
            }
            AppType::Mcode => mcp::mcode::sync(&server.id, Some(&server.server))?,
            AppType::Pi => mcp::pi::sync(&server.id, Some(&server.server))?,
        }
        Ok(())
    }

    /// Remove from all apps that have ever had this server enabled
    fn remove_server_from_all_apps(
        state: &AppState,
        id: &str,
        server: &McpServer,
    ) -> Result<(), AppError> {
        // Remove from all apps where it was ever enabled
        for app in server.apps.enabled_apps() {
            if matches!(app, AppType::Mcode | AppType::Pi) {
                continue; // Already removed before deleting the managed record.
            }
            Self::remove_server_from_app(state, id, &app)?;
        }
        Ok(())
    }

    fn remove_server_from_app(_state: &AppState, id: &str, app: &AppType) -> Result<(), AppError> {
        match app {
            AppType::Claude => mcp::remove_server_from_claude(id)?,
            AppType::ClaudeDesktop | AppType::ClaudeScience => {
                log::debug!("3P clients do not use MultiClaude MCP sync, skipping");
            }
            AppType::Codex => mcp::remove_server_from_codex(id)?,
            AppType::Gemini => mcp::remove_server_from_gemini(id)?,
            AppType::GrokBuild => mcp::remove_server_from_grokbuild(id)?,
            AppType::OpenCode => {
                mcp::remove_server_from_opencode(id)?;
            }
            AppType::OpenClaw => {
                // OpenClaw MCP support is still in development
                log::debug!("OpenClaw MCP support is still in development, skipping remove");
            }
            AppType::Hermes => {
                mcp::remove_server_from_hermes(id)?;
            }
            AppType::Mcode => mcp::mcode::sync(id, None)?,
            AppType::Pi => mcp::pi::sync(id, None)?,
        }
        Ok(())
    }

    /// Manually sync all enabled MCP servers to their apps.
    ///
    /// Best-effort: a projection failure for one app (such as bad JSON in ~/.claude.json) doesn't
    /// block the other apps. The live files of the apps are independent, and damage in one is no
    /// reason to leave the MCP state of the others stale. If anything failed after running
    /// everything, aggregate it into one error so the caller keeps visibility.
    pub fn sync_all_enabled(state: &AppState) -> Result<(), AppError> {
        let servers = Self::get_all_servers(state)?;

        let mut failures: Vec<String> = Vec::new();
        for app in AppType::all() {
            if let Err(err) = Self::project_servers_to_app(state, &servers, &app) {
                log::warn!("同步 MCP 到 {app:?} 失败: {err}");
                failures.push(format!("{}: {err}", app.as_str()));
            }
        }

        if failures.is_empty() {
            Ok(())
        } else {
            Err(AppError::Message(format!(
                "部分应用 MCP 同步失败: {}",
                failures.join("; ")
            )))
        }
    }

    /// Project the enabled state to a single app only. Used for a targeted re-projection after an
    /// app's live config has been rewritten as a whole, to avoid dragging the failure surface of
    /// unrelated apps (such as bad JSON in ~/.claude.json) into the critical path of the target
    /// app.
    pub fn sync_enabled_for_app(state: &AppState, app: &AppType) -> Result<(), AppError> {
        let servers = Self::get_all_servers(state)?;
        Self::project_servers_to_app(state, &servers, app)
    }

    /// Apps whose MCP is managed by MultiClaude (Claude Desktop and OpenClaw don't support it)
    pub fn live_sync_apps() -> Vec<AppType> {
        AppType::all()
            .filter(|app| !matches!(app, AppType::OpenClaw | AppType::ClaudeDesktop))
            .collect()
    }

    /// Resolve the target apps of "resync": omitted or an empty list = all managed apps; an
    /// unknown app or one that doesn't support MCP is an error rather than silently skipped.
    pub fn resync_targets(apps: Option<&[String]>) -> Result<Vec<AppType>, AppError> {
        let managed = Self::live_sync_apps();
        let Some(apps) = apps.filter(|apps| !apps.is_empty()) else {
            return Ok(managed);
        };
        let mut targets = Vec::new();
        for raw in apps {
            let app = <AppType as std::str::FromStr>::from_str(raw)?;
            if !managed.contains(&app) {
                return Err(AppError::Message(format!(
                    "{} 不支持由 MultiClaude 管理 MCP",
                    app.as_str()
                )));
            }
            if !targets.contains(&app) {
                targets.push(app);
            }
        }
        Ok(targets)
    }

    /// Re-project the enabled state in the database into one app's live config, reporting the
    /// result per app.
    /// The caller is responsible for taking this app's switch lock first.
    pub fn resync_app(state: &AppState, app: &AppType) -> McpAppSyncOutcome {
        match Self::sync_enabled_for_app(state, app) {
            Ok(()) => McpAppSyncOutcome {
                app: app.as_str().to_string(),
                ok: true,
                error: None,
            },
            Err(err) => {
                log::warn!("重新同步 MCP 到 {app:?} 失败: {err}");
                McpAppSyncOutcome {
                    app: app.as_str().to_string(),
                    ok: false,
                    error: Some(err.to_string()),
                }
            }
        }
    }

    fn project_servers_to_app(
        state: &AppState,
        servers: &IndexMap<String, McpServer>,
        app: &AppType,
    ) -> Result<(), AppError> {
        if matches!(app, AppType::OpenClaw | AppType::ClaudeDesktop) {
            return Ok(());
        }

        // Tolerate errors entry by entry: one that can't be written (spec is not an object, a
        // type this app doesn't recognize) shouldn't leave all the servers after it stuck in the
        // old state. Aggregate and report after running everything, so the caller still sees the
        // failures. Entries with the same error are merged into one item: when the live file
        // itself is damaged, every entry reports the same sentence.
        let mut failures: IndexMap<String, Vec<&str>> = IndexMap::new();
        for server in servers.values() {
            let result = if server.apps.is_enabled_for(app) {
                Self::sync_server_to_app(state, server, app)
            } else if !matches!(app, AppType::Mcode | AppType::Pi) {
                Self::remove_server_from_app(state, &server.id, app)
            } else {
                // MCode / Pi's false flag also covers pre-existing, unmanaged servers.
                // Only explicit disable/delete operations may remove those entries.
                Ok(())
            };
            if let Err(err) = result {
                log::warn!("同步 MCP 服务器 '{}' 到 {app:?} 失败: {err}", server.id);
                failures
                    .entry(err.to_string())
                    .or_default()
                    .push(&server.id);
            }
        }

        if failures.is_empty() {
            return Ok(());
        }
        let detail = failures
            .iter()
            .map(|(error, ids)| format!("{}: {error}", ids.join(", ")))
            .collect::<Vec<_>>()
            .join("; ");
        Err(AppError::Message(format!(
            "部分 MCP 服务器同步到 {} 失败: {detail}",
            app.as_str()
        )))
    }

    // ========================================================================
    // Compatibility layer: supports the old v3.6.x commands (deprecated, to be removed in v4.0)
    // ========================================================================

    /// [Deprecated] Get the MCP servers of the given app (old API compatibility)
    #[deprecated(since = "3.7.0", note = "Use get_all_servers instead")]
    pub fn get_servers(
        state: &AppState,
        app: AppType,
    ) -> Result<HashMap<String, serde_json::Value>, AppError> {
        let all_servers = Self::get_all_servers(state)?;
        let mut result = HashMap::new();

        for (id, server) in all_servers {
            if server.apps.is_enabled_for(&app) {
                result.insert(id, server.server);
            }
        }

        Ok(result)
    }

    /// [Deprecated] Set the enabled state of an MCP server in the given app (old API
    /// compatibility)
    #[deprecated(since = "3.7.0", note = "Use toggle_app instead")]
    pub fn set_enabled(
        state: &AppState,
        app: AppType,
        id: &str,
        enabled: bool,
    ) -> Result<bool, AppError> {
        Self::toggle_app(state, id, app, enabled)?;
        Ok(true)
    }

    /// [Deprecated] Sync enabled MCP servers to the given app (old API compatibility)
    #[deprecated(since = "3.7.0", note = "Use sync_all_enabled instead")]
    pub fn sync_enabled(state: &AppState, app: AppType) -> Result<(), AppError> {
        let servers = Self::get_all_servers(state)?;

        for server in servers.values() {
            if server.apps.is_enabled_for(&app) {
                Self::sync_server_to_app(state, server, &app)?;
            }
        }

        Ok(())
    }

    /// Import MCP from Claude (updated to the unified structure in v3.7.0)
    pub fn import_from_claude(state: &AppState) -> Result<usize, AppError> {
        // Create a temporary MultiAppConfig for the import
        let mut temp_config = crate::app_config::MultiAppConfig::default();

        // Call the original import logic (from mcp.rs)
        let count = crate::mcp::import_from_claude(&mut temp_config)?;

        let mut new_count = 0;

        // If any servers were imported, save them to the database
        if count > 0 {
            if let Some(servers) = &temp_config.mcp.servers {
                let mut existing = state.db.get_all_mcp_servers()?;
                for server in servers.values() {
                    // Already exists: only enable Claude, without overwriting other fields
                    // (consistent with the import module's semantics)
                    let to_save = if let Some(existing_server) = existing.get(&server.id) {
                        let mut merged = existing_server.clone();
                        merged.apps.claude = true;
                        merged
                    } else {
                        // A genuinely new server
                        new_count += 1;
                        server.clone()
                    };

                    state.db.save_mcp_server(&to_save)?;
                    existing.insert(to_save.id.clone(), to_save.clone());

                    // Import reads existing config and should not write back into any app's live
                    // config.
                    // Write back only on explicit editing, enabling / disabling or manual sync.
                }
            }
        }

        Ok(new_count)
    }

    /// Import MCP from Codex (updated to the unified structure in v3.7.0)
    pub fn import_from_codex(state: &AppState) -> Result<usize, AppError> {
        // Create a temporary MultiAppConfig for the import
        let mut temp_config = crate::app_config::MultiAppConfig::default();

        // Call the original import logic (from mcp.rs)
        let count = crate::mcp::import_from_codex(&mut temp_config)?;

        let mut new_count = 0;

        // If any servers were imported, save them to the database
        if count > 0 {
            if let Some(servers) = &temp_config.mcp.servers {
                let mut existing = state.db.get_all_mcp_servers()?;
                for server in servers.values() {
                    // Already exists: only enable Codex, without overwriting other fields
                    // (consistent with the import module's semantics)
                    let to_save = if let Some(existing_server) = existing.get(&server.id) {
                        let mut merged = existing_server.clone();
                        merged.apps.codex = true;
                        merged
                    } else {
                        // A genuinely new server
                        new_count += 1;
                        server.clone()
                    };

                    state.db.save_mcp_server(&to_save)?;
                    existing.insert(to_save.id.clone(), to_save.clone());

                    // Import reads existing config and should not write back into any app's live
                    // config.
                    // Write back only on explicit editing, enabling / disabling or manual sync.
                }
            }
        }

        Ok(new_count)
    }

    /// Import MCP from Gemini (updated to the unified structure in v3.7.0)
    pub fn import_from_gemini(state: &AppState) -> Result<usize, AppError> {
        // Create a temporary MultiAppConfig for the import
        let mut temp_config = crate::app_config::MultiAppConfig::default();

        // Call the original import logic (from mcp.rs)
        let count = crate::mcp::import_from_gemini(&mut temp_config)?;

        let mut new_count = 0;

        // If any servers were imported, save them to the database
        if count > 0 {
            if let Some(servers) = &temp_config.mcp.servers {
                let mut existing = state.db.get_all_mcp_servers()?;
                for server in servers.values() {
                    // Already exists: only enable Gemini, without overwriting other fields
                    // (consistent with the import module's semantics)
                    let to_save = if let Some(existing_server) = existing.get(&server.id) {
                        let mut merged = existing_server.clone();
                        merged.apps.gemini = true;
                        merged
                    } else {
                        // A genuinely new server
                        new_count += 1;
                        server.clone()
                    };

                    state.db.save_mcp_server(&to_save)?;
                    existing.insert(to_save.id.clone(), to_save.clone());

                    // Import reads existing config and should not write back into any app's live
                    // config.
                    // Write back only on explicit editing, enabling / disabling or manual sync.
                }
            }
        }

        Ok(new_count)
    }

    /// Import MCP from Grok Build's `[mcp_servers]`.
    pub fn import_from_grokbuild(state: &AppState) -> Result<usize, AppError> {
        let mut temp_config = crate::app_config::MultiAppConfig::default();
        let count = crate::mcp::import_from_grokbuild(&mut temp_config)?;
        let mut new_count = 0;

        if count > 0 {
            if let Some(servers) = &temp_config.mcp.servers {
                let mut existing = state.db.get_all_mcp_servers()?;
                for server in servers.values() {
                    let to_save = if let Some(existing_server) = existing.get(&server.id) {
                        let mut merged = existing_server.clone();
                        merged.apps.grokbuild = true;
                        merged
                    } else {
                        new_count += 1;
                        server.clone()
                    };
                    state.db.save_mcp_server(&to_save)?;
                    existing.insert(to_save.id.clone(), to_save);
                }
            }
        }
        Ok(new_count)
    }

    /// Import MCP from OpenCode (added in v3.9.2+)
    pub fn import_from_opencode(state: &AppState) -> Result<usize, AppError> {
        // Create a temporary MultiAppConfig for the import
        let mut temp_config = crate::app_config::MultiAppConfig::default();

        // Call the original import logic (from mcp/opencode.rs)
        let count = crate::mcp::import_from_opencode(&mut temp_config)?;

        let mut new_count = 0;

        // If any servers were imported, save them to the database
        if count > 0 {
            if let Some(servers) = &temp_config.mcp.servers {
                let mut existing = state.db.get_all_mcp_servers()?;
                for server in servers.values() {
                    // Already exists: only enable OpenCode, without overwriting other fields
                    // (consistent with the import module's semantics)
                    let to_save = if let Some(existing_server) = existing.get(&server.id) {
                        let mut merged = existing_server.clone();
                        merged.apps.opencode = true;
                        merged
                    } else {
                        // A genuinely new server
                        new_count += 1;
                        server.clone()
                    };

                    state.db.save_mcp_server(&to_save)?;
                    existing.insert(to_save.id.clone(), to_save.clone());

                    // Import reads existing config and should not write back into any app's live
                    // config.
                    // Write back only on explicit editing, enabling / disabling or manual sync.
                }
            }
        }

        Ok(new_count)
    }

    /// Import MCP from Hermes
    pub fn import_from_hermes(state: &AppState) -> Result<usize, AppError> {
        // Create a temporary MultiAppConfig for the import
        let mut temp_config = crate::app_config::MultiAppConfig::default();

        // Call the import logic (from mcp/hermes.rs)
        let count = crate::mcp::import_from_hermes(&mut temp_config)?;

        let mut new_count = 0;

        // If any servers were imported, save them to the database
        if count > 0 {
            if let Some(servers) = &temp_config.mcp.servers {
                let mut existing = state.db.get_all_mcp_servers()?;
                for server in servers.values() {
                    // Already exists: only enable Hermes, without overwriting other fields
                    // (consistent with the import module's semantics)
                    let to_save = if let Some(existing_server) = existing.get(&server.id) {
                        let mut merged = existing_server.clone();
                        merged.apps.hermes = true;
                        merged
                    } else {
                        // A genuinely new server
                        new_count += 1;
                        server.clone()
                    };

                    state.db.save_mcp_server(&to_save)?;
                    existing.insert(to_save.id.clone(), to_save.clone());

                    // Import reads existing config and should not write back into any app's live
                    // config.
                    // Write back only on explicit editing, enabling / disabling or manual sync.
                }
            }
        }

        Ok(new_count)
    }

    /// Import servers from all apps that support MCP, returning the number newly imported.
    ///
    /// Best-effort: a failed import for one app (such as a bad config.toml) doesn't block the
    /// others; if anything failed after running everything, aggregate it into one error. The
    /// historical implementation swallowed errors per app with `unwrap_or(0)`, so a bad file only
    /// showed up as "0 imported successfully" and users had no way of knowing which app had the
    /// problem.
    pub fn import_from_all_apps(state: &AppState) -> Result<usize, AppError> {
        let mut total = 0;
        let mut failures: Vec<String> = Vec::new();

        let results: [(&str, Result<usize, AppError>); 8] = [
            ("claude", Self::import_from_claude(state)),
            ("codex", Self::import_from_codex(state)),
            ("gemini", Self::import_from_gemini(state)),
            ("grokbuild", Self::import_from_grokbuild(state)),
            ("opencode", Self::import_from_opencode(state)),
            ("hermes", Self::import_from_hermes(state)),
            ("mcode", mcp::mcode::import(state)),
            ("pi", mcp::pi::import(state)),
        ];
        for (app, result) in results {
            match result {
                Ok(count) => total += count,
                Err(err) => {
                    log::warn!("从 {app} 导入 MCP 失败: {err}");
                    failures.push(format!("{app}: {err}"));
                }
            }
        }

        if failures.is_empty() {
            Ok(total)
        } else {
            Err(AppError::Message(format!(
                "已导入 {total} 个，部分应用导入失败: {}",
                failures.join("; ")
            )))
        }
    }
}

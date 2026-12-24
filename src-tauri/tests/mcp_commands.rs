use std::collections::HashMap;
use std::fs;

use serde_json::json;

use cc_switch_lib::{
    get_claude_mcp_path, get_claude_mcp_status, get_claude_settings_path, get_grok_config_path,
    import_default_config_test_hook, read_claude_mcp_config, update_settings, AppError,
    AppSettings, AppType, McpApps, McpServer, McpService, MultiAppConfig, ProviderService,
};

#[path = "support.rs"]
mod support;
use support::{
    create_test_state, create_test_state_with_config, ensure_test_home, reset_test_fs, test_mutex,
};

#[test]
fn mcode_import_ignores_native_metadata_and_continues_after_conflicts() {
    let _guard = test_mutex().lock().unwrap();
    reset_test_fs();
    let state = create_test_state().unwrap();
    let path = ensure_test_home().join(".minimax/mcp.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    for id in ["a-conflict", "b-shared"] {
        let server: McpServer = serde_json::from_value(json!({
            "id":id, "name":id, "server":{"type":"http","url":"https://example.com/mcp"},
            "apps":{"claude":true}
        }))
        .unwrap();
        state.db.save_mcp_server(&server).unwrap();
    }
    let original = json!({"mcpServers":{
        "a-conflict":{"command":"different"},
        "b-shared":{"type":"streamable-http","url":"https://example.com/mcp","timeout":5000,"description":"native","tools":[{"name":"tool"}]},
        "c-new":{"command":"node"}
    }});
    fs::write(&path, original.to_string()).unwrap();
    let error = McpService::import_from_all_apps(&state)
        .unwrap_err()
        .to_string();
    assert!(error.contains("a-conflict"));
    assert!(!error.contains("b-shared"));
    let servers = state.db.get_all_mcp_servers().unwrap();
    assert!(!servers["a-conflict"].apps.mcode);
    assert!(servers["b-shared"].apps.mcode && servers["b-shared"].apps.claude);
    assert!(servers["c-new"].apps.mcode);
    McpService::sync_enabled_for_app(&state, &AppType::Mcode).unwrap();
    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for field in ["timeout", "description", "tools"] {
        assert_eq!(
            written["mcpServers"]["b-shared"][field],
            original["mcpServers"]["b-shared"][field]
        );
    }
    assert_eq!(
        written["mcpServers"]["a-conflict"],
        original["mcpServers"]["a-conflict"]
    );
}

#[test]
fn mcode_write_failures_keep_managed_mcp_state_for_all_write_entries() {
    let _guard = test_mutex().lock().unwrap();
    reset_test_fs();
    let state = create_test_state().unwrap();
    let path = ensure_test_home().join(".minimax/mcp.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let server: McpServer = serde_json::from_value(json!({
        "id":"managed", "name":"Managed", "server":{"command":"node"}, "apps":{"mcode":true}
    }))
    .unwrap();
    state.db.save_mcp_server(&server).unwrap();
    fs::write(&path, "invalid json").unwrap();
    assert!(McpService::toggle_app(&state, &server.id, AppType::Mcode, false).is_err());
    let mut disabled = server.clone();
    disabled.apps.mcode = false;
    assert!(McpService::upsert_server(&state, disabled.clone()).is_err());
    let mut edited = server.clone();
    edited.server = json!({"command":"replacement"});
    assert!(McpService::upsert_server(&state, edited).is_err());
    assert!(McpService::delete_server(&state, &server.id).is_err());
    let current = &state.db.get_all_mcp_servers().unwrap()[&server.id];
    assert!(current.apps.mcode);
    assert_eq!(current.server, server.server);
    assert_eq!(fs::read_to_string(&path).unwrap(), "invalid json");
    state.db.save_mcp_server(&disabled).unwrap();
    assert!(McpService::toggle_app(&state, &server.id, AppType::Mcode, true).is_err());
    assert!(
        !state.db.get_all_mcp_servers().unwrap()[&server.id]
            .apps
            .mcode
    );
    fs::write(&path, "{}").unwrap();
    McpService::toggle_app(&state, &server.id, AppType::Mcode, true).unwrap();
    assert!(
        state.db.get_all_mcp_servers().unwrap()[&server.id]
            .apps
            .mcode
    );
    McpService::toggle_app(&state, &server.id, AppType::Mcode, false).unwrap();
    assert!(
        !state.db.get_all_mcp_servers().unwrap()[&server.id]
            .apps
            .mcode
    );
}

#[test]
fn mcode_automatic_sync_preserves_unmanaged_same_name_servers() {
    let _guard = test_mutex().lock().unwrap();
    reset_test_fs();
    let state = create_test_state().unwrap();
    let path = ensure_test_home().join(".minimax/mcp.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let native = json!({"mcpServers":{"context7":{"command":"native-server","enabled":true}}});
    fs::write(&path, native.to_string()).unwrap();
    let server = McpServer {
        id: "context7".into(),
        name: "Context7".into(),
        server: json!({"command":"managed-server"}),
        apps: McpApps {
            claude: true,
            ..Default::default()
        },
        description: None,
        homepage: None,
        docs: None,
        tags: vec![],
    };
    state.db.save_mcp_server(&server).unwrap();
    let error = McpService::import_from_all_apps(&state).unwrap_err();
    assert!(error.to_string().contains("context7"));
    assert!(
        !state.db.get_all_mcp_servers().unwrap()["context7"]
            .apps
            .mcode
    );
    McpService::sync_enabled_for_app(&state, &AppType::Mcode).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap()).unwrap(),
        native
    );
    McpService::toggle_app(&state, "context7", AppType::Mcode, true).unwrap();
    McpService::import_from_all_apps(&state).unwrap();
    McpService::toggle_app(&state, "context7", AppType::Mcode, false).unwrap();
    let disabled: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(disabled["mcpServers"].get("context7").is_none());
}

#[test]
fn pi_toggle_writes_its_mcp_json_and_keeps_pi_fields() {
    let _guard = test_mutex().lock().unwrap();
    reset_test_fs();
    let state = create_test_state().unwrap();
    let path = ensure_test_home().join(".pi/agent/mcp.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        json!({"mcpServers":{"docs":{"command":"old","exposure":"direct","timeout":30}}})
            .to_string(),
    )
    .unwrap();
    let read = || -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
    };
    let server: McpServer = serde_json::from_value(json!({
        "id":"docs", "name":"Docs", "server":{"type":"stdio","command":"node","args":["s.js"]}, "apps":{}
    }))
    .unwrap();
    state.db.save_mcp_server(&server).unwrap();

    McpService::toggle_app(&state, "docs", AppType::Pi, true).unwrap();
    let docs = &read()["mcpServers"]["docs"];
    assert_eq!(docs["command"], "node");
    assert_eq!(docs["args"], json!(["s.js"]));
    assert_eq!(docs["exposure"], "direct");
    assert_eq!(docs["timeout"], 30);
    assert!(state.db.get_all_mcp_servers().unwrap()["docs"].apps.pi);

    // Unchecking only disables it in Pi, keeping the entry and Pi's own settings
    McpService::toggle_app(&state, "docs", AppType::Pi, false).unwrap();
    let disabled = &read()["mcpServers"]["docs"];
    assert_eq!(disabled["enabled"], false);
    assert_eq!(disabled["exposure"], "direct");
    assert!(!state.db.get_all_mcp_servers().unwrap()["docs"].apps.pi);

    // The entry is removed only when the server is deleted in CC Switch
    McpService::delete_server(&state, "docs").unwrap();
    assert!(read()["mcpServers"].get("docs").is_none());

    // Pi doesn't support SSE: the write is rejected and the database isn't checked either
    let sse: McpServer = serde_json::from_value(json!({
        "id":"remote", "name":"Remote", "server":{"type":"sse","url":"https://example.com/sse"}, "apps":{}
    }))
    .unwrap();
    state.db.save_mcp_server(&sse).unwrap();
    assert!(McpService::toggle_app(&state, "remote", AppType::Pi, true).is_err());
    assert!(!state.db.get_all_mcp_servers().unwrap()["remote"].apps.pi);
    assert!(read()["mcpServers"].get("remote").is_none());
}

/// Review of #7862: import → uncheck → check again (including undo after bulk disable: the
/// frontend toggles one by one) must not lose Pi's own settings such as timeout, toolExposure and
/// oauth
#[test]
fn pi_disable_then_enable_round_trip_keeps_pi_settings() {
    let _guard = test_mutex().lock().unwrap();
    reset_test_fs();
    let state = create_test_state().unwrap();
    let path = ensure_test_home().join(".pi/agent/mcp.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let pi_settings = json!({
        "timeout": 30000,
        "exposure": "direct",
        "toolExposure": {"delete_*": "hidden"},
        "oauth": {"clientName": "custom-client"}
    });
    let mut servers = serde_json::Map::new();
    for id in ["a", "b"] {
        let mut entry = pi_settings.clone();
        entry["command"] = json!("node");
        entry["args"] = json!([format!("{id}.js")]);
        servers.insert(id.into(), entry);
    }
    fs::write(&path, json!({"mcpServers": servers}).to_string()).unwrap();
    McpService::import_from_all_apps(&state).unwrap();
    let read = || -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
    };

    for id in ["a", "b"] {
        McpService::toggle_app(&state, id, AppType::Pi, false).unwrap();
    }
    for id in ["a", "b"] {
        McpService::toggle_app(&state, id, AppType::Pi, true).unwrap();
    }
    let written = read();
    for id in ["a", "b"] {
        let entry = &written["mcpServers"][id];
        assert_eq!(entry["enabled"], true, "{id}");
        assert_eq!(entry["args"], json!([format!("{id}.js")]), "{id}");
        for field in ["timeout", "exposure", "toolExposure", "oauth"] {
            assert_eq!(entry[field], pi_settings[field], "{id}.{field}");
        }
    }

    // Checking again after the entry was deleted in Pi: rebuild from the Pi fields saved at
    // import
    fs::write(&path, json!({"mcpServers": {}}).to_string()).unwrap();
    McpService::toggle_app(&state, "a", AppType::Pi, false).unwrap();
    McpService::toggle_app(&state, "a", AppType::Pi, true).unwrap();
    let rebuilt = &read()["mcpServers"]["a"];
    for field in ["timeout", "exposure", "toolExposure", "oauth"] {
        assert_eq!(rebuilt[field], pi_settings[field], "a.{field}");
    }
}

#[test]
fn pi_import_keeps_disabled_entries_unchecked() {
    let _guard = test_mutex().lock().unwrap();
    reset_test_fs();
    let state = create_test_state().unwrap();
    let path = ensure_test_home().join(".pi/agent/mcp.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        json!({"mcpServers":{
            "on":{"url":"https://example.com/mcp"},
            "off":{"command":"node","enabled":false,"exposure":"deferred"}
        }})
        .to_string(),
    )
    .unwrap();
    McpService::import_from_all_apps(&state).unwrap();
    let servers = state.db.get_all_mcp_servers().unwrap();
    assert!(servers["on"].apps.pi);
    assert_eq!(servers["on"].server["type"], "http");
    assert!(!servers["off"].apps.pi);
    assert_eq!(servers["off"].server["exposure"], "deferred");
}

#[test]
fn import_default_config_claude_persists_provider() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    let settings_path = get_claude_settings_path();
    if let Some(parent) = settings_path.parent() {
        fs::create_dir_all(parent).expect("create claude settings dir");
    }
    let settings = json!({
        "env": {
            "ANTHROPIC_AUTH_TOKEN": "test-key",
            "ANTHROPIC_BASE_URL": "https://api.test"
        }
    });
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).expect("serialize settings"),
    )
    .expect("seed claude settings.json");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::Claude);
    let state = create_test_state_with_config(&config).expect("create test state");

    import_default_config_test_hook(&state, AppType::Claude)
        .expect("import default config succeeds");

    // Verify in-memory state
    let providers = state
        .db
        .get_all_providers(AppType::Claude.as_str())
        .expect("get all providers");
    let current_id = state
        .db
        .get_current_provider(AppType::Claude.as_str())
        .expect("get current provider");
    assert_eq!(current_id.as_deref(), Some("default"));
    let default_provider = providers.get("default").expect("default provider");
    assert_eq!(
        default_provider.settings_config, settings,
        "default provider should capture live settings"
    );

    // Verify the data has been persisted to the database (v3.7.0+ uses SQLite rather than
    // config.json)
    let db_path = home.join(".cc-switch").join("cc-switch.db");
    assert!(
        db_path.exists(),
        "importing default config should persist to cc-switch.db"
    );
}

#[test]
fn import_default_config_grokbuild_seeds_official_alongside_default() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let _home = ensure_test_home();

    let config_path = get_grok_config_path();
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).expect("create grok config dir");
    }
    fs::write(
        &config_path,
        r#"[models]
default = "grok-4.5"

[model."grok-4.5"]
model = "grok-4.5"
base_url = "https://example.com/v1"
name = "Example"
api_key = "secret"
api_backend = "responses"
context_window = 500000
"#,
    )
    .expect("seed grok config.toml");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::GrokBuild);
    let state = create_test_state_with_config(&config).expect("create test state");

    import_default_config_test_hook(&state, AppType::GrokBuild)
        .expect("import default config succeeds");

    let providers = state
        .db
        .get_all_providers(AppType::GrokBuild.as_str())
        .expect("get all providers");
    assert!(
        providers.get("default").is_some(),
        "live imported as default"
    );

    // The first import of an existing config should also add the official entry (other apps rely
    // on the first-run seeding; the grokbuild seed came later than that flag, so it hangs off the
    // import action)
    let official = providers
        .get("grokbuild-official")
        .expect("official seed ensured alongside import");
    assert_eq!(official.category.as_deref(), Some("official"));

    // The active one is still the imported original config; the official entry is only an
    // alternative
    let current_id = state
        .db
        .get_current_provider(AppType::GrokBuild.as_str())
        .expect("get current provider");
    assert_eq!(current_id.as_deref(), Some("default"));
}

#[test]
fn import_default_config_grokbuild_official_live_imports_official_as_current() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let _home = ensure_test_home();

    // Live in official login state: no custom model tables (other content such as MCP is
    // allowed).
    // The correct import result = Grok Official becomes the current provider, not an error.
    let config_path = get_grok_config_path();
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).expect("create grok config dir");
    }
    fs::write(&config_path, "[mcp_servers.echo]\ncommand = \"echo\"\n")
        .expect("seed official-mode grok config.toml");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::GrokBuild);
    let state = create_test_state_with_config(&config).expect("create test state");

    let imported = import_default_config_test_hook(&state, AppType::GrokBuild)
        .expect("official-mode live imports as the official provider");
    assert!(imported, "official-mode import should report success");

    let providers = state
        .db
        .get_all_providers(AppType::GrokBuild.as_str())
        .expect("get all providers");
    let official = providers
        .get("grokbuild-official")
        .expect("official entry ensured by import");
    assert_eq!(official.category.as_deref(), Some("official"));
    assert!(
        providers.get("default").is_none(),
        "official-mode live must not be imported as a custom default"
    );

    let current_id = state
        .db
        .get_current_provider(AppType::GrokBuild.as_str())
        .expect("get current provider");
    assert_eq!(
        current_id.as_deref(),
        Some("grokbuild-official"),
        "official entry should become current to mirror the live state"
    );
}

#[test]
fn startup_import_grokbuild_official_live_does_not_resurrect_official() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let _home = ensure_test_home();

    // Startup auto-import goes through the service layer (the startup loop in lib.rs calls it
    // directly): an official-state live must error and produce no entries. The project-wide
    // convention is that startup auto-import only produces default and never official entries,
    // otherwise a deleted official entry would be revived on every restart.
    // A successful official-state import hangs only off the command layer of manual import.
    let config_path = get_grok_config_path();
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).expect("create grok config dir");
    }
    fs::write(&config_path, "").expect("seed empty official-mode grok config.toml");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::GrokBuild);
    let state = create_test_state_with_config(&config).expect("create test state");

    ProviderService::import_default_config(&state, AppType::GrokBuild)
        .expect_err("startup auto-import must not import official-mode live");

    let providers = state
        .db
        .get_all_providers(AppType::GrokBuild.as_str())
        .expect("get all providers");
    assert!(
        providers.is_empty(),
        "startup auto-import must not create any provider from official-mode live"
    );
}

#[test]
fn import_default_config_grokbuild_broken_custom_live_still_errors() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let _home = ensure_test_home();

    // Traces of customization but incomplete ([models] exists, [model.*] missing): a real error
    // must be reported; it must not be misjudged as official state and silently swallowed; the
    // official entry is still added by the ensure step before it in the command layer.
    let config_path = get_grok_config_path();
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).expect("create grok config dir");
    }
    fs::write(&config_path, "[models]\ndefault = \"grok-4.5\"\n")
        .expect("seed broken custom grok config.toml");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::GrokBuild);
    let state = create_test_state_with_config(&config).expect("create test state");

    import_default_config_test_hook(&state, AppType::GrokBuild)
        .expect_err("broken custom config should surface a validation error");

    let providers = state
        .db
        .get_all_providers(AppType::GrokBuild.as_str())
        .expect("get all providers");
    assert!(
        providers.get("grokbuild-official").is_some(),
        "official entry still appears via the pre-import ensure"
    );
    assert!(providers.get("default").is_none(), "nothing was imported");
    let current_id = state
        .db
        .get_current_provider(AppType::GrokBuild.as_str())
        .expect("get current provider");
    assert_ne!(
        current_id.as_deref(),
        Some("grokbuild-official"),
        "failed import must not silently activate the official entry"
    );
}

#[test]
fn import_default_config_without_live_file_returns_error() {
    use support::create_test_state;

    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let _home = ensure_test_home();

    let state = create_test_state().expect("create test state");

    let err = import_default_config_test_hook(&state, AppType::Claude)
        .expect_err("missing live file should error");
    match err {
        AppError::Localized { zh, .. } => assert!(
            zh.contains("Claude Code 配置文件不存在"),
            "unexpected error message: {zh}"
        ),
        AppError::Message(msg) => assert!(
            msg.contains("Claude Code 配置文件不存在"),
            "unexpected error message: {msg}"
        ),
        other => panic!("unexpected error variant: {other:?}"),
    }

    // Uses the database architecture, no longer checking config.json
    // A failed import should not write any provider into the database
    let providers = state
        .db
        .get_all_providers(AppType::Claude.as_str())
        .expect("get all providers");
    assert!(
        providers.is_empty(),
        "failed import should not create any providers in database"
    );
}

#[test]
fn import_mcp_from_claude_creates_config_and_enables_servers() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    let mcp_path = get_claude_mcp_path();
    let claude_json = json!({
        "mcpServers": {
            "echo": {
                "type": "stdio",
                "command": "echo"
            }
        }
    });
    fs::write(
        &mcp_path,
        serde_json::to_string_pretty(&claude_json).expect("serialize claude mcp"),
    )
    .expect("seed ~/.claude.json");

    let config = MultiAppConfig::default();
    let state = create_test_state_with_config(&config).expect("create test state");

    let changed = McpService::import_from_claude(&state).expect("import mcp from claude succeeds");
    assert!(
        changed > 0,
        "import should report inserted or normalized entries"
    );

    let servers = state.db.get_all_mcp_servers().expect("get all mcp servers");
    let entry = servers
        .get("echo")
        .expect("server imported into unified structure");
    assert!(
        entry.apps.claude,
        "imported server should have Claude app enabled"
    );

    // Verify the data has been persisted to the database
    let db_path = home.join(".cc-switch").join("cc-switch.db");
    assert!(
        db_path.exists(),
        "state.save should persist to cc-switch.db when changes detected"
    );
}

#[test]
fn import_mcp_from_codex_does_not_rewrite_codex_config() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    let config_path = codex_dir.join("config.toml");
    let original = r#"# keep user formatting intact
model = "gpt-5"

[mcp.servers.legacy]
type = "stdio"
command = "echo"

[mcp_servers.echo]
type = "stdio"
command = "echo"
"#;
    fs::write(&config_path, original).expect("seed codex config");

    let state = create_test_state().expect("create test state");
    let changed = McpService::import_from_codex(&state).expect("import from codex");
    assert!(changed > 0, "should import servers from Codex config");

    let after = fs::read_to_string(&config_path).expect("read codex config");
    assert_eq!(
        after, original,
        "importing from Codex should not rewrite ~/.codex/config.toml"
    );
}

#[test]
fn import_mcp_from_codex_infers_http_from_url_without_type() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    // Codex's [mcp_servers.*] has no `type`: an HTTP server carries only `url`.
    fs::write(
        codex_dir.join("config.toml"),
        "[mcp_servers.remote]\nurl = \"https://mcp.example.com/mcp\"\n\n\
         [mcp_servers.remote.http_headers]\nAuthorization = \"Bearer x\"\n",
    )
    .expect("seed codex config");

    let state = create_test_state().expect("create test state");
    let changed = McpService::import_from_codex(&state).expect("import from codex");
    assert!(changed > 0, "should import the url-only server");

    let servers = state.db.get_all_mcp_servers().expect("get all mcp servers");
    let entry = servers.get("remote").expect("url-only server imported");
    assert_eq!(
        entry.server.get("type").and_then(|v| v.as_str()),
        Some("http"),
        "url-only Codex server must import as http, not stdio"
    );
    assert_eq!(
        entry.server.get("url").and_then(|v| v.as_str()),
        Some("https://mcp.example.com/mcp"),
        "url must be preserved"
    );
    assert_eq!(
        entry
            .server
            .get("headers")
            .and_then(|v| v.get("Authorization"))
            .and_then(|v| v.as_str()),
        Some("Bearer x"),
        "http_headers must map to headers"
    );
}

#[test]
fn import_mcp_from_claude_does_not_sync_existing_codex_enabled_server() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    let codex_config_path = codex_dir.join("config.toml");
    let codex_original = r#"[mcp.servers.keep_me]
type = "stdio"
command = "echo"
"#;
    fs::write(&codex_config_path, codex_original).expect("seed codex config");

    let claude_json = json!({
        "mcpServers": {
            "shared": {
                "type": "stdio",
                "command": "echo"
            }
        }
    });
    fs::write(
        get_claude_mcp_path(),
        serde_json::to_string_pretty(&claude_json).expect("serialize claude mcp"),
    )
    .expect("seed claude mcp");

    let state = create_test_state().expect("create test state");
    state
        .db
        .save_mcp_server(&McpServer {
            id: "shared".to_string(),
            name: "shared".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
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
        })
        .expect("seed existing mcp server");

    let changed = McpService::import_from_claude(&state).expect("import from claude");
    assert_eq!(changed, 0, "existing server should not count as new");

    let after = fs::read_to_string(&codex_config_path).expect("read codex config");
    assert_eq!(
        after, codex_original,
        "importing from Claude should not sync an existing Codex-enabled server"
    );

    let servers = state.db.get_all_mcp_servers().expect("get all mcp servers");
    let shared = servers.get("shared").expect("shared server exists");
    assert!(
        shared.apps.claude,
        "import should enable Claude in database"
    );
    assert!(shared.apps.codex, "existing Codex flag should be preserved");
}

#[test]
fn import_mcp_from_claude_invalid_json_preserves_state() {
    use support::create_test_state;

    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let _home = ensure_test_home();

    let mcp_path = get_claude_mcp_path();
    fs::write(&mcp_path, "{\"mcpServers\":") // Incomplete JSON
        .expect("seed invalid ~/.claude.json");

    let state = create_test_state().expect("create test state");

    let err =
        McpService::import_from_claude(&state).expect_err("invalid json should bubble up error");
    match err {
        AppError::McpValidation(msg) => assert!(
            msg.contains("解析 ~/.claude.json 失败"),
            "unexpected error message: {msg}"
        ),
        other => panic!("unexpected error variant: {other:?}"),
    }

    // Uses the database architecture, check the MCP server wasn't written
    let servers = state.db.get_all_mcp_servers().expect("get all mcp servers");
    assert!(
        servers.is_empty(),
        "failed import should not persist any MCP servers to database"
    );
}

/// "Import from apps" is best-effort: a bad config file for one app doesn't block importing from
/// the others, but failures must be aggregated and reported. The historical implementation
/// swallowed errors per app with `unwrap_or(0)`, so a bad config.toml only showed up as "0
/// imported successfully" and users had no way of knowing what went wrong.
#[test]
fn import_from_all_apps_reports_broken_app_but_imports_the_rest() {
    use support::create_test_state;

    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    // A good ~/.claude.json: should import normally
    let claude_json = json!({
        "mcpServers": {
            "alpha": { "type": "stdio", "command": "echo" }
        }
    });
    fs::write(
        get_claude_mcp_path(),
        serde_json::to_string_pretty(&claude_json).expect("serialize claude mcp"),
    )
    .expect("seed ~/.claude.json");

    // A bad ~/.codex/config.toml: parsing is bound to fail
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    fs::write(codex_dir.join("config.toml"), "not = = valid toml")
        .expect("seed broken codex config");

    let state = create_test_state().expect("create test state");

    let err = McpService::import_from_all_apps(&state)
        .expect_err("broken codex config must surface, not be swallowed as zero imports");
    let message = err.to_string();
    assert!(
        message.contains("codex"),
        "aggregated error should name the failing app, got: {message}"
    );

    // Codex's failure doesn't block Claude: alpha should be in the database with Claude enabled
    let servers = state.db.get_all_mcp_servers().expect("get all mcp servers");
    let entry = servers
        .get("alpha")
        .expect("claude server imported despite codex failure");
    assert!(
        entry.apps.claude,
        "imported server should have Claude app enabled"
    );
}

#[test]
fn set_mcp_enabled_for_codex_writes_live_config() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    // Create the Codex config directory and files
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    fs::write(
        codex_dir.join("auth.json"),
        r#"{"OPENAI_API_KEY":"test-key"}"#,
    )
    .expect("create auth.json");
    fs::write(codex_dir.join("config.toml"), "").expect("create empty config.toml");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::Codex);

    // v3.7.0: use the unified structure
    config.mcp.servers = Some(HashMap::new());
    config.mcp.servers.as_mut().unwrap().insert(
        "codex-server".into(),
        McpServer {
            id: "codex-server".to_string(),
            name: "Codex Server".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
            apps: McpApps {
                claude: false,
                codex: false, // Initially not enabled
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

    let state = create_test_state_with_config(&config).expect("create test state");

    // v3.7.0: use toggle_app instead of set_enabled
    McpService::toggle_app(&state, "codex-server", AppType::Codex, true)
        .expect("toggle_app should succeed");

    let servers = state.db.get_all_mcp_servers().expect("get all mcp servers");
    let entry = servers.get("codex-server").expect("codex server exists");
    assert!(
        entry.apps.codex,
        "server should have Codex app enabled after toggle"
    );

    let toml_path = cc_switch_lib::get_codex_config_path();
    assert!(
        toml_path.exists(),
        "enabling server should trigger sync to ~/.codex/config.toml"
    );
    let toml_text = fs::read_to_string(&toml_path).expect("read codex config");
    assert!(
        toml_text.contains("codex-server"),
        "codex config should include the enabled server definition"
    );
}

#[test]
fn enabling_codex_mcp_skips_when_codex_dir_missing() {
    use support::create_test_state;

    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    // Make sure the Codex config directory doesn't exist (simulating "Codex CLI not installed /
    // never run")
    assert!(
        !home.join(".codex").exists(),
        "~/.codex should not exist in fresh test environment"
    );

    let state = create_test_state().expect("create test state");

    // First insert an MCP server not enabled for Codex (to avoid upsert triggering a sync)
    McpService::upsert_server(
        &state,
        McpServer {
            id: "codex-server".to_string(),
            name: "Codex Server".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
            apps: McpApps {
                claude: false,
                codex: false,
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
    )
    .expect("insert server without syncing");

    // Enable Codex: when the directory is missing the write should be skipped
    // (~/.codex/config.toml is not created)
    McpService::toggle_app(&state, "codex-server", AppType::Codex, true)
        .expect("toggle codex should succeed even when ~/.codex is missing");

    assert!(
        !home.join(".codex").exists(),
        "~/.codex should still not exist after skipped sync"
    );
}

#[test]
fn upsert_mcp_server_disabling_app_removes_from_claude_live_config() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    // Simulate Claude installed / initialized: the ~/.claude directory exists
    fs::create_dir_all(home.join(".claude")).expect("create ~/.claude dir");

    // First create an MCP server enabled for Claude
    let state = support::create_test_state().expect("create test state");
    McpService::upsert_server(
        &state,
        McpServer {
            id: "echo".to_string(),
            name: "echo".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
            apps: McpApps {
                claude: true,
                codex: false,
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
    )
    .expect("upsert should sync to Claude live config");

    // Confirm it has been written to ~/.claude.json
    let mcp_path = get_claude_mcp_path();
    let text = fs::read_to_string(&mcp_path).expect("read ~/.claude.json");
    let v: serde_json::Value = serde_json::from_str(&text).expect("parse ~/.claude.json");
    assert!(
        v.pointer("/mcpServers/echo").is_some(),
        "echo should exist in Claude live config after enabling"
    );

    // Upsert again: uncheck Claude (apps.claude=false); it should be removed from the Claude live
    // config
    McpService::upsert_server(
        &state,
        McpServer {
            id: "echo".to_string(),
            name: "echo".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
            apps: McpApps {
                claude: false,
                codex: false,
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
    )
    .expect("upsert disabling app should remove from Claude live config");

    let text = fs::read_to_string(&mcp_path).expect("read ~/.claude.json after disable");
    let v: serde_json::Value = serde_json::from_str(&text).expect("parse ~/.claude.json");
    assert!(
        v.pointer("/mcpServers/echo").is_none(),
        "echo should be removed from Claude live config after disabling"
    );
}

#[test]
fn projecting_an_app_continues_past_a_server_that_cannot_be_written() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();
    fs::create_dir_all(home.join(".claude")).expect("create ~/.claude dir");
    let mcp_path = get_claude_mcp_path();
    fs::write(
        &mcp_path,
        json!({"mcpServers": {"c-off": {"type": "stdio", "command": "old"}}}).to_string(),
    )
    .expect("seed ~/.claude.json");

    let state = support::create_test_state().expect("create test state");
    // Store directly in the database, bypassing panel validation: rows whose spec isn't an object
    // may come from cloud sync or old data.
    for (id, server, claude) in [
        ("a-broken", json!("not an object"), true),
        ("b-good", json!({"type": "stdio", "command": "echo"}), true),
        ("c-off", json!({"type": "stdio", "command": "old"}), false),
    ] {
        let server: McpServer = serde_json::from_value(json!({
            "id": id, "name": id, "server": server, "apps": {"claude": claude}
        }))
        .expect("build server");
        state.db.save_mcp_server(&server).expect("save server");
    }

    let err = McpService::sync_enabled_for_app(&state, &AppType::Claude)
        .expect_err("the broken server must still be reported");
    assert!(
        err.to_string().contains("a-broken"),
        "error should name the failed server: {err}"
    );

    let text = fs::read_to_string(&mcp_path).expect("read ~/.claude.json");
    let v: serde_json::Value = serde_json::from_str(&text).expect("parse ~/.claude.json");
    assert!(
        v.pointer("/mcpServers/b-good").is_some(),
        "servers after the failed one must still be written"
    );
    assert!(
        v.pointer("/mcpServers/c-off").is_none(),
        "disabled servers after the failed one must still be removed"
    );
    assert!(v.pointer("/mcpServers/a-broken").is_none());
}

#[test]
fn import_mcp_from_multiple_apps_merges_enabled_flags() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    // 1) Claude: ~/.claude.json
    let mcp_path = get_claude_mcp_path();
    let claude_json = json!({
        "mcpServers": {
            "shared": {
                "type": "stdio",
                "command": "echo"
            }
        }
    });
    fs::write(
        &mcp_path,
        serde_json::to_string_pretty(&claude_json).expect("serialize claude mcp"),
    )
    .expect("seed ~/.claude.json");

    // 2) Codex: ~/.codex/config.toml
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    fs::write(
        codex_dir.join("config.toml"),
        r#"[mcp_servers.shared]
type = "stdio"
command = "echo"
"#,
    )
    .expect("seed ~/.codex/config.toml");

    let state = support::create_test_state().expect("create test state");

    McpService::import_from_claude(&state).expect("import from claude");
    McpService::import_from_codex(&state).expect("import from codex");

    let servers = state.db.get_all_mcp_servers().expect("get all mcp servers");
    let entry = servers.get("shared").expect("shared server exists");
    assert!(entry.apps.claude, "shared should enable Claude");
    assert!(entry.apps.codex, "shared should enable Codex");
}

#[test]
fn import_mcp_from_gemini_sse_url_only_is_valid() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    // Gemini MCP lives in ~/.gemini/settings.json
    let gemini_dir = home.join(".gemini");
    fs::create_dir_all(&gemini_dir).expect("create gemini dir");
    let settings_path = gemini_dir.join("settings.json");

    // Gemini SSE: contains only url (Gemini doesn't use the type field)
    let gemini_settings = json!({
        "mcpServers": {
            "sse-server": {
                "url": "https://example.com/sse"
            }
        }
    });
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&gemini_settings).expect("serialize gemini settings"),
    )
    .expect("seed ~/.gemini/settings.json");

    let state = support::create_test_state().expect("create test state");
    let changed = McpService::import_from_gemini(&state).expect("import from gemini");
    assert!(changed > 0, "should import at least 1 server");

    let servers = state.db.get_all_mcp_servers().expect("get all mcp servers");
    let entry = servers.get("sse-server").expect("sse-server exists");
    assert!(entry.apps.gemini, "imported server should enable Gemini");
    assert_eq!(
        entry.server.get("type").and_then(|v| v.as_str()),
        Some("sse"),
        "Gemini url-only server should be normalized to type=sse in unified structure"
    );
}

#[test]
fn enabling_gemini_mcp_skips_when_gemini_dir_missing() {
    use support::create_test_state;

    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    // Make sure the Gemini config directory doesn't exist (simulating "Gemini CLI not installed /
    // never run")
    assert!(
        !home.join(".gemini").exists(),
        "~/.gemini should not exist in fresh test environment"
    );

    let state = create_test_state().expect("create test state");

    // First insert an MCP server not enabled for Gemini (to avoid upsert triggering a sync)
    McpService::upsert_server(
        &state,
        McpServer {
            id: "gemini-server".to_string(),
            name: "Gemini Server".to_string(),
            server: json!({
                "type": "sse",
                "url": "https://example.com/sse"
            }),
            apps: McpApps {
                claude: false,
                codex: false,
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
    )
    .expect("insert server without syncing");

    // Enable Gemini: when the directory is missing the write should be skipped
    // (~/.gemini/settings.json is not created)
    McpService::toggle_app(&state, "gemini-server", AppType::Gemini, true)
        .expect("toggle gemini should succeed even when ~/.gemini is missing");

    assert!(
        !home.join(".gemini").exists(),
        "~/.gemini should still not exist after skipped sync"
    );
}

#[test]
fn enabling_claude_mcp_skips_when_claude_config_absent() {
    use support::create_test_state;

    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    // Make sure none of the Claude directories / files exist (simulating "Claude not installed /
    // never run")
    assert!(
        !home.join(".claude").exists(),
        "~/.claude should not exist in fresh test environment"
    );
    assert!(
        !home.join(".claude.json").exists(),
        "~/.claude.json should not exist in fresh test environment"
    );

    let state = create_test_state().expect("create test state");

    // First insert an MCP server not enabled for Claude (to avoid upsert triggering a sync)
    McpService::upsert_server(
        &state,
        McpServer {
            id: "claude-server".to_string(),
            name: "Claude Server".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
            apps: McpApps {
                claude: false,
                codex: false,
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
    )
    .expect("insert server without syncing");

    // Enable Claude: when the config is missing the write should be skipped (~/.claude.json is
    // not created)
    McpService::toggle_app(&state, "claude-server", AppType::Claude, true)
        .expect("toggle claude should succeed even when ~/.claude is missing");

    assert!(
        !home.join(".claude.json").exists(),
        "~/.claude.json should still not exist after skipped sync"
    );
}

#[test]
fn explicit_default_claude_dir_keeps_default_split_mcp_path() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();
    let claude_dir = home.join(".claude");
    fs::create_dir_all(&claude_dir).expect("create explicit default claude dir");

    update_settings(AppSettings {
        claude_config_dir: Some(claude_dir.to_string_lossy().to_string()),
        ..AppSettings::default()
    })
    .expect("set explicit default claude config dir");

    assert_eq!(
        get_claude_mcp_path(),
        home.join(".claude.json"),
        "explicit default Claude dir should keep Claude Code's split MCP path"
    );

    let state = create_test_state().expect("create test state");
    McpService::upsert_server(
        &state,
        McpServer {
            id: "claude-default".to_string(),
            name: "Claude Default".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
            apps: McpApps {
                claude: true,
                codex: false,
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
    )
    .expect("sync default Claude MCP");

    assert!(
        home.join(".claude.json").exists(),
        "default split MCP file should be written at home/.claude.json"
    );
    assert!(
        !claude_dir.join(".claude.json").exists(),
        "explicit default dir should not use nested .claude/.claude.json"
    );
}

#[test]
fn custom_claude_dir_writes_mcp_inside_config_dir() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();
    let custom_dir = home.join("profiles").join(".claude");
    fs::create_dir_all(&custom_dir).expect("create custom claude dir");

    update_settings(AppSettings {
        claude_config_dir: Some(custom_dir.to_string_lossy().to_string()),
        ..AppSettings::default()
    })
    .expect("set custom claude config dir");

    let expected_mcp_path = custom_dir.join(".claude.json");
    assert_eq!(
        get_claude_mcp_path(),
        expected_mcp_path,
        "custom Claude dir should keep MCP state inside the config dir"
    );

    let state = create_test_state().expect("create test state");
    McpService::upsert_server(
        &state,
        McpServer {
            id: "claude-custom".to_string(),
            name: "Claude Custom".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
            apps: McpApps {
                claude: true,
                codex: false,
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
    )
    .expect("sync custom Claude MCP");

    assert!(
        expected_mcp_path.exists(),
        "custom Claude MCP file should be written inside custom dir"
    );
    assert!(
        !home.join("profiles").join(".claude.json").exists(),
        "custom Claude dir should not write sibling .claude.json"
    );
}

#[test]
fn custom_claude_dir_sync_does_not_copy_default_profile() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();
    let home_mcp_path = home.join(".claude.json");
    let default_profile = json!({
        "hasCompletedOnboarding": true,
        "projects": {
            "/home-project": {
                "hasTrustDialogAccepted": true
            }
        },
        "mcpServers": {
            "home-only": {
                "type": "stdio",
                "command": "home-command"
            }
        },
        "profileSentinel": "home-profile"
    });
    let default_profile_text =
        serde_json::to_string_pretty(&default_profile).expect("serialize default profile");
    fs::write(&home_mcp_path, &default_profile_text).expect("seed default Claude profile");

    let custom_dir = home.join("profiles").join("work").join(".claude");
    fs::create_dir_all(&custom_dir).expect("create custom claude dir");
    update_settings(AppSettings {
        claude_config_dir: Some(custom_dir.to_string_lossy().to_string()),
        ..AppSettings::default()
    })
    .expect("set custom claude config dir");

    let expected_mcp_path = custom_dir.join(".claude.json");
    assert_eq!(
        get_claude_mcp_path(),
        expected_mcp_path,
        "custom Claude dir should use nested .claude.json"
    );
    assert!(
        !expected_mcp_path.exists(),
        "custom profile should start without a live MCP file"
    );

    let state = create_test_state().expect("create test state");
    McpService::upsert_server(
        &state,
        McpServer {
            id: "custom-only".to_string(),
            name: "Custom Only".to_string(),
            server: json!({
                "type": "stdio",
                "command": "custom-command"
            }),
            apps: McpApps {
                claude: true,
                codex: false,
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
    )
    .expect("sync custom Claude MCP");

    let text = fs::read_to_string(&expected_mcp_path).expect("read custom Claude MCP");
    let value: serde_json::Value = serde_json::from_str(&text).expect("parse custom Claude MCP");
    let servers = value
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .expect("custom profile should contain mcpServers");
    assert!(
        servers.contains_key("custom-only"),
        "custom profile should contain DB-managed Claude server"
    );
    assert!(
        !servers.contains_key("home-only"),
        "custom profile should not inherit default profile MCP servers"
    );
    assert!(
        value.get("hasCompletedOnboarding").is_none(),
        "custom profile should not inherit onboarding state"
    );
    assert!(
        value.get("projects").is_none(),
        "custom profile should not inherit project trust state"
    );
    assert!(
        value.get("profileSentinel").is_none(),
        "custom profile should not inherit unrelated default profile fields"
    );
    assert_eq!(
        fs::read_to_string(&home_mcp_path).expect("reread default Claude profile"),
        default_profile_text,
        "default Claude profile should remain unchanged"
    );
}

#[test]
fn custom_claude_dir_read_only_mcp_queries_do_not_create_profile() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();
    let home_mcp_path = home.join(".claude.json");
    fs::write(
        &home_mcp_path,
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "home-only": {
                    "type": "stdio",
                    "command": "home-command"
                }
            },
            "profileSentinel": "home-profile"
        }))
        .expect("serialize default profile"),
    )
    .expect("seed default Claude profile");

    let custom_dir = home.join("profiles").join("work").join(".claude");
    fs::create_dir_all(&custom_dir).expect("create custom claude dir");
    update_settings(AppSettings {
        claude_config_dir: Some(custom_dir.to_string_lossy().to_string()),
        ..AppSettings::default()
    })
    .expect("set custom claude config dir");

    let expected_mcp_path = custom_dir.join(".claude.json");
    assert!(
        !expected_mcp_path.exists(),
        "custom profile should start without a live MCP file"
    );

    let status =
        futures::executor::block_on(get_claude_mcp_status()).expect("get Claude MCP status");
    assert_eq!(
        status.user_config_path,
        expected_mcp_path.to_string_lossy(),
        "status should report the custom profile MCP path"
    );
    assert!(
        !status.user_config_exists,
        "status should report missing custom profile MCP file"
    );
    let text =
        futures::executor::block_on(read_claude_mcp_config()).expect("read Claude MCP config");
    assert_eq!(text, None, "missing custom profile should read as None");
    assert!(
        !expected_mcp_path.exists(),
        "read-only MCP queries should not copy or create the custom profile"
    );
}

#[test]
fn sync_all_enabled_removes_known_disabled_but_preserves_unknown_live_entries() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let _home = ensure_test_home();

    let mcp_path = get_claude_mcp_path();
    fs::write(
        &mcp_path,
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "managed-disabled": {
                    "type": "stdio",
                    "command": "echo"
                },
                "external-only": {
                    "type": "stdio",
                    "command": "external"
                }
            }
        }))
        .expect("serialize claude mcp"),
    )
    .expect("seed claude mcp");

    let state = create_test_state().expect("create test state");

    state
        .db
        .save_mcp_server(&McpServer {
            id: "managed-disabled".to_string(),
            name: "Managed Disabled".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo"
            }),
            apps: McpApps {
                claude: false,
                codex: false,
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
        })
        .expect("save disabled server");
    state
        .db
        .save_mcp_server(&McpServer {
            id: "managed-enabled".to_string(),
            name: "Managed Enabled".to_string(),
            server: json!({
                "type": "stdio",
                "command": "managed"
            }),
            apps: McpApps {
                claude: true,
                codex: false,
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
        })
        .expect("save enabled server");

    McpService::sync_all_enabled(&state).expect("reconcile mcp");

    let text = fs::read_to_string(&mcp_path).expect("read claude mcp");
    let value: serde_json::Value = serde_json::from_str(&text).expect("parse claude mcp");
    let servers = value
        .get("mcpServers")
        .and_then(|entry| entry.as_object())
        .expect("mcpServers object");

    assert!(
        !servers.contains_key("managed-disabled"),
        "DB-known disabled server should be removed from live config"
    );
    assert!(
        servers.contains_key("managed-enabled"),
        "DB-known enabled server should be present in live config"
    );
    assert!(
        servers.contains_key("external-only"),
        "live entries unknown to DB should be preserved"
    );
}

#[test]
fn resync_targets_default_to_managed_apps_and_reject_unsupported() {
    let all = McpService::resync_targets(None).expect("default targets");
    assert_eq!(
        all.iter().map(|app| app.as_str()).collect::<Vec<_>>(),
        vec![
            "claude",
            "codex",
            "gemini",
            "grokbuild",
            "opencode",
            "hermes",
            "pi",
            "mcode"
        ]
    );
    assert_eq!(McpService::resync_targets(Some(&[])).unwrap(), all);

    let only_codex =
        McpService::resync_targets(Some(&["codex".to_string(), "codex".to_string()])).unwrap();
    assert_eq!(only_codex, vec![AppType::Codex]);

    assert_eq!(
        McpService::resync_targets(Some(&["pi".to_string()])).unwrap(),
        vec![AppType::Pi]
    );
    assert!(McpService::resync_targets(Some(&["openclaw".to_string()])).is_err());
    assert!(McpService::resync_targets(Some(&["not-an-app".to_string()])).is_err());
}

/// "重新同步到各应用" (resync to all apps) reports per app: a broken Codex config only makes Codex fail,
/// leaving its file alone, while Claude is written according to the switches in the database as
/// usual.
#[test]
fn resync_app_reports_each_app_and_leaves_broken_config_untouched() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    let home = ensure_test_home();

    fs::write(get_claude_mcp_path(), "{}").expect("seed ~/.claude.json");
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    let broken = "not = = valid toml";
    fs::write(codex_dir.join("config.toml"), broken).expect("seed broken codex config");

    let state = create_test_state().expect("create test state");
    let server: McpServer = serde_json::from_value(json!({
        "id": "fetch", "name": "fetch",
        "server": {"type": "stdio", "command": "uvx", "args": ["mcp-server-fetch"]},
        "apps": {"claude": true, "codex": true}
    }))
    .unwrap();
    state.db.save_mcp_server(&server).unwrap();

    let claude = McpService::resync_app(&state, &AppType::Claude);
    assert!(claude.ok, "claude should sync: {claude:?}");
    assert_eq!(claude.app, "claude");
    assert!(claude.error.is_none());
    let claude_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(get_claude_mcp_path()).unwrap()).unwrap();
    assert_eq!(claude_json["mcpServers"]["fetch"]["command"], "uvx");

    let codex = McpService::resync_app(&state, &AppType::Codex);
    assert!(!codex.ok);
    assert_eq!(codex.app, "codex");
    assert!(codex.error.as_deref().is_some_and(|e| !e.is_empty()));
    assert_eq!(
        fs::read_to_string(codex_dir.join("config.toml")).unwrap(),
        broken,
        "a config that failed to parse must not be rewritten"
    );

    let serialized = serde_json::to_value(&claude).unwrap();
    assert_eq!(serialized, json!({"app": "claude", "ok": true}));
}

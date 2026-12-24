//! (1) Which files are in the client directories after a switch, and the permission bits of each.
//!
//! The refactor replaces the code that writes live. Files containing credentials now go through
//! `atomic_write_private` (0600 on Unix); if a change of approach ever regresses to a plain write,
//! the key becomes readable to other users on the same machine. Writing extra or missing files
//! (backups, state files, model catalogs) also shows up here.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde_json::json;

use cc_switch_lib::{AppType, ProviderService};

use crate::support::{create_test_state, reset_test_fs, test_mutex};
use crate::util::{assert_golden, home, official, provider, seed_providers, write_home_file};

const CLIENT_ROOTS: &[&str] = &[".claude", ".claude.json", ".codex", ".gemini", ".grok"];

fn inventory() -> String {
    let home = home();
    let mut lines = Vec::new();
    for root in CLIENT_ROOTS {
        collect(&home, &home.join(root), &mut lines);
    }
    lines.sort();
    lines.join("\n") + "\n"
}

fn collect(home: &Path, path: &Path, lines: &mut Vec<String>) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).expect("read dir") {
            collect(home, &entry.expect("dir entry").path(), lines);
        }
        return;
    }
    let rel = path
        .strip_prefix(home)
        .expect("under home")
        .to_string_lossy();
    lines.push(format!("{rel} {:o}", meta.permissions().mode() & 0o777));
}

fn seed_all_providers(state: &cc_switch_lib::AppState) {
    seed_providers(
        state,
        &AppType::Claude,
        &[
            provider(
                "relay",
                json!({ "env": {
                    "ANTHROPIC_BASE_URL": "https://relay.example",
                    "ANTHROPIC_AUTH_TOKEN": "sk-relay"
                } }),
                None,
            ),
            official("claude-official", json!({ "env": {} })),
        ],
        "claude-official",
    );
    seed_providers(
        state,
        &AppType::Codex,
        &[
            provider(
                "relay",
                json!({
                    "auth": { "OPENAI_API_KEY": "sk-relay" },
                    "config": "model_provider = \"custom\"\nmodel = \"relay-model\"\n\n[model_providers.custom]\nname = \"custom\"\nbase_url = \"https://relay.example/v1\"\nwire_api = \"responses\"\n",
                    "modelCatalog": { "models": [{ "model": "relay-model" }] }
                }),
                None,
            ),
            official(
                "codex-official",
                json!({
                    "auth": { "OPENAI_API_KEY": "sk-official" },
                    "config": ""
                }),
            ),
        ],
        "codex-official",
    );
    seed_providers(
        state,
        &AppType::Gemini,
        &[
            provider(
                "relay",
                json!({
                    "env": {
                        "GEMINI_API_KEY": "g-relay",
                        "GOOGLE_GEMINI_BASE_URL": "https://relay.example"
                    },
                    "config": {}
                }),
                None,
            ),
            official("gemini-official", json!({ "env": {}, "config": {} })),
        ],
        "gemini-official",
    );
    seed_providers(
        state,
        &AppType::GrokBuild,
        &[provider(
            "relay",
            json!({ "config": "[models]\ndefault = \"grok-4.5\"\n\n[model.\"grok-4.5\"]\nmodel = \"grok-4.5\"\nbase_url = \"https://relay.example/v1\"\nname = \"Relay\"\napi_key = \"xai-relay\"\napi_backend = \"responses\"\ncontext_window = 500000\n" }),
            None,
        )],
        "relay",
    );
}

/// Official Codex (with a key; auth.json is written as a whole by it), then switch all four apps
/// to third parties.
fn switch_everything(state: &cc_switch_lib::AppState) -> (String, String) {
    ProviderService::switch(state, AppType::Codex, "codex-official").expect("codex official");
    let after_official = inventory();
    for app in [
        AppType::Claude,
        AppType::Codex,
        AppType::Gemini,
        AppType::GrokBuild,
    ] {
        ProviderService::switch(state, app, "relay").expect("switch to relay");
    }
    (after_official, inventory())
}

/// Permission bits when the client directory already exists (the user has installed these tools)
/// and the files are newly created by CC Switch.
#[test]
fn switch_creates_expected_files_and_modes() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    for dir in [".claude", ".codex", ".gemini", ".grok"] {
        std::fs::create_dir_all(home().join(dir)).expect("create client dir");
    }
    let state = create_test_state().expect("create test state");
    seed_all_providers(&state);

    let (after_official, after_third_party) = switch_everything(&state);

    assert_golden("modes/fresh-after-codex-official.txt", &after_official);
    assert_golden("modes/fresh-after-third-party.txt", &after_third_party);
}

/// When an existing file is 0600, it is still 0600 after switching (a replacing write must not
/// loosen permissions).
#[test]
fn switch_keeps_private_modes_of_existing_files() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    for (path, content) in [
        (".claude/settings.json", "{}"),
        (".codex/config.toml", ""),
        (".codex/auth.json", "{}"),
        (".gemini/settings.json", "{}"),
        (".gemini/.env", ""),
        (".grok/config.toml", ""),
    ] {
        let path = write_home_file(path, content);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    }
    let state = create_test_state().expect("create test state");
    seed_all_providers(&state);

    let (after_official, after_third_party) = switch_everything(&state);

    for inventory in [after_official, after_third_party] {
        for line in inventory.lines() {
            if line.ends_with("cc-switch-model-catalog.json 644") {
                continue; // A model catalog CC Switch creates itself, not a preset file
            }
            assert!(
                line.ends_with(" 600"),
                "a private file was loosened: {line}\n{inventory}"
            );
        }
    }
}

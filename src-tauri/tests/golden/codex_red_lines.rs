//! (2) Red lines for Codex direct switching.
//!
//! These red lines were first written against the old whole-file-write implementation and still
//! pass after Codex was changed to replace only key fields: they lock down results, not
//! mechanisms. The assertions are written as properties such as "Codex 0.149 can load it", "the
//! official login is never carried to a third-party address" and "a rejected switch has no side
//! effects", and do not assert what a table's id is or which branch normalization took.
//!
//! Red line index (CX number; "existing" refers to black-box tests already in
//! `tests/provider_service.rs` and elsewhere, "in crate" refers to tests that go through public
//! service entry points but depend on in-crate test hooks and so stay in src):
//!
//! | CX | Red line | Where it is locked |
//! |---|---|---|
//! | 01 | Third-party keys land only in the active route table: not in auth.json, not at top level | this file |
//! | 02 | Clearing a login always deletes auth.json and never writes `{}` (Codex treats `{}` as ChatGPT mode without a token and errors on startup) | this file; existing `..._default_removes_auth_json_when_preservation_off` |
//! | 03 | With the preserve-login switch on, switching third parties doesn't touch the bytes of auth.json | this file |
//! | 04 | Don't inject a key when the route table already declares its own auth (env_key / auth / Authorization header) | this file |
//! | 05 | `requires_openai_auth = true` doesn't prevent key injection (otherwise Codex falls back to reading the official OAuth and sends it to the third party) | this file |
//! | 06 | Refuse to switch to a config that carries a key with nowhere to put it, or has no key yet would fall back to the official login | this file; existing `..._rejects_keyless_official_auth_fallback`, `..._rejects_empty_third_party_config` |
//! | 07 | A rejected switch has no side effects: live bytes and mtime, the current provider and the rejected card's row are all unchanged | this file |
//! | 08 | A card with only model / MCP and no route is allowed when the preserve switch is on (a deliberately kept boundary) | existing `provider_service_switch_codex_updates_live_and_config` |
//! | 09 | The old `openai_base_url` reroute shape doesn't go into live: the key goes into a non-reserved route table and no `openai_base_url` stays at top level | this file; three existing `..._normalizes_legacy_reroute_config` |
//! | 10 | Normalization doesn't overwrite the user's own table of the same name | this file |
//! | 11 | The inline `model_providers = { … }` form: the key lands in the inline table | this file |
//! | 12 | Reserved ids are case-exact: `OpenAI` and `oss` are legal custom ids; no reserved tables such as `[model_providers.openai]` are produced | this file |
//! | 13 | Existing reserved tables (`[model_providers.openai]` etc.) don't go into live; with a key, the route lands in a non-reserved table | this file |
//! | 14 | `requires_openai_auth` in direct mode: switch off → false in the active keyed table; switch on and logged in → true; never true in a keyless header-auth table | this file |
//! | 15 | Proxy-injected OAuth cards (xai_oauth etc.) don't bring out the official login in direct mode | this file |
//! | 16 | Official card: with login material, write auth.json as a whole; without it, only write config and leave the existing login | existing `..._official_accounts_write_auth_json`, `..._supports_official_login_provider_without_auth_write` |
//! | 17 | When switching to an official card without material, delete the auth.json left by a third party but not a real login; reselecting the current card deletes nothing | existing `..._official_clears_stale_third_party_auth`, `provider_service_reswitch_current_official_keeps_live_auth` |
//! | 18 | Metadata (last_refresh, account_id) doesn't count as a login (#6277) | in crate: `credential_login_material_only_counts_real_credentials` in `codex_config.rs` |
//! | 19 | Switching away from a managed account: first adopt the refresh token rotated by the CLI, then delete precisely by marker; refuse when generations can't be ordered | in crate: managed account tests in `services/provider/mod.rs` |
//! | 20 | Entering the proxy doesn't write auth.json; the third-party route contract uses the literal `PROXY_MANAGED` | existing `codex_official_to_deepseek_then_takeover_...` |
//! | 21 | The official route under the proxy writes no placeholder credentials; the client brings its own real login | in crate: `codex_routes_between_official_and_third_party_contracts` of `mode::controller` |
//! | 22 | Exiting the proxy doesn't overwrite the user's current login state (logged out in between stays logged out; logged in again keeps the new login) | this file |
//! | 23 | `model_catalog_json` is a key field: a pointer that comes with the card is written with the card; otherwise write `cc-switch-model-catalog.json` if a catalog was generated and delete it if not; a hand-written value in live is not kept | this file |
//! | 24 | `web_search = "disabled"`: only delete the sentinel value written by CC Switch; keep the user's other values | this file |
//! | 25 | When auth.json can't be deleted the switch still succeeds, returning a `codex_auth_cleanup_failed` warning | this file |
//!
//! Properties added after replacing only key fields are locked in the `codex_*` tests of the
//! in-crate `mode::controller`: all other bytes are untouched, exclusive fields only delete the
//! previous provider's values, switching back to official leaves a dormant table, writing is
//! refused when the active profile overrides route selection, only old tables provably written by
//! CC Switch are cleared, a login deleted with preserve-login off is returned when switching back
//! to official, stop if the CLI refreshes the login mid-switch, client files are untouched when
//! the contract is identical, and the editor's global changes.
//!
//! Mechanisms removed and no longer locked: injection and stripping of the unified session bucket,
//! backfill (moving the token back into auth, stripping MCP, keeping modelCatalog), adding name /
//! wire_api to user tables, takeover backup and restore.

use std::path::PathBuf;
use std::time::SystemTime;

use serde_json::{json, Value};
use toml::Table;

use cc_switch_lib::{
    get_codex_auth_path, get_codex_config_path, update_settings, AppError, AppSettings, AppState,
    AppType, Provider, ProviderMeta, ProviderService,
};

use crate::support::{create_test_state, reset_test_fs, test_mutex};
use crate::util::{official, provider, seed_providers, write_home_file};

const RESERVED_IDS: &[&str] = &["openai", "ollama", "lmstudio"];
const BEDROCK_IDS: &[&str] = &["amazon-bedrock", "amazon-bedrock-runtime"];

const OAUTH_LOGIN: &str = r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"id_token":"id-token","access_token":"access-token","refresh_token":"refresh-token","account_id":"account-1"},"last_refresh":"2026-09-01T00:00:00Z"}"#;

fn set_login_preservation(on: bool) {
    update_settings(AppSettings {
        preserve_codex_official_auth_on_switch: on,
        ..Default::default()
    })
    .expect("update settings");
}

fn codex(id: &str, key: Option<&str>, config: &str) -> Provider {
    let auth = match key {
        Some(key) => json!({ "OPENAI_API_KEY": key }),
        None => json!({}),
    };
    provider(id, json!({ "auth": auth, "config": config }), None)
}

fn with_meta(mut provider: Provider, meta: ProviderMeta) -> Provider {
    provider.meta = Some(meta);
    provider
}

fn relay_config(id: &str, base_url: &str) -> String {
    format!(
        "model_provider = \"{id}\"\nmodel = \"gpt-5\"\n\n[model_providers.{id}]\nname = \"Relay\"\nbase_url = \"{base_url}\"\nwire_api = \"responses\"\n"
    )
}

/// Currently the official card (following the live login), with a ChatGPT login in live; plus the
/// card to switch to.
fn setup(targets: Vec<Provider>, logged_in: bool) -> AppState {
    let state = create_test_state().expect("create test state");
    let mut providers = vec![official(
        "codex-official",
        json!({ "auth": {}, "config": "" }),
    )];
    providers.extend(targets);
    seed_providers(&state, &AppType::Codex, &providers, "codex-official");
    write_home_file(".codex/config.toml", "");
    if logged_in {
        write_home_file(".codex/auth.json", OAUTH_LOGIN);
    }
    state
}

fn live_config_text() -> String {
    std::fs::read_to_string(get_codex_config_path()).expect("read config.toml")
}

fn live_config() -> Table {
    toml::from_str(&live_config_text()).expect("config.toml parses")
}

fn live_auth() -> Option<String> {
    let path = get_codex_auth_path();
    path.is_file()
        .then(|| std::fs::read_to_string(path).expect("read auth.json"))
}

fn table<'a>(value: &'a toml::Value, what: &str) -> &'a Table {
    value
        .as_table()
        .unwrap_or_else(|| panic!("{what} is not a table"))
}

/// Active route table: the `[model_providers.<id>]` that `model_provider` points to.
fn route(doc: &Table) -> Option<(&str, &Table)> {
    let id = doc.get("model_provider")?.as_str()?;
    let providers = table(doc.get("model_providers")?, "model_providers");
    Some((id, table(providers.get(id)?, id)))
}

fn flag(table: &Table, key: &str) -> Option<bool> {
    table.get(key).and_then(toml::Value::as_bool)
}

/// Codex 0.149 validates provider tables one by one on load; these combinations get the whole
/// config rejected.
fn assert_loadable(doc: &Table) {
    let Some(providers) = doc.get("model_providers") else {
        return;
    };
    for (id, value) in table(providers, "model_providers") {
        assert!(
            !RESERVED_IDS.contains(&id.as_str()),
            "reserved table [model_providers.{id}] makes Codex refuse the config:\n{doc:#?}"
        );
        let t = table(value, id);
        if !BEDROCK_IDS.contains(&id.as_str()) {
            assert!(t.get("aws").is_none(), "aws on a non-bedrock table {id}");
        }
        if t.contains_key("auth") {
            assert!(
                t.get("experimental_bearer_token").is_none()
                    && t.get("env_key").is_none()
                    && flag(t, "requires_openai_auth") != Some(true),
                "table {id} combines `auth` with another credential source:\n{t:#?}"
            );
        }
    }
}

/// The key lands in the active route table and the route points at `base_url`; there is no token
/// at top level and no address rerouting the built-in openai.
fn assert_key_in_route(doc: &Table, base_url: &str, key: &str) {
    let (id, route) = route(doc).unwrap_or_else(|| panic!("no active route table:\n{doc:#?}"));
    assert!(!RESERVED_IDS.contains(&id), "route uses reserved id {id}");
    assert_eq!(
        route.get("base_url").and_then(toml::Value::as_str),
        Some(base_url),
        "route {id}: {route:#?}"
    );
    assert_eq!(
        route
            .get("experimental_bearer_token")
            .and_then(toml::Value::as_str),
        Some(key),
        "the key must travel in the active route table {id}: {route:#?}"
    );
    assert!(doc.get("experimental_bearer_token").is_none());
    assert!(doc.get("openai_base_url").is_none());
    assert_loadable(doc);
}

fn switch(state: &AppState, id: &str) -> Result<Vec<String>, AppError> {
    ProviderService::switch(state, AppType::Codex, id).map(|result| result.warnings)
}

/// File content and mtime; None when the file doesn't exist.
type FileState = Option<(Vec<u8>, SystemTime)>;

#[derive(Debug, PartialEq)]
struct LiveSnapshot {
    files: Vec<(PathBuf, FileState)>,
    current: String,
    target_row: Value,
}

fn snapshot(state: &AppState, target: &str) -> LiveSnapshot {
    let files = [get_codex_config_path(), get_codex_auth_path()]
        .into_iter()
        .map(|path| {
            let content = std::fs::read(&path).ok().map(|bytes| {
                let mtime = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .expect("mtime");
                (bytes, mtime)
            });
            (path, content)
        })
        .collect();
    let target_row = state
        .db
        .get_provider_by_id(target, AppType::Codex.as_str())
        .expect("query provider")
        .expect("target exists")
        .settings_config;
    LiveSnapshot {
        files,
        current: ProviderService::current(state, AppType::Codex).expect("current"),
        target_row,
    }
}

/// CX-01 / 02 / 03
#[test]
fn third_party_key_lands_in_the_active_route_table() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    for preserve in [false, true] {
        reset_test_fs();
        set_login_preservation(preserve);
        let state = setup(
            vec![codex(
                "relay",
                Some("sk-relay"),
                &relay_config("relay", "https://relay.example/v1"),
            )],
            true,
        );

        switch(&state, "relay").expect("switch to relay");

        assert_key_in_route(&live_config(), "https://relay.example/v1", "sk-relay");
        match live_auth() {
            Some(auth) => {
                assert!(preserve, "auth.json must be deleted, not rewritten: {auth}");
                assert_eq!(
                    auth, OAUTH_LOGIN,
                    "the preserved login must stay byte-identical"
                );
            }
            None => assert!(!preserve, "the preserved login was deleted"),
        }
    }
}

/// CX-04
#[test]
fn tables_declaring_their_own_auth_get_no_injected_key() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    for preserve in [false, true] {
        reset_test_fs();
        set_login_preservation(preserve);
        let own_auth = |id: &str, extra: &str| {
            codex(
                id,
                Some("sk-stored"),
                &format!(
                    "model_provider = \"{id}\"\n\n[model_providers.{id}]\nname = \"Own\"\nbase_url = \"https://{id}.example/v1\"\nwire_api = \"responses\"\n{extra}"
                ),
            )
        };
        let state = setup(
            vec![
                own_auth("envkey", "env_key = \"RELAY_API_KEY\"\n"),
                own_auth(
                    "header",
                    "http_headers = { authorization = \"Bearer header-token\" }\n",
                ),
                own_auth(
                    "helper",
                    "\n[model_providers.helper.auth]\ncommand = \"print-token\"\n",
                ),
            ],
            false,
        );

        for id in ["envkey", "header", "helper"] {
            switch(&state, id).unwrap_or_else(|e| panic!("switch to {id}: {e:?}"));
            let text = live_config_text();
            assert!(
                !text.contains("sk-stored"),
                "{id} declares its own auth; the stored key must not be injected:\n{text}"
            );
            let doc = live_config();
            assert_loadable(&doc);
            let (_, route) = route(&doc).expect("route");
            assert_eq!(
                route.get("base_url").and_then(toml::Value::as_str),
                Some(format!("https://{id}.example/v1").as_str())
            );
            if id == "header" {
                assert_eq!(
                    route["http_headers"]["authorization"].as_str(),
                    Some("Bearer header-token"),
                    "the provider's own Authorization header is kept"
                );
            }
        }
    }
}

/// CX-05
#[test]
fn requires_openai_auth_true_still_gets_the_key() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    set_login_preservation(true);
    let state = setup(
        vec![codex(
            "bridge",
            Some("sk-bridge"),
            "model_provider = \"bridge\"\n\n[model_providers.bridge]\nname = \"Bridge\"\nbase_url = \"https://bridge.example/v1\"\nwire_api = \"responses\"\nrequires_openai_auth = true\nhttp_headers = { Authorization = \"Bearer header-token\" }\n",
        )],
        true,
    );

    switch(&state, "bridge").expect("switch to bridge");

    assert_key_in_route(&live_config(), "https://bridge.example/v1", "sk-bridge");
    assert_eq!(live_auth().as_deref(), Some(OAUTH_LOGIN));
}

/// CX-06 / 07
#[test]
fn refused_switches_have_no_side_effects() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    let cases: [(&str, bool, Option<&str>, &str); 5] = [
        // Carries a key but the config is empty: there is nowhere to put the key.
        ("empty-config-with-key", false, Some("sk-x"), ""),
        ("empty-config-with-key", true, Some("sk-x"), ""),
        // No key; a top-level openai_base_url would reroute the official login to a third party.
        (
            "keyless-reroute",
            false,
            None,
            "model = \"gpt-5\"\nopenai_base_url = \"https://relay.example/v1\"\n",
        ),
        (
            "keyless-reroute",
            true,
            None,
            "model = \"gpt-5\"\nopenai_base_url = \"https://relay.example/v1\"\n",
        ),
        // No key; requires_openai_auth = true would make Codex access a third party with the
        // official login.
        (
            "keyless-requires",
            true,
            None,
            "model_provider = \"relay\"\n\n[model_providers.relay]\nname = \"Relay\"\nbase_url = \"https://relay.example/v1\"\nwire_api = \"responses\"\nrequires_openai_auth = true\nhttp_headers = { Authorization = \"Bearer h\" }\n",
        ),
    ];
    for (id, preserve, key, config) in cases {
        reset_test_fs();
        set_login_preservation(preserve);
        let state = setup(
            vec![
                codex(
                    "good",
                    Some("sk-good"),
                    &relay_config("good", "https://good.example/v1"),
                ),
                codex(id, key, config),
            ],
            true,
        );
        switch(&state, "good").expect("switch to good");
        let before = snapshot(&state, id);

        let result = switch(&state, id);

        assert!(
            result.is_err(),
            "{id} (preserve={preserve}) must be refused"
        );
        assert_eq!(
            before,
            snapshot(&state, id),
            "{id} (preserve={preserve}): a refused switch must not touch live, current or the row"
        );
    }
}

/// CX-09
#[test]
fn legacy_openai_base_url_reroute_never_reaches_live() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    for preserve in [false, true] {
        reset_test_fs();
        set_login_preservation(preserve);
        let state = setup(
            vec![codex(
                "legacy",
                Some("sk-legacy"),
                "model = \"gpt-5\"\nopenai_base_url = \"https://relay.example/v1\"\n",
            )],
            true,
        );

        switch(&state, "legacy").expect("switch to legacy reroute card");

        let doc = live_config();
        assert_key_in_route(&doc, "https://relay.example/v1", "sk-legacy");
        assert_ne!(
            route(&doc)
                .expect("route")
                .1
                .get("name")
                .and_then(toml::Value::as_str),
            Some("OpenAI"),
            "a third-party table named OpenAI turns on Codex's OpenAI-only features"
        );
    }
}

/// CX-10
#[test]
fn normalization_never_overwrites_a_user_table() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    set_login_preservation(false);
    let user_table = "[model_providers.cc-switch]\nname = \"Mine\"\nbase_url = \"https://mine.example/v1\"\nwire_api = \"responses\"\nhttp_headers = { X-Tenant = \"t1\" }\n";
    let state = setup(
        vec![codex(
            "legacy",
            Some("sk-legacy"),
            &format!(
                "model = \"gpt-5\"\nopenai_base_url = \"https://relay.example/v1\"\n\n{user_table}"
            ),
        )],
        false,
    );
    // The user's table is also in live (after the refactor, switching is based on live).
    write_home_file(".codex/config.toml", user_table);

    switch(&state, "legacy").expect("switch to legacy reroute card");

    let doc = live_config();
    assert_key_in_route(&doc, "https://relay.example/v1", "sk-legacy");
    let mine = table(&doc["model_providers"]["cc-switch"], "cc-switch");
    let expected: Table = toml::from_str::<Table>(user_table).expect("parse user table")
        ["model_providers"]["cc-switch"]
        .as_table()
        .expect("user table")
        .clone();
    assert_eq!(
        mine, &expected,
        "the user's own table must survive untouched"
    );
}

/// CX-11
#[test]
fn inline_model_providers_keep_the_key_inside() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    set_login_preservation(false);
    let state = setup(
        vec![codex(
            "inline",
            Some("sk-inline"),
            "model_provider = \"custom\"\nmodel = \"gpt-5\"\nmodel_providers = { custom = { name = \"Inline\", base_url = \"https://inline.example/v1\", wire_api = \"responses\" } }\n",
        )],
        false,
    );

    switch(&state, "inline").expect("switch to inline card");

    assert_key_in_route(&live_config(), "https://inline.example/v1", "sk-inline");
}

/// CX-12
#[test]
fn reserved_ids_match_case_sensitively() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    for id in ["OpenAI", "Ollama", "oss"] {
        reset_test_fs();
        set_login_preservation(false);
        let state = setup(
            vec![codex(
                "variant",
                Some("sk-variant"),
                &relay_config(id, "https://variant.example/v1"),
            )],
            false,
        );

        switch(&state, "variant").unwrap_or_else(|e| panic!("switch to {id}: {e:?}"));

        assert_key_in_route(&live_config(), "https://variant.example/v1", "sk-variant");
    }
}

/// CX-13
#[test]
fn stale_reserved_tables_never_reach_live() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    for preserve in [false, true] {
        reset_test_fs();
        set_login_preservation(preserve);
        let state = setup(
            vec![codex(
                "stale",
                Some("sk-stale"),
                "model_provider = \"openai\"\nmodel = \"gpt-5\"\n\n[model_providers.openai]\nname = \"Stale\"\nbase_url = \"https://stale.example/v1\"\nwire_api = \"chat\"\n",
            )],
            true,
        );

        switch(&state, "stale").expect("switch to a card carrying a stale reserved table");

        assert_key_in_route(&live_config(), "https://stale.example/v1", "sk-stale");
        if preserve {
            assert_eq!(live_auth().as_deref(), Some(OAUTH_LOGIN));
        }
    }
}

/// CX-14
#[test]
fn requires_openai_auth_follows_login_preservation() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    let header_card = codex(
        "header",
        None,
        "model_provider = \"header\"\n\n[model_providers.header]\nname = \"Header\"\nbase_url = \"https://header.example/v1\"\nwire_api = \"responses\"\nhttp_headers = { Authorization = \"Bearer h\" }\n",
    );

    // Switch off: the login is deleted, and the active keyed table must no longer require the
    // official login (otherwise the TUI is stuck on the login screen).
    reset_test_fs();
    set_login_preservation(false);
    let state = setup(
        vec![
            codex(
                "claims-login",
                Some("sk-a"),
                "model_provider = \"relay\"\n\n[model_providers.relay]\nname = \"Relay\"\nbase_url = \"https://relay.example/v1\"\nwire_api = \"responses\"\nrequires_openai_auth = true\n",
            ),
            header_card.clone(),
        ],
        true,
    );
    switch(&state, "claims-login").expect("switch");
    let doc = live_config();
    assert_eq!(
        flag(route(&doc).expect("route").1, "requires_openai_auth"),
        Some(false)
    );
    assert!(live_auth().is_none());
    switch(&state, "header").expect("switch to header card");
    let doc = live_config();
    assert_ne!(
        flag(route(&doc).expect("route").1, "requires_openai_auth"),
        Some(true)
    );

    // Switch on and logged in: the keyed table must show account status and let Codex keep
    // refreshing the token.
    reset_test_fs();
    set_login_preservation(true);
    let state = setup(
        vec![
            codex(
                "silent",
                Some("sk-b"),
                &relay_config("relay", "https://relay.example/v1"),
            ),
            header_card,
        ],
        true,
    );
    switch(&state, "silent").expect("switch");
    let doc = live_config();
    assert_eq!(
        flag(route(&doc).expect("route").1, "requires_openai_auth"),
        Some(true)
    );
    switch(&state, "header").expect("switch to header card");
    let doc = live_config();
    assert_ne!(
        flag(route(&doc).expect("route").1, "requires_openai_auth"),
        Some(true)
    );
}

/// CX-15: the outcome may be rejection or acceptance, but when accepted the route table must never
/// require the official login.
#[test]
fn proxy_injected_oauth_cards_never_carry_the_official_login() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    for provider_type in ["xai_oauth", "github_copilot"] {
        reset_test_fs();
        set_login_preservation(true);
        let card = with_meta(
            codex(
                "oauth-card",
                Some(""),
                "model_provider = \"custom\"\nmodel = \"grok-4.5\"\n\n[model_providers.custom]\nname = \"xAI\"\nbase_url = \"https://api.x.ai/v1\"\nwire_api = \"responses\"\nrequires_openai_auth = true\n",
            ),
            ProviderMeta {
                provider_type: Some(provider_type.to_string()),
                ..Default::default()
            },
        );
        let state = setup(vec![card], true);
        let before = snapshot(&state, "oauth-card");

        match switch(&state, "oauth-card") {
            Ok(_) => {
                let doc = live_config();
                let (_, route) = route(&doc).expect("route");
                assert_ne!(
                    flag(route, "requires_openai_auth"),
                    Some(true),
                    "{provider_type}: the official ChatGPT login would be sent to api.x.ai"
                );
                assert_loadable(&doc);
            }
            Err(_) => assert_eq!(before, snapshot(&state, "oauth-card")),
        }
    }
}

/// CX-23
#[test]
fn model_catalog_pointer_ownership() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    set_login_preservation(false);
    let catalog = json!({ "models": [{ "model": "relay-model" }] });
    let with_catalog = |id: &str, extra: &str| {
        let mut card = codex(
            id,
            Some("sk-c"),
            &format!(
                "{extra}{}",
                relay_config("relay", "https://relay.example/v1")
            ),
        );
        card.settings_config["modelCatalog"] = catalog.clone();
        card
    };
    let state = setup(
        vec![
            with_catalog("owned", ""),
            with_catalog(
                "user-pointer",
                "model_catalog_json = \"/Users/me/my-catalog.json\"\n",
            ),
            codex(
                "plain",
                Some("sk-p"),
                &relay_config("relay", "https://relay.example/v1"),
            ),
        ],
        false,
    );

    switch(&state, "owned").expect("switch to owned");
    assert_eq!(
        live_config()["model_catalog_json"].as_str(),
        Some("cc-switch-model-catalog.json")
    );
    assert!(get_codex_config_path()
        .with_file_name("cc-switch-model-catalog.json")
        .exists());

    switch(&state, "plain").expect("switch to plain");
    assert!(
        live_config().get("model_catalog_json").is_none(),
        "CC Switch removes its own pointer when the target has no catalog"
    );

    switch(&state, "user-pointer").expect("switch to user pointer");
    assert_eq!(
        live_config()["model_catalog_json"].as_str(),
        Some("/Users/me/my-catalog.json"),
        "a card's own catalog pointer wins over the generated catalog"
    );

    let hand_written = live_config_text().replace(
        "model_catalog_json = \"/Users/me/my-catalog.json\"",
        "model_catalog_json = \"/Users/me/hand-written.json\"",
    );
    std::fs::write(get_codex_config_path(), hand_written).expect("hand-write a pointer");
    switch(&state, "owned").expect("switch back to owned");
    assert_eq!(
        live_config()["model_catalog_json"].as_str(),
        Some("cc-switch-model-catalog.json"),
        "a pointer written into config.toml by hand is replaced like any key field"
    );
    let hand_written = live_config_text().replace(
        "model_catalog_json = \"cc-switch-model-catalog.json\"",
        "model_catalog_json = \"/Users/me/hand-written.json\"",
    );
    std::fs::write(get_codex_config_path(), hand_written).expect("hand-write a pointer");
    switch(&state, "plain").expect("switch to plain again");
    assert!(
        live_config().get("model_catalog_json").is_none(),
        "a hand-written pointer is removed when the target has no catalog"
    );
}

/// CX-24
#[test]
fn web_search_sentinel_is_the_only_value_removed() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    set_login_preservation(false);
    let anthropic = with_meta(
        codex(
            "anthropic",
            Some("sk-a"),
            &relay_config("relay", "https://relay.example/v1"),
        ),
        ProviderMeta {
            api_format: Some("anthropic".to_string()),
            ..Default::default()
        },
    );
    let state = setup(
        vec![
            anthropic,
            codex(
                "plain",
                Some("sk-p"),
                &relay_config("relay", "https://relay.example/v1"),
            ),
            codex(
                "user-value",
                Some("sk-u"),
                &format!(
                    "web_search = \"live\"\n{}",
                    relay_config("relay", "https://relay.example/v1")
                ),
            ),
        ],
        false,
    );

    switch(&state, "anthropic").expect("switch to anthropic");
    assert_eq!(live_config()["web_search"].as_str(), Some("disabled"));

    switch(&state, "plain").expect("switch to plain");
    assert!(live_config().get("web_search").is_none());

    switch(&state, "user-value").expect("switch to user value");
    assert_eq!(live_config()["web_search"].as_str(), Some("live"));
}

/// CX-25
#[test]
fn auth_cleanup_failure_is_a_warning() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    reset_test_fs();
    set_login_preservation(false);
    let state = setup(
        vec![codex(
            "relay",
            Some("sk-relay"),
            &relay_config("relay", "https://relay.example/v1"),
        )],
        false,
    );
    // auth.json is a directory: deletion is bound to fail.
    std::fs::create_dir_all(get_codex_auth_path()).expect("make auth.json a directory");

    let warnings = switch(&state, "relay").expect("the switch itself succeeds");

    assert!(
        warnings
            .iter()
            .any(|w| w.contains("codex_auth_cleanup_failed")),
        "warnings: {warnings:?}"
    );
    assert_key_in_route(&live_config(), "https://relay.example/v1", "sk-relay");
    assert_eq!(
        ProviderService::current(&state, AppType::Codex).expect("current"),
        "relay"
    );
}

async fn use_ephemeral_proxy_port(state: &AppState) {
    let mut config = state.db.get_proxy_config().await.expect("proxy config");
    config.listen_port = 0;
    state
        .db
        .update_proxy_config(config)
        .await
        .expect("use ephemeral proxy port");
}

const NEW_LOGIN: &str = r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"id_token":"id-2","access_token":"access-2","refresh_token":"refresh-2","account_id":"account-2"},"last_refresh":"2026-09-20T00:00:00Z"}"#;

/// The current one is `current` when entering the proxy, and the user changes it to `after_login`
/// in Codex (`None` means logged out); after exiting the proxy, auth.json should still be the
/// user's current state.
async fn check_proxy_exit_keeps_login(current: &str, after_login: Option<&str>) {
    reset_test_fs();
    set_login_preservation(true);
    let state = setup(
        vec![codex(
            "relay",
            Some("sk-relay"),
            &relay_config("relay", "https://relay.example/v1"),
        )],
        true,
    );
    if current == "relay" {
        switch(&state, "relay").expect("switch to relay");
    }
    use_ephemeral_proxy_port(&state).await;
    cc_switch_lib::mode::controller::enter(&state, &AppType::Codex, false)
        .await
        .expect("enter proxy");
    if current == "codex-official" {
        // Entering the proxy doesn't backfill the official card (backfill when switching away in
        // direct mode is a separate matter, removed in the step where Codex writes only key
        // fields).
        let official = state
            .db
            .get_provider_by_id(current, AppType::Codex.as_str())
            .expect("read official row")
            .expect("official row");
        assert!(
            !official
                .settings_config
                .to_string()
                .contains("refresh-token"),
            "entering the proxy must not store the ChatGPT login in the official row"
        );
    }

    match after_login {
        None => std::fs::remove_file(get_codex_auth_path()).expect("codex logout"),
        Some(login) => std::fs::write(get_codex_auth_path(), login).expect("codex login"),
    }

    cc_switch_lib::mode::controller::exit(&state, &AppType::Codex)
        .await
        .expect("exit proxy");

    assert_eq!(
        live_auth().as_deref(),
        after_login,
        "current={current}: exiting the proxy must keep the login state the user has now"
    );
}

/// CX-22: the user logs out or switches accounts in Codex after entering the proxy, and exiting
/// the proxy keeps the user's current state.
#[tokio::test(flavor = "current_thread")]
#[allow(
    clippy::await_holding_lock,
    reason = "the test HOME and settings are process-global; the guard must span the async takeover calls"
)]
async fn exiting_proxy_keeps_the_login_the_user_has_now() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    check_proxy_exit_keeps_login("codex-official", None).await;
    check_proxy_exit_keeps_login("codex-official", Some(NEW_LOGIN)).await;
    check_proxy_exit_keeps_login("relay", Some(NEW_LOGIN)).await;
}

/// CX-22: with a third-party card current and the preserve-login switch on, logging out during the
/// proxy stays logged out after exiting (exiting writes back the direct provider and doesn't
/// replay the snapshot from entry).
#[tokio::test(flavor = "current_thread")]
#[allow(
    clippy::await_holding_lock,
    reason = "the test HOME and settings are process-global; the guard must span the async takeover calls"
)]
async fn exiting_proxy_after_logout_on_a_third_party_route_stays_logged_out() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    check_proxy_exit_keeps_login("relay", None).await;
}

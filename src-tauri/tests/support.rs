use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use cc_switch_lib::{update_settings, AppSettings, AppState, Database, MultiAppConfig};

/// Set up an isolated HOME directory for tests, to avoid polluting real user data.
///
/// Under cargo test there is one process per test binary and binaries run sequentially, so sharing
/// one fixed directory is enough.
/// nextest runs one process per test with several processes concurrently, and each empties the
/// directory on startup, so they are separated by slot: the slot number is unique among
/// concurrently running tests and reused after a test ends, so the number of directories never
/// exceeds the concurrency.
pub fn ensure_test_home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir_name = match std::env::var("NEXTEST_TEST_GLOBAL_SLOT") {
            Ok(slot) => format!("cc-switch-test-home-nextest-{slot}"),
            Err(_) => "cc-switch-test-home".to_string(),
        };
        let base = std::env::temp_dir().join(dir_name);
        if base.exists() {
            let _ = std::fs::remove_dir_all(&base);
        }
        std::fs::create_dir_all(&base).expect("create test home");
        // On Windows `dirs::home_dir()` is not affected by HOME/USERPROFILE (it uses the Known
        // Folder API), so override explicitly with CC_SWITCH_TEST_HOME to ensure tests don't
        // pollute the real user directory.
        std::env::set_var("CC_SWITCH_TEST_HOME", &base);
        std::env::set_var("HOME", &base);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &base);
        // Claude Desktop's config directory on Windows reads only LOCALAPPDATA (see
        // windows_local_app_data_dir in claude_desktop_config.rs) and honors neither
        // CC_SWITCH_TEST_HOME nor HOME. Without overriding it, tests involving Claude Desktop
        // provider switching would write into the developer's real desktop config.
        #[cfg(windows)]
        std::env::set_var("LOCALAPPDATA", base.join("AppData").join("Local"));
        base
    })
    .as_path()
}

/// Clean up config files and caches generated in the test directory.
pub fn reset_test_fs() {
    let home = ensure_test_home();
    for sub in [
        ".claude",
        ".codex",
        ".cc-switch",
        ".gemini",
        ".grok",
        ".config",
        ".openclaw",
        "profiles",
    ] {
        let path = home.join(sub);
        if path.exists() {
            if let Err(err) = std::fs::remove_dir_all(&path) {
                eprintln!("failed to clean {}: {}", path.display(), err);
            }
        }
    }
    let claude_json = home.join(".claude.json");
    if claude_json.exists() {
        let _ = std::fs::remove_file(&claude_json);
    }

    // Reset the in-memory settings cache, so the test environment isn't affected by the previous
    // call
    let _ = update_settings(AppSettings::default());
}

#[allow(dead_code)]
pub fn enable_codex_official_auth_preservation() {
    update_settings(AppSettings {
        preserve_codex_official_auth_on_switch: true,
        ..Default::default()
    })
    .expect("enable Codex official auth preservation");
}

/// Global mutex, preventing multiple tests from writing to the same HOME directory concurrently.
pub fn test_mutex() -> &'static Mutex<()> {
    static MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
    MUTEX.get_or_init(|| Mutex::new(()))
}

/// Create a test AppState containing an empty database
#[allow(dead_code)]
pub fn create_test_state() -> Result<AppState, Box<dyn std::error::Error>> {
    let db = Arc::new(Database::init()?);
    Ok(AppState::new(db))
}

/// Create a test AppState and migrate data from MultiAppConfig
#[allow(dead_code)]
pub fn create_test_state_with_config(
    config: &MultiAppConfig,
) -> Result<AppState, Box<dyn std::error::Error>> {
    let db = Arc::new(Database::init()?);
    db.migrate_from_json(config)?;
    Ok(AppState::new(db))
}

//! Official model rows in the catalog when Codex official is the route and Stack models are
//! published.
//!
//! After `model_catalog_json` is written, Codex only recognizes the models in the file and no
//! longer refreshes its own model list (codex-rs `StaticModelsManager` ignores the refresh
//! policy), so the official models must be listed in full. Sources in order:
//!
//! 1. The official list fetched by us (`chatgpt.com/backend-api/codex/models`): the only source
//!    that can still update after the catalog is written, and whose identity and version can be
//!    verified. Cached per entry keyed by "workspace ID + user identity" in
//!    `~/.cc-switch/codex-official-models.json`;
//! 2. The list bundled with the local Codex (`codex debug models --bundled`): independent of the
//!    account, may lack account-exclusive models.
//!
//! `~/.codex/models_cache.json` is not used: MultiClaude cannot prove which account and which
//! version wrote it.
//!
//! The server trims the list by `client_version`, so take the version of the newest Codex in use
//! on this machine (see [`newest_codex_version`]). A source without a single model that can be
//! chosen in the model picker (no `visibility` is `list`) does not qualify: written as is, all
//! official models would be hidden and only third-party ones left in the picker (#8014).
//!
//! Credentials are taken from the login Codex will actually use after the operation (the target
//! login, see `codex_direct`). Managed account tokens are managed by MultiClaude and fetched as
//! usual; other logins are read only and never refreshed: refresh tokens rotate, and if
//! MultiClaude refreshed one, the copy in Codex's hands would be invalidated and the user logged
//! out. When a token is expired or rejected, fall back to the bundled list and wait for Codex to
//! refresh it itself.
//!
//! The cache answers two questions: **usability** depends on identity and local Codex version;
//! **freshness** depends on whether `fetched_at` is within 6 hours. On switching, usable but
//! expired entries are used first while refreshing in the background, without waiting for the
//! network inside the switch lock; in addition there is a background check at startup and every 15
//! minutes (`controller::check_codex_official_models`).
//!
//! After a refresh stores a changed list, the client files must be rewritten from it. The rewrite
//! may fail (the login happens to change, or `config.toml` is temporarily unparseable), while the
//! cache is already new, so later refreshes only get 304 or the same list. So "the client lags
//! behind the cache" is recorded as a separate flag, cleared only when the rewrite succeeds, and
//! every checkpoint looks at it.

use std::cmp::Ordering as CmpOrdering;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::codex_config::{
    extract_codex_auth_user_identity, get_codex_config_dir, load_codex_bundled_models,
    normalize_codex_native_rows, read_codex_config_text, CodexBundledModelsError,
};
use crate::codex_state_db::{codex_state_db_is_lockable, codex_state_db_paths};
use crate::database::Database;
use crate::live::engine::DeviceStore;
use crate::services::subscription::{
    parse_codex_credentials_json, CodexKeychainLogin, CredentialStatus,
};

pub(crate) const CACHE_FILENAME: &str = "codex-official-models.json";
/// Fresh if within this long of `fetched_at`. The catalog is only read when Codex starts, so
/// however often it is refreshed, a restart is needed to see it.
const FRESH_FOR: Duration = Duration::from_secs(6 * 60 * 60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Interval of the background check (only reads the cache file; goes to the network only if
/// expired).
pub(crate) const CHECK_EVERY: Duration = Duration::from_secs(15 * 60);
/// When determining the version, look at this many threads Codex created most recently: enough to
/// cover the clients used recently, without letting long-upgraded versions mix in.
const RECENT_THREADS: u32 = 20;

/// The login used to fetch the official list.
#[derive(Clone)]
pub(crate) struct OfficialLogin {
    /// `<workspace ID>|<user identity>`. `tokens.account_id` is the ChatGPT workspace ID, shared
    /// by different users of the same workspace, so it alone cannot tell people apart; the user
    /// identity is the `sub` of id_token, unchanged across token refreshes.
    pub identity: String,
    access_token: String,
    account_id: String,
}

impl OfficialLogin {
    /// Taken from the login JSON: needs a valid access token, a workspace ID and a stable user
    /// identity. When no stable user identity is available (no id_token, or no `sub` in it), do
    /// not fetch, the same approach as Codex's "do not reuse the cache when the identity is
    /// unavailable".
    pub fn of(auth: &Value) -> Result<Self, OfficialSkip> {
        let (access_token, account_id, status, _) = parse_codex_credentials_json(&auth.to_string());
        match status {
            CredentialStatus::Valid => {}
            CredentialStatus::Expired => return Err(OfficialSkip::LoginStale),
            _ => return Err(OfficialSkip::NoLogin),
        }
        let access_token = access_token
            .filter(|token| !token.trim().is_empty())
            .ok_or(OfficialSkip::NoLogin)?;
        let account_id = account_id
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .ok_or(OfficialSkip::LoginIncomplete)?;
        let user = extract_codex_auth_user_identity(auth).ok_or(OfficialSkip::LoginIncomplete)?;
        Ok(Self {
            identity: format!("{account_id}|{user}"),
            access_token,
            account_id,
        })
    }
}

/// Result of one fetch.
pub(crate) enum Fetch {
    Models {
        models: Vec<Value>,
        etag: Option<String>,
    },
    /// 304: the list did not change.
    NotModified,
    Failed(String),
}

/// Fetch the official list once: login, Codex version, last etag.
pub(crate) type FetchFn = dyn Fn(&OfficialLogin, &str, Option<&str>) -> Fetch + Send + Sync;

/// External dependencies: local Codex version, official endpoint, Codex's bundled list, keychain,
/// clock. Replaced with fakes in tests.
pub(crate) struct Env {
    pub codex_version: Box<dyn Fn() -> Option<String> + Send + Sync>,
    pub fetch: Box<FetchFn>,
    pub bundled: Box<dyn Fn() -> Result<Vec<Value>, BundledSkip> + Send + Sync>,
    pub keychain: Box<dyn Fn() -> CodexKeychainLogin + Send + Sync>,
    /// Unix seconds.
    pub now: Box<dyn Fn() -> u64 + Send + Sync>,
}

impl Env {
    fn real() -> Self {
        Self {
            codex_version: Box::new(|| {
                newest_codex_version(
                    crate::commands::local_tool_version("codex"),
                    recent_thread_versions(),
                )
            }),
            fetch: Box::new(fetch_models),
            bundled: Box::new(|| {
                load_codex_bundled_models().map_err(|error| {
                    log::warn!("读取 Codex 自带的模型列表失败: {error}");
                    match error {
                        CodexBundledModelsError::NoCli => BundledSkip::NoCli,
                        CodexBundledModelsError::Failed(_) => BundledSkip::CliFailed,
                    }
                })
            }),
            keychain: Box::new(crate::services::subscription::read_codex_keychain_login),
            now: Box::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_secs())
                    .unwrap_or_default()
            }),
        }
    }
}

fn env_slot() -> &'static Mutex<Option<Arc<Env>>> {
    static SLOT: OnceLock<Mutex<Option<Arc<Env>>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn env() -> Arc<Env> {
    let mut slot = env_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    slot.get_or_insert_with(|| Arc::new(Env::real())).clone()
}

#[cfg(test)]
pub(crate) fn set_test_env(env: Env) {
    *env_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(env));
}

#[cfg(test)]
pub(crate) fn reset_test_env() {
    *env_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    CLIENT_BEHIND.store(false, Ordering::SeqCst);
    *last_source_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// The server filters the list by version: reporting too low gives fewer models (`0.60.0` returns
/// 0), reporting too high lists models the local machine cannot drive. If the version cannot be
/// obtained, do not request and do not make up a default.
fn usable_version(version: &str) -> bool {
    let version = version.trim();
    let core = version.split(['-', '+']).next().unwrap_or_default();
    !core.is_empty()
        && version.len() <= 64
        && core
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        && core.split('.').any(|part| part.bytes().any(|b| b != b'0'))
}

/// The newest version among the Codex installs in use on this machine: the `codex` on PATH, and
/// the versions recorded in threads Codex created recently (each thread carries the `cli_version`
/// of the client that created it). The Codex bundled with the desktop app and editor extensions is
/// not on PATH, and people who only installed the desktop app often still have an old CLI from
/// years ago on PATH: looking only at it, all official models fetched by `0.140` and earlier are
/// hidden. The catalog is shared by all clients, so fetch by the newest; older clients that read
/// models they cannot drive should be upgraded.
fn newest_codex_version(path: Option<String>, threads: Vec<String>) -> Option<String> {
    path.into_iter()
        .chain(threads)
        .map(|version| version.trim().to_string())
        .filter(|version| usable_version(version))
        .max_by(|a, b| compare_versions(a, b))
}

/// Compares Codex versions by semver: numeric segments first; a prerelease (`-alpha.2`) of the
/// same version is older than the release; prereleases are compared segment by segment (numeric
/// segments by value). Build information after `+` does not take part.
fn compare_versions(a: &str, b: &str) -> CmpOrdering {
    fn split(version: &str) -> (Vec<u64>, Option<&str>) {
        let version = version.split('+').next().unwrap_or_default();
        let (core, pre) = match version.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (version, None),
        };
        let core = core
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect();
        (core, pre)
    }
    fn compare_pre(a: &str, b: &str) -> CmpOrdering {
        let mut a = a.split('.');
        let mut b = b.split('.');
        loop {
            match (a.next(), b.next()) {
                (None, None) => return CmpOrdering::Equal,
                (None, Some(_)) => return CmpOrdering::Less,
                (Some(_), None) => return CmpOrdering::Greater,
                (Some(x), Some(y)) => {
                    let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        (Ok(_), Err(_)) => CmpOrdering::Less,
                        (Err(_), Ok(_)) => CmpOrdering::Greater,
                        (Err(_), Err(_)) => x.cmp(y),
                    };
                    if order != CmpOrdering::Equal {
                        return order;
                    }
                }
            }
        }
    }
    let (core_a, pre_a) = split(a);
    let (core_b, pre_b) = split(b);
    core_a.cmp(&core_b).then_with(|| match (pre_a, pre_b) {
        (None, None) => CmpOrdering::Equal,
        (None, Some(_)) => CmpOrdering::Greater,
        (Some(_), None) => CmpOrdering::Less,
        (Some(a), Some(b)) => compare_pre(a, b),
    })
}

/// Client versions recorded in threads Codex created recently (merged across state DBs). Empty if
/// unreadable.
fn recent_thread_versions() -> Vec<String> {
    let config_text = read_codex_config_text().unwrap_or_default();
    codex_state_db_paths(&get_codex_config_dir(), &config_text)
        .into_iter()
        .filter(|path| path.exists() && codex_state_db_is_lockable(path))
        .flat_map(|path| thread_versions(&path))
        .collect()
}

fn thread_versions(db_path: &Path) -> Vec<String> {
    let read = || -> rusqlite::Result<Vec<String>> {
        let conn = rusqlite::Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        // Codex keeps this database open while running, so without waiting a little during writes
        // it cannot be read.
        conn.busy_timeout(Duration::from_secs(2))?;
        let has_columns = Database::has_column(&conn, "threads", "cli_version").unwrap_or(false)
            && Database::has_column(&conn, "threads", "created_at").unwrap_or(false);
        if !has_columns {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare(
            "SELECT cli_version FROM threads WHERE cli_version <> '' \
             ORDER BY created_at DESC LIMIT ?1",
        )?;
        let versions = stmt
            .query_map([RECENT_THREADS], |row| row.get::<_, String>(0))?
            .collect();
        versions
    };
    read().unwrap_or_else(|error| {
        log::debug!(
            "读取 Codex 线程的客户端版本失败 {}: {error}",
            db_path.display()
        );
        Vec::new()
    })
}

/// Codex's login in the system keychain (when `cli_auth_credentials_store` is keyring / auto).
pub(crate) fn keychain_login() -> CodexKeychainLogin {
    (env().keychain)()
}

fn fetch_models(login: &OfficialLogin, version: &str, etag: Option<&str>) -> Fetch {
    let version = version.to_string();
    let access_token = login.access_token.clone();
    let account_id = login.account_id.clone();
    let etag = etag.map(str::to_string);
    let run = move || {
        tauri::async_runtime::block_on(async move {
            let mut request = crate::proxy::http_client::get()
                .get(crate::services::codex_oauth_models::CODEX_OAUTH_MODELS_URL)
                .query(&[("client_version", version.as_str())])
                .header("Authorization", format!("Bearer {access_token}"))
                .header("ChatGPT-Account-Id", account_id)
                .header("Accept", "application/json")
                .timeout(FETCH_TIMEOUT);
            if let Some(etag) = etag {
                request = request.header("If-None-Match", etag);
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => return Fetch::Failed(format!("网络错误: {error}")),
            };
            // Being redirected elsewhere (such as to a login page) does not count.
            if response.url().host_str() != Some("chatgpt.com") {
                return Fetch::Failed(format!("被重定向到 {}", response.url()));
            }
            let status = response.status();
            if status == reqwest::StatusCode::NOT_MODIFIED {
                return Fetch::NotModified;
            }
            if !status.is_success() {
                return Fetch::Failed(format!("HTTP {status}"));
            }
            let etag = response
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let bytes = match response.bytes().await {
                Ok(bytes) if bytes.len() <= MAX_BODY_BYTES => bytes,
                Ok(_) => return Fetch::Failed("响应过大".to_string()),
                Err(error) => return Fetch::Failed(format!("读取响应失败: {error}")),
            };
            match serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|body| body.get("models").and_then(Value::as_array).cloned())
            {
                Some(models) => Fetch::Models { models, etag },
                None => Fetch::Failed("响应里没有 models".to_string()),
            }
        })
    };
    std::thread::spawn(run)
        .join()
        .unwrap_or_else(|_| Fetch::Failed("拉取线程异常退出".to_string()))
}

/// The cache entry of one identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// Unix seconds: freshness is judged only by the age of the data itself, independent of how
    /// long MultiClaude has been running.
    fetched_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    client_version: String,
    /// As returned by the server (fields are filled in and validated at use time).
    models: Vec<Value>,
}

type Cache = BTreeMap<String, Entry>;

/// Read-modify-write of the cache file is done by one thread only (switching and background
/// refresh write concurrently).
fn cache_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn read_cache() -> Cache {
    let path = DeviceStore::for_device().file(CACHE_FILENAME);
    let Ok(bytes) = std::fs::read(&path) else {
        return Cache::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        log::warn!(
            "Codex 官方模型缓存 {} 无法解析，当作空的: {error}",
            path.display()
        );
        Cache::new()
    })
}

fn store_entry(identity: &str, entry: Entry) {
    let _guard = cache_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut cache = read_cache();
    cache.insert(identity.to_string(), entry);
    let path = DeviceStore::for_device().file(CACHE_FILENAME);
    if let Err(error) = crate::config::write_json_file_private(&path, &cache) {
        log::warn!("写入 Codex 官方模型缓存失败: {error}");
    }
}

/// The entry usable for this identity and this version.
fn usable_entry(identity: &str, version: &str) -> Option<Entry> {
    read_cache()
        .remove(identity)
        .filter(|entry| entry.client_version == version)
}

fn is_fresh(entry: &Entry, now: u64) -> bool {
    now.saturating_sub(entry.fetched_at) < FRESH_FOR.as_secs()
}

/// Source of the official rows in the catalog.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NativeRows {
    /// Official list. `identity` is the login used to fetch it: after taking the write lock it
    /// must be checked against the actual target login.
    Fetched { identity: String, rows: Vec<Value> },
    /// The list bundled with Codex: the official list is not yet available.
    Bundled { rows: Vec<Value> },
    /// Neither source has qualifying data: no catalog is written, and Stack models are temporarily
    /// unavailable.
    Unavailable,
}

impl NativeRows {
    pub fn rows(&self) -> Option<&[Value]> {
        match self {
            Self::Fetched { rows, .. } | Self::Bundled { rows } => Some(rows),
            Self::Unavailable => None,
        }
    }

    pub fn identity(&self) -> Option<&str> {
        match self {
            Self::Fetched { identity, .. } => Some(identity),
            _ => None,
        }
    }
}

/// Why the official list was not used (for UI hints and logs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfficialSkip {
    /// After the operation Codex has no usable ChatGPT login (not logged in, logged in with an API
    /// Key, keychain unreadable, or login only in memory).
    NoLogin,
    /// The login has not been refreshed for more than 8 days; the access token has most likely
    /// expired; wait for Codex to refresh it.
    LoginStale,
    /// The login lacks the workspace ID or user identity (`sub`).
    LoginIncomplete,
    /// The local Codex version cannot be obtained (no `codex` on PATH, and no thread records yet).
    NoVersion,
    /// Network fetch failed (network, HTTP error, redirected).
    FetchFailed,
    /// Fetched, but the list does not qualify (missing required fields or instruction fields).
    InvalidList,
}

impl OfficialSkip {
    /// Reason code for the frontend (`provider.officialModelsReason.<code>`).
    pub fn code(self) -> &'static str {
        match self {
            Self::NoLogin => "noLogin",
            Self::LoginStale => "loginStale",
            Self::LoginIncomplete => "loginIncomplete",
            Self::NoVersion => "noVersion",
            Self::FetchFailed => "fetchFailed",
            Self::InvalidList => "invalidList",
        }
    }
}

impl std::fmt::Display for OfficialSkip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoLogin => "没有能用的 ChatGPT 登录",
            Self::LoginStale => "登录超过 8 天没有刷新",
            Self::LoginIncomplete => "登录里缺工作区 ID 或用户身份",
            Self::NoVersion => "拿不到本机 Codex 的版本",
            Self::FetchFailed => "拉取失败",
            Self::InvalidList => "列表不合格",
        })
    }
}

/// Why the list bundled with Codex was not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundledSkip {
    /// The Codex command line cannot be found on this machine.
    NoCli,
    /// The command line was found, but it did not produce a list.
    CliFailed,
    /// It produced one, but it does not qualify or has no selectable model.
    NothingUsable,
}

impl BundledSkip {
    /// Reason code for the frontend (`provider.officialModelsReason.<code>`).
    pub fn code(self) -> &'static str {
        match self {
            Self::NoCli => "noCli",
            Self::CliFailed => "cliFailed",
            Self::NothingUsable => "nothingUsable",
        }
    }
}

impl std::fmt::Display for BundledSkip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoCli => "找不到 Codex 命令行",
            Self::CliFailed => "Codex 命令行没有输出列表",
            Self::NothingUsable => "列表里没有能用的模型",
        })
    }
}

/// Which source the latest switch used (for UI hints). Unused sources carry their reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeSource {
    Fetched,
    Bundled(OfficialSkip),
    Unavailable {
        official: OfficialSkip,
        bundled: BundledSkip,
    },
    /// The fetched official list has no selectable model: the local Codex is too old, and the
    /// server returned only hidden entries. The official rows fall back to the bundled list (and
    /// no catalog is written if it has no selectable ones either), and the UI suggests upgrading
    /// Codex.
    Outdated,
}

fn last_source_slot() -> &'static Mutex<Option<NativeSource>> {
    static SLOT: OnceLock<Mutex<Option<NativeSource>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

pub(crate) fn last_source() -> Option<NativeSource> {
    *last_source_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The official list was not used the last time the catalog was written (login expired, no
/// version, fetch failed...).
fn fell_back_from_official() -> bool {
    matches!(
        last_source(),
        Some(NativeSource::Bundled(_) | NativeSource::Unavailable { .. })
    )
}

/// On switching (holding the switch lock, before the write lock), gets official rows by the target
/// login. A usable and fresh entry is used directly; a usable but expired one is used first and
/// refreshed in the background; with none usable, fetch once over the network (10 seconds), and
/// fall back to the bundled list if that fails. When `login` cannot be obtained, its reason is
/// recorded in [`last_source`] together with the failure reason of the bundled list.
pub(crate) fn rows_for_switch(login: &Result<OfficialLogin, OfficialSkip>) -> NativeRows {
    let env = env();
    let official = match login {
        Ok(login) => official_rows(&env, login),
        Err(skip) => Err(*skip),
    };
    let (rows, source) = match official {
        Ok(Official::Listed(rows)) => (rows, NativeSource::Fetched),
        Ok(Official::NothingListed) => (
            bundled_rows(&env).unwrap_or(NativeRows::Unavailable),
            NativeSource::Outdated,
        ),
        Err(official) => match bundled_rows(&env) {
            Ok(rows) => {
                log::warn!("没用上 Codex 官方模型列表（{official}），改用自带列表");
                (rows, NativeSource::Bundled(official))
            }
            Err(bundled) => {
                log::warn!(
                    "Codex 模型列表都没取到，聚合的模型暂不可用：官方列表{official}，自带列表{bundled}"
                );
                (
                    NativeRows::Unavailable,
                    NativeSource::Unavailable { official, bundled },
                )
            }
        },
    };
    *last_source_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(source);
    rows
}

/// A usable official list.
enum Official {
    Listed(NativeRows),
    /// The list qualifies, but none of its models can be chosen in the model picker (when the
    /// version is too old the server returns only hidden entries).
    NothingListed,
}

/// At least one row can be chosen in the model picker (Codex's `show_in_picker` is `visibility ==
/// list`). A list of only hidden rows written into the catalog would show no official model in the
/// picker.
fn has_listed_model(rows: &[Value]) -> bool {
    rows.iter()
        .any(|row| row.get("visibility").and_then(Value::as_str) == Some("list"))
}

fn official_rows(env: &Env, login: &OfficialLogin) -> Result<Official, OfficialSkip> {
    let version = (env.codex_version)().ok_or(OfficialSkip::NoVersion)?;
    let now = (env.now)();
    let listed = |rows: Vec<Value>| {
        if has_listed_model(&rows) {
            Official::Listed(NativeRows::Fetched {
                identity: login.identity.clone(),
                rows,
            })
        } else {
            log::warn!("Codex {version} 拉到的官方模型列表里没有可选的模型（Codex 版本过旧），改用自带列表");
            Official::NothingListed
        }
    };
    if let Some(entry) = usable_entry(&login.identity, &version) {
        let fresh = is_fresh(&entry, now);
        if let Some(rows) = normalize_codex_native_rows(entry.models) {
            if !fresh {
                // An old list of the same identity and version is missing at most a few new
                // models, and is more accurate than the bundled list. The refresh carries this
                // run's target login: the switch has not settled yet, and predicting again
                // afterwards would give the pre-switch login.
                spawn_refresh(login.clone(), version.clone());
            }
            return Ok(listed(rows));
        }
        log::warn!("Codex 官方模型缓存里的列表不合格，重新拉取");
    }
    match (env.fetch)(login, &version, None) {
        Fetch::Models { models, etag } => {
            let rows = normalize_codex_native_rows(models.clone()).ok_or_else(|| {
                log::warn!("Codex 官方模型列表不合格（缺必填字段或指令字段），改用自带列表");
                OfficialSkip::InvalidList
            })?;
            // A list without selectable models is also stored: fetching the same version again
            // gives the same, so every switch need not wait for the network.
            store_entry(
                &login.identity,
                Entry {
                    fetched_at: now,
                    etag,
                    client_version: version.clone(),
                    models,
                },
            );
            Ok(listed(rows))
        }
        // No etag was sent, so 304 should not be received.
        Fetch::NotModified => Err(OfficialSkip::FetchFailed),
        Fetch::Failed(error) => {
            log::warn!("拉取 Codex 官方模型列表失败，改用自带列表: {error}");
            Err(OfficialSkip::FetchFailed)
        }
    }
}

fn bundled_rows(env: &Env) -> Result<NativeRows, BundledSkip> {
    let rows = (env.bundled)()?;
    normalize_codex_native_rows(rows)
        .filter(|rows| has_listed_model(rows))
        .map(|rows| NativeRows::Bundled { rows })
        .ok_or(BundledSkip::NothingUsable)
}

/// Refreshes the entry of one identity: always goes to the network, with `If-None-Match`. A 304
/// only updates `fetched_at`; on failure the old entry and old `fetched_at` are kept, to retry at
/// the next checkpoint. Returns whether the list changed; if so, also records that the client lags
/// behind the cache (see [`take_client_behind`]).
///
/// If the official list was not used the last time the catalog was written and is obtained this
/// time, record the lag even if the list is unchanged: e.g. Codex's login had expired then, it
/// refreshed the login later, and the old cached list still gets 304; without this the client
/// would stay on the bundled list forever.
pub(crate) fn refresh(login: &OfficialLogin, version: &str) -> Result<bool, String> {
    let env = env();
    let now = (env.now)();
    let current = usable_entry(&login.identity, version);
    let etag = current.as_ref().and_then(|entry| entry.etag.clone());
    match (env.fetch)(login, version, etag.as_deref()) {
        Fetch::NotModified => {
            if let Some(entry) = current {
                store_entry(
                    &login.identity,
                    Entry {
                        fetched_at: now,
                        ..entry
                    },
                );
                if fell_back_from_official() {
                    mark_client_behind();
                }
            }
            Ok(false)
        }
        Fetch::Models { models, etag } => {
            if normalize_codex_native_rows(models.clone()).is_none() {
                return Err("官方模型列表不合格".to_string());
            }
            let changed = current.as_ref().map(|entry| &entry.models) != Some(&models);
            store_entry(
                &login.identity,
                Entry {
                    fetched_at: now,
                    etag,
                    client_version: version.to_string(),
                    models,
                },
            );
            if changed || fell_back_from_official() {
                mark_client_behind();
            }
            Ok(changed)
        }
        Fetch::Failed(error) => Err(error),
    }
}

/// Whether the background check should refresh: no usable entry, or the entry is expired. Only
/// reads files, no network.
pub(crate) fn needs_refresh(login: &OfficialLogin) -> Option<String> {
    let env = env();
    let version = (env.codex_version)()?;
    match usable_entry(&login.identity, &version) {
        Some(entry) if is_fresh(&entry, (env.now)()) => None,
        _ => Some(version),
    }
}

/// Called when the background check need not refresh (the entry is still fresh, or the version
/// cannot be obtained): if the official list was not used the last time the catalog was written,
/// and this login now has a usable entry, record that the client lags so the check rewrites it. No
/// network. Without this it would be rewritten only after the entry passes its freshness period
/// and the refresh gets 304 (see [`refresh`]), up to 6 hours late: e.g. the keychain could not be
/// read at the moment the catalog was written and could be read a bit later.
pub(crate) fn catch_up_after_fallback(login: &OfficialLogin) {
    if !fell_back_from_official() {
        return;
    }
    let Some(version) = (env().codex_version)() else {
        return;
    };
    let usable = usable_entry(&login.identity, &version)
        .and_then(|entry| normalize_codex_native_rows(entry.models))
        .is_some();
    if usable {
        mark_client_behind();
    }
}

/// An expired entry found on switching: refresh in the background, and rewrite Codex's client
/// files if the list changed.
fn spawn_refresh(login: OfficialLogin, version: String) {
    std::thread::spawn(move || match refresh(&login, &version) {
        Ok(true) => after_refresh(),
        Ok(false) => {}
        Err(error) => log::warn!("后台刷新 Codex 官方模型列表失败: {error}"),
    });
}

fn state_slot() -> &'static OnceLock<crate::store::AppState> {
    static SLOT: OnceLock<crate::store::AppState> = OnceLock::new();
    &SLOT
}

/// The refresh stored a changed list and the client files have not yet been successfully rewritten
/// from it. Kept only in the process: when MultiClaude restarts, attaching forces a rewrite, using
/// the new cache.
static CLIENT_BEHIND: AtomicBool = AtomicBool::new(false);

pub(crate) fn mark_client_behind() {
    CLIENT_BEHIND.store(true, Ordering::SeqCst);
}

/// Takes the "client lags behind the cache" flag. If the rewrite fails after taking it, put it
/// back with [`mark_client_behind`] to retry at the next checkpoint; if a new list is refreshed
/// during the rewrite, the flag is raised again and is not lost.
pub(crate) fn take_client_behind() -> bool {
    CLIENT_BEHIND.swap(false, Ordering::SeqCst)
}

/// The list changed: recompute the contract from the new list, and rewrite the catalog if it
/// changed (the user sees the new models after restarting Codex). Do not write before the
/// background check has started (MultiClaude is starting up); the flag is left for the first
/// check.
pub(crate) fn after_refresh() {
    let Some(state) = state_slot().get().cloned() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        crate::mode::controller::resync_codex_if_behind(&state).await;
    });
}

/// MultiClaude starts the background check at startup: check once first, then every 15 minutes.
/// Not an "every 6 hours" timer: if timed from process start, users who run it only a few hours
/// each time would never get a refresh.
pub(crate) fn start_background_checks(state: crate::store::AppState) {
    let _ = state_slot().set(state.clone());
    tauri::async_runtime::spawn(async move {
        loop {
            crate::mode::controller::check_codex_official_models(&state).await;
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Call log: the identity, version and etag used on each fetch.
    pub(crate) type Calls = Arc<Mutex<Vec<(String, String, Option<String>)>>>;

    pub(crate) struct Fake {
        pub version: Option<String>,
        pub responses: Arc<Mutex<Vec<Fetch>>>,
        pub bundled: Option<Vec<Value>>,
        /// The login in the keychain (tests can replace it midway).
        pub keychain: Arc<Mutex<CodexKeychainLogin>>,
        /// Number of times the keychain was read.
        pub keychain_reads: Arc<std::sync::atomic::AtomicUsize>,
        pub now: Arc<Mutex<u64>>,
        pub calls: Calls,
        /// Things done along with a fetch (simulate the login changing around taking the lock,
        /// notify the test that a fetch happened).
        pub on_fetch: Option<Box<dyn Fn() + Send + Sync>>,
    }

    impl Fake {
        pub fn install(self) {
            let Fake {
                version,
                responses,
                bundled,
                keychain,
                keychain_reads,
                now,
                calls,
                on_fetch,
            } = self;
            set_test_env(Env {
                codex_version: Box::new(move || version.clone()),
                fetch: Box::new(move |login, version, etag| {
                    calls.lock().unwrap().push((
                        login.identity.clone(),
                        version.to_string(),
                        etag.map(str::to_string),
                    ));
                    let response = {
                        let mut responses = responses.lock().unwrap();
                        if responses.is_empty() {
                            Fetch::Failed("no scripted response".to_string())
                        } else {
                            responses.remove(0)
                        }
                    };
                    if let Some(on_fetch) = &on_fetch {
                        on_fetch();
                    }
                    response
                }),
                bundled: Box::new(move || bundled.clone().ok_or(BundledSkip::NoCli)),
                keychain: Box::new(move || {
                    keychain_reads.fetch_add(1, Ordering::SeqCst);
                    keychain.lock().unwrap().clone()
                }),
                now: Box::new(move || *now.lock().unwrap()),
            });
        }
    }

    /// A recently refreshed ChatGPT login.
    pub(crate) fn login(account: &str, sub: &str) -> Value {
        serde_json::json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": crate::codex_config::test_codex_id_token(sub),
                "access_token": format!("access-{sub}"),
                "refresh_token": format!("refresh-{sub}"),
                "account_id": account,
            },
            "last_refresh": chrono::Utc::now().to_rfc3339(),
        })
    }

    /// A qualifying official row (only the new instruction fields, same as the 0.158 cache).
    pub(crate) fn native_models(slugs: &[(&str, i64)]) -> Vec<Value> {
        slugs
            .iter()
            .map(|(slug, priority)| {
                serde_json::json!({
                    "slug": slug,
                    "priority": priority,
                    "visibility": "list",
                    "comp_hash": "3000",
                    "model_messages": { "instructions_template": "T" },
                    "supports_reasoning_summaries": true,
                    "supports_parallel_tool_calls": true,
                })
            })
            .collect()
    }

    pub(crate) fn cache_fetched_at(identity: &str) -> Option<u64> {
        read_cache().get(identity).map(|entry| entry.fetched_at)
    }

    pub(crate) fn seed_cache(identity: &str, fetched_at: u64, version: &str, models: Vec<Value>) {
        store_entry(
            identity,
            Entry {
                fetched_at,
                etag: Some("\"etag-1\"".to_string()),
                client_version: version.to_string(),
                models,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use serde_json::json;
    use serial_test::serial;
    use std::sync::mpsc;

    /// Temporary home (the cache file lives here); restores the state before the fake dependencies
    /// at the end.
    struct Scope {
        _dir: tempfile::TempDir,
        saved: Option<std::ffi::OsString>,
    }

    impl Scope {
        fn new() -> Self {
            let dir = tempfile::TempDir::new().unwrap();
            let saved = std::env::var_os("CC_SWITCH_TEST_HOME");
            std::env::set_var("CC_SWITCH_TEST_HOME", dir.path());
            Self { _dir: dir, saved }
        }
    }

    impl Drop for Scope {
        fn drop(&mut self) {
            reset_test_env();
            match self.saved.take() {
                Some(value) => std::env::set_var("CC_SWITCH_TEST_HOME", value),
                None => std::env::remove_var("CC_SWITCH_TEST_HOME"),
            }
        }
    }

    fn models(slugs: &[&str]) -> Vec<Value> {
        slugs
            .iter()
            .map(|slug| {
                json!({
                    "slug": slug,
                    "priority": 1,
                    "visibility": "list",
                    "model_messages": { "instructions_template": "T" },
                    "supports_reasoning_summaries": true,
                    "supports_parallel_tool_calls": true,
                })
            })
            .collect()
    }

    fn slugs(rows: &NativeRows) -> Vec<String> {
        rows.rows()
            .unwrap_or_default()
            .iter()
            .map(|row| row["slug"].as_str().unwrap().to_string())
            .collect()
    }

    const HOUR: u64 = 3600;
    const T0: u64 = 1_800_000_000;

    struct Setup {
        calls: Calls,
        now: Arc<Mutex<u64>>,
        responses: Arc<Mutex<Vec<Fetch>>>,
    }

    fn install(version: Option<&str>, responses: Vec<Fetch>, bundled: Option<Vec<Value>>) -> Setup {
        install_with(version, responses, bundled, None)
    }

    fn install_with(
        version: Option<&str>,
        responses: Vec<Fetch>,
        bundled: Option<Vec<Value>>,
        notify: Option<mpsc::Sender<()>>,
    ) -> Setup {
        let calls: Calls = Arc::default();
        let now = Arc::new(Mutex::new(T0));
        let responses = Arc::new(Mutex::new(responses));
        Fake {
            version: version.map(str::to_string),
            responses: responses.clone(),
            bundled,
            keychain: Arc::new(Mutex::new(CodexKeychainLogin::Missing)),
            keychain_reads: Arc::default(),
            now: now.clone(),
            calls: calls.clone(),
            on_fetch: notify.map(|notify| -> Box<dyn Fn() + Send + Sync> {
                Box::new(move || {
                    let _ = notify.send(());
                })
            }),
        }
        .install();
        Setup {
            calls,
            now,
            responses,
        }
    }

    fn fetched(slugs: &[&str]) -> Fetch {
        Fetch::Models {
            models: models(slugs),
            etag: Some("\"etag-2\"".to_string()),
        }
    }

    #[test]
    fn logins_are_told_apart_by_workspace_and_user() {
        let alice = OfficialLogin::of(&login("ws-1", "alice")).unwrap();
        let bob = OfficialLogin::of(&login("ws-1", "bob")).unwrap();
        assert_ne!(
            alice.identity, bob.identity,
            "same workspace, different people"
        );
        assert_eq!(alice.identity, "ws-1|sub:alice");

        // No id_token: the identity is unstable, so do not fetch.
        let mut no_id = login("ws-1", "alice");
        no_id["tokens"].as_object_mut().unwrap().remove("id_token");
        assert_eq!(
            OfficialLogin::of(&no_id).err(),
            Some(OfficialSkip::LoginIncomplete)
        );
        let mut no_workspace = login("ws-1", "alice");
        no_workspace["tokens"]
            .as_object_mut()
            .unwrap()
            .remove("account_id");
        assert_eq!(
            OfficialLogin::of(&no_workspace).err(),
            Some(OfficialSkip::LoginIncomplete)
        );
        // Do not use a long-unrefreshed token; wait for Codex to refresh it.
        let mut stale = login("ws-1", "alice");
        stale["last_refresh"] = json!("2026-01-01T00:00:00Z");
        assert_eq!(
            OfficialLogin::of(&stale).err(),
            Some(OfficialSkip::LoginStale)
        );
        // API Key logins have no official list.
        assert_eq!(
            OfficialLogin::of(&json!({ "OPENAI_API_KEY": "sk" })).err(),
            Some(OfficialSkip::NoLogin)
        );
    }

    #[test]
    #[serial]
    fn a_missing_entry_is_fetched_once_and_reused_while_fresh() {
        let _scope = Scope::new();
        let setup = install(Some("0.158.0"), vec![fetched(&["gpt-6-sol"])], None);
        let login = OfficialLogin::of(&login("ws", "alice")).unwrap();

        let rows = rows_for_switch(&Ok(login.clone()));
        assert_eq!(slugs(&rows), vec!["gpt-6-sol"]);
        assert_eq!(rows.identity(), Some("ws|sub:alice"));
        assert_eq!(
            setup.calls.lock().unwrap().clone(),
            vec![("ws|sub:alice".to_string(), "0.158.0".to_string(), None)]
        );
        assert_eq!(last_source(), Some(NativeSource::Fetched));

        // One hour later: fresh, no network.
        *setup.now.lock().unwrap() = T0 + HOUR;
        assert_eq!(
            slugs(&rows_for_switch(&Ok(login.clone()))),
            vec!["gpt-6-sol"]
        );
        assert_eq!(setup.calls.lock().unwrap().len(), 1);
        assert!(needs_refresh(&login).is_none());
    }

    #[test]
    #[serial]
    fn entries_for_another_codex_version_or_person_are_not_used() {
        let _scope = Scope::new();
        seed_cache("ws|sub:alice", T0, "0.157.1", models(&["old-version"]));
        seed_cache("ws|sub:bob", T0, "0.158.0", models(&["bobs"]));
        install(Some("0.158.0"), vec![fetched(&["alices"])], None);
        let alice = OfficialLogin::of(&login("ws", "alice")).unwrap();
        assert_eq!(slugs(&rows_for_switch(&Ok(alice.clone()))), vec!["alices"]);
        // Each stored separately, without overwriting one another.
        assert_eq!(cache_fetched_at("ws|sub:bob"), Some(T0));
    }

    #[test]
    #[serial]
    fn a_stale_entry_is_used_now_and_refreshed_in_the_background() {
        let _scope = Scope::new();
        seed_cache(
            "ws|sub:alice",
            T0 - 7 * HOUR,
            "0.158.0",
            models(&["cached"]),
        );
        let (tx, rx) = mpsc::channel();
        let setup = install_with(
            Some("0.158.0"),
            vec![fetched(&["cached", "new-model"])],
            None,
            Some(tx),
        );
        let login = OfficialLogin::of(&login("ws", "alice")).unwrap();

        // This time complete the switch with the old entry, without waiting for the network.
        assert_eq!(slugs(&rows_for_switch(&Ok(login.clone()))), vec!["cached"]);
        rx.recv_timeout(Duration::from_secs(5))
            .expect("background refresh");
        // The refresh carries this run's target login and the old entry's etag.
        assert_eq!(
            setup.calls.lock().unwrap()[0],
            (
                "ws|sub:alice".to_string(),
                "0.158.0".to_string(),
                Some("\"etag-1\"".to_string())
            )
        );
        for _ in 0..50 {
            if cache_fetched_at("ws|sub:alice") == Some(T0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(cache_fetched_at("ws|sub:alice"), Some(T0));
        assert_eq!(
            slugs(&rows_for_switch(&Ok(login.clone()))),
            vec!["cached", "new-model"]
        );
        // The refresh finished before the background check started (MultiClaude is starting): no
        // rewrite, the flag is left for the first check.
        for _ in 0..50 {
            if CLIENT_BEHIND.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(take_client_behind());
    }

    #[test]
    #[serial]
    fn a_refresh_always_asks_and_keeps_the_old_entry_when_it_fails() {
        let _scope = Scope::new();
        seed_cache(
            "ws|sub:alice",
            T0 - 7 * HOUR,
            "0.158.0",
            models(&["cached"]),
        );
        let setup = install(
            Some("0.158.0"),
            vec![
                Fetch::Failed("offline".to_string()),
                Fetch::NotModified,
                fetched(&["cached"]),
                fetched(&["cached", "new-model"]),
            ],
            None,
        );
        let login = OfficialLogin::of(&login("ws", "alice")).unwrap();
        assert_eq!(needs_refresh(&login).as_deref(), Some("0.158.0"));

        // Failure: both the old entry and the old fetched_at are kept.
        assert!(refresh(&login, "0.158.0").is_err());
        assert_eq!(cache_fetched_at("ws|sub:alice"), Some(T0 - 7 * HOUR));
        // 304: only update fetched_at, the list did not change.
        assert_eq!(refresh(&login, "0.158.0"), Ok(false));
        assert_eq!(cache_fetched_at("ws|sub:alice"), Some(T0));
        // Goes to the network even if the entry is fresh (refresh ignores freshness); an
        // identical list does not count as a change.
        assert_eq!(refresh(&login, "0.158.0"), Ok(false));
        assert!(!take_client_behind(), "nothing changed yet");
        assert_eq!(refresh(&login, "0.158.0"), Ok(true));
        // The list changed: the client lags behind the cache; once taken the flag is gone.
        assert!(take_client_behind());
        assert!(!take_client_behind());
        let etags: Vec<Option<String>> = setup
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.2.clone())
            .collect();
        assert_eq!(etags[0].as_deref(), Some("\"etag-1\""));
        assert!(setup.responses.lock().unwrap().is_empty());
    }

    /// The official list was not used when the catalog was last written, and after the login
    /// recovered the cached entry is still fresh: the background check does not go to the network
    /// and rewrites from it directly; once it is used, no more rewrites.
    #[test]
    #[serial]
    fn a_fresh_entry_after_falling_back_rewrites_the_client_without_fetching() {
        let _scope = Scope::new();
        seed_cache("ws|sub:alice", T0 - HOUR, "0.158.0", models(&["cached"]));
        let setup = install(Some("0.158.0"), Vec::new(), Some(models(&["bundled"])));
        let bob = OfficialLogin::of(&login("ws", "bob")).unwrap();
        let alice = OfficialLogin::of(&login("ws", "alice")).unwrap();

        // No catalog written yet, or the official list was used last time: nothing to make up.
        catch_up_after_fallback(&alice);
        assert!(!take_client_behind());
        rows_for_switch(&Ok(alice.clone()));
        assert_eq!(last_source(), Some(NativeSource::Fetched));
        catch_up_after_fallback(&alice);
        assert!(!take_client_behind());

        rows_for_switch(&Err(OfficialSkip::NoLogin));
        assert_eq!(needs_refresh(&alice), None, "the entry is still fresh");
        catch_up_after_fallback(&alice);
        assert!(take_client_behind());
        assert!(setup.calls.lock().unwrap().is_empty());

        // Another person's login has no entry in the cache: nothing to make up.
        rows_for_switch(&Err(OfficialSkip::NoLogin));
        catch_up_after_fallback(&bob);
        assert!(!take_client_behind());
    }

    /// When the catalog was last written the login was expired and it fell back to the bundled
    /// list; Codex refreshed the login itself afterwards, and the background refresh still got the
    /// cached one (304), but the client must still be rewritten and cannot stay on the bundled
    /// list forever.
    #[test]
    #[serial]
    fn a_refresh_after_falling_back_rewrites_the_client_even_if_nothing_changed() {
        let _scope = Scope::new();
        seed_cache(
            "ws|sub:alice",
            T0 - 7 * HOUR,
            "0.158.0",
            models(&["cached"]),
        );
        install(
            Some("0.158.0"),
            vec![Fetch::NotModified, fetched(&["cached"])],
            Some(models(&["bundled"])),
        );
        let login = OfficialLogin::of(&login("ws", "alice")).unwrap();

        rows_for_switch(&Err(OfficialSkip::LoginStale));
        assert_eq!(refresh(&login, "0.158.0"), Ok(false));
        assert!(take_client_behind(), "304 after a fallback");

        // After the rewrite the official list was used: refreshing to the same list again need
        // not rewrite.
        assert_eq!(slugs(&rows_for_switch(&Ok(login.clone()))), vec!["cached"]);
        assert_eq!(refresh(&login, "0.158.0"), Ok(false));
        assert!(!take_client_behind());
    }

    #[test]
    #[serial]
    fn without_a_usable_official_list_the_bundled_list_is_used() {
        let _scope = Scope::new();
        let login = OfficialLogin::of(&login("ws", "alice")).unwrap();
        let bundled = Some(models(&["bundled"]));

        // No version: do not request.
        let setup = install(None, vec![fetched(&["x"])], bundled.clone());
        assert_eq!(slugs(&rows_for_switch(&Ok(login.clone()))), vec!["bundled"]);
        assert!(setup.calls.lock().unwrap().is_empty());
        assert_eq!(
            last_source(),
            Some(NativeSource::Bundled(OfficialSkip::NoVersion))
        );

        // No usable login, request failed or list does not qualify: all fall back to the bundled
        // list, recording the reason.
        install(Some("0.158.0"), Vec::new(), bundled.clone());
        assert_eq!(
            slugs(&rows_for_switch(&Err(OfficialSkip::LoginStale))),
            vec!["bundled"]
        );
        assert_eq!(
            last_source(),
            Some(NativeSource::Bundled(OfficialSkip::LoginStale))
        );
        install(
            Some("0.158.0"),
            vec![Fetch::Failed("401".to_string())],
            bundled.clone(),
        );
        assert_eq!(slugs(&rows_for_switch(&Ok(login.clone()))), vec!["bundled"]);
        assert_eq!(
            last_source(),
            Some(NativeSource::Bundled(OfficialSkip::FetchFailed))
        );
        let invalid = Fetch::Models {
            models: vec![json!({ "slug": "no-instructions" })],
            etag: None,
        };
        install(Some("0.158.0"), vec![invalid], bundled);
        assert_eq!(slugs(&rows_for_switch(&Ok(login.clone()))), vec!["bundled"]);
        assert_eq!(
            last_source(),
            Some(NativeSource::Bundled(OfficialSkip::InvalidList))
        );
        assert!(
            cache_fetched_at("ws|sub:alice").is_none(),
            "an invalid list is not cached"
        );

        // Neither source exists: unavailable.
        install(Some("0.158.0"), Vec::new(), None);
        assert_eq!(rows_for_switch(&Ok(login.clone())), NativeRows::Unavailable);
        assert_eq!(
            last_source(),
            Some(NativeSource::Unavailable {
                official: OfficialSkip::FetchFailed,
                bundled: BundledSkip::NoCli,
            })
        );
    }

    fn hidden(rows: Vec<Value>) -> Vec<Value> {
        rows.into_iter()
            .map(|mut row| {
                row["visibility"] = json!("hide");
                row
            })
            .collect()
    }

    /// #8014: the official list fetched by an old version had only hidden entries, so none of the
    /// official models were visible in the picker after writing it into the catalog.
    #[test]
    #[serial]
    fn a_source_without_a_listed_model_is_not_used() {
        let _scope = Scope::new();
        let login = OfficialLogin::of(&login("ws", "alice")).unwrap();
        let only_hidden = Fetch::Models {
            models: hidden(models(&["gpt-5.5", "codex-auto-review"])),
            etag: None,
        };

        // The official list has no selectable entries: fall back to the bundled list and suggest
        // upgrading. The list is still cached, and the same version does not go to the network
        // again.
        let setup = install(
            Some("0.130.0"),
            vec![only_hidden],
            Some(models(&["bundled"])),
        );
        assert_eq!(slugs(&rows_for_switch(&Ok(login.clone()))), vec!["bundled"]);
        assert_eq!(last_source(), Some(NativeSource::Outdated));
        assert!(cache_fetched_at("ws|sub:alice").is_some());
        assert_eq!(slugs(&rows_for_switch(&Ok(login.clone()))), vec!["bundled"]);
        assert_eq!(setup.calls.lock().unwrap().len(), 1);
        assert_eq!(last_source(), Some(NativeSource::Outdated));

        // The bundled list has no selectable entries either: unavailable, and the hint is still
        // to upgrade.
        install(
            Some("0.130.0"),
            Vec::new(),
            Some(hidden(models(&["bundled"]))),
        );
        assert_eq!(rows_for_switch(&Ok(login.clone())), NativeRows::Unavailable);
        assert_eq!(last_source(), Some(NativeSource::Outdated));

        // No login and only an all-hidden bundled list: unavailable.
        assert_eq!(
            rows_for_switch(&Err(OfficialSkip::NoLogin)),
            NativeRows::Unavailable
        );
        assert_eq!(
            last_source(),
            Some(NativeSource::Unavailable {
                official: OfficialSkip::NoLogin,
                bundled: BundledSkip::NothingUsable,
            })
        );

        // One selectable row is enough to qualify; hidden rows are kept as is (the official side
        // itself sends them this way).
        let mut mixed = hidden(models(&["codex-auto-review"]));
        mixed.extend(models(&["gpt-6-sol"]));
        install(
            Some("0.160.0"),
            vec![Fetch::Models {
                models: mixed,
                etag: None,
            }],
            None,
        );
        assert_eq!(
            slugs(&rows_for_switch(&Ok(login.clone()))),
            vec!["codex-auto-review", "gpt-6-sol"]
        );
        assert_eq!(last_source(), Some(NativeSource::Fetched));
    }

    #[test]
    fn versions_compare_like_semver() {
        let ordered = [
            "0.60.0",
            "0.140.0",
            "0.159.0-alpha.2",
            "0.159.0-alpha.12.1",
            "0.159.0-beta",
            "0.159.0",
            "0.159.2",
            "0.162.0-alpha.2",
            "0.162.0",
        ];
        for pair in ordered.windows(2) {
            assert_eq!(
                compare_versions(pair[0], pair[1]),
                CmpOrdering::Less,
                "{} < {}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(
            compare_versions("0.160.0+build.7", "0.160.0"),
            CmpOrdering::Equal
        );
    }

    /// People who only installed the desktop app often still have an old CLI on PATH: take the
    /// newer version recorded in Codex threads.
    #[test]
    fn the_newest_codex_in_use_wins() {
        let threads = |versions: &[&str]| versions.iter().map(|v| v.to_string()).collect();
        assert_eq!(
            newest_codex_version(
                Some("0.128.0".to_string()),
                threads(&["0.162.0-alpha.2", "0.159.2", ""])
            ),
            Some("0.162.0-alpha.2".to_string())
        );
        assert_eq!(
            newest_codex_version(Some("0.162.0".to_string()), threads(&["0.162.0-alpha.2"])),
            Some("0.162.0".to_string())
        );
        // It works without a CLI too; unrecognized version numbers do not count.
        assert_eq!(
            newest_codex_version(None, threads(&["0.160.0", "dev", "0.0.0"])),
            Some("0.160.0".to_string())
        );
        assert_eq!(newest_codex_version(None, Vec::new()), None);
    }

    #[test]
    fn thread_versions_come_from_the_most_recently_created_threads() {
        if crate::config::sqlite_unsupported_in_temp_dir() {
            return;
        }
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("state_5.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, created_at INTEGER NOT NULL, \
             cli_version TEXT NOT NULL DEFAULT '');",
        )
        .unwrap();
        // The oldest one is 0.99.0, ranked after the most recent RECENT_THREADS, so it does not
        // count; those without a recorded version do not count.
        conn.execute("INSERT INTO threads VALUES ('old', 0, '0.99.0')", [])
            .unwrap();
        for i in 1..=RECENT_THREADS {
            conn.execute(
                "INSERT INTO threads VALUES (?1, ?2, '0.160.0')",
                rusqlite::params![format!("t{i}"), i],
            )
            .unwrap();
        }
        conn.execute("INSERT INTO threads VALUES ('blank', 999, '')", [])
            .unwrap();
        drop(conn);
        let versions = thread_versions(&db);
        assert_eq!(versions.len(), RECENT_THREADS as usize);
        assert!(versions.iter().all(|v| v == "0.160.0"));

        // Old Codex databases do not have this column: unreadable, but no error.
        let old = dir.path().join("old.sqlite");
        rusqlite::Connection::open(&old)
            .unwrap()
            .execute_batch("CREATE TABLE threads (id TEXT, created_at INTEGER);")
            .unwrap();
        assert!(thread_versions(&old).is_empty());
        assert!(thread_versions(&dir.path().join("missing.sqlite")).is_empty());
    }

    #[test]
    #[serial]
    fn codex_s_own_models_cache_is_never_read() {
        let scope = Scope::new();
        let codex_dir = scope._dir.path().join(".codex");
        std::fs::create_dir_all(&codex_dir).unwrap();
        std::fs::write(
            codex_dir.join("models_cache.json"),
            json!({ "client_version": "0.158.0", "models": models(&["someone-elses"]) })
                .to_string(),
        )
        .unwrap();
        install(Some("0.158.0"), Vec::new(), None);
        let login = OfficialLogin::of(&login("ws", "alice")).unwrap();
        assert_eq!(rows_for_switch(&Ok(login.clone())), NativeRows::Unavailable);
    }
}

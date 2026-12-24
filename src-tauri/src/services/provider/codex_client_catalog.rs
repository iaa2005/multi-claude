//! Whether Codex clients are still using the old model catalog or the file login from before the
//! cache switch, and restarting the daemon after user confirmation.
//!
//! Codex's app-server reads the model catalog only once at startup (codex-rs
//! `app-server/src/model_catalog.rs`: "retained startup model catalog"), then rereads
//! `config.toml` on every request: routing follows the change, the model list does not. Since
//! 0.159 the `codex` TUI connects by default to a managed daemon (`codex app-server
//! --managed-daemon`), which restarts only when Codex is upgraded; closing and reopening `codex`
//! does not reread. The app-server bundled with the desktop app and editor extensions also needs a
//! full reopen to reread.
//!
//! Which catalog a process has read cannot be judged by comparing file times: the engine does not
//! rewrite the file when the content is unchanged, so the time does not move; on exiting
//! MultiClaude the catalog pointer is removed and written back at the next start, so the time
//! changes, yet what an earlier-started process read is exactly the current one. So record the
//! generations of the catalog: from which moment a newly started Codex reads which catalog
//! ([`HISTORY_FILENAME`]). What a process has read is the last generation that began before it
//! started.
//!
//! Processes are only observed, never touched: only after the user confirms in the UI is Codex's
//! own `codex app-server daemon restart` called. The desktop app and editor extensions are not
//! restarted on the user's behalf; we only ask them to quit completely and reopen. The process
//! table is read only on macOS and Linux (`ps`). There is no process table on Windows: the daemon
//! is judged by opening the process according to its own `daemon.pid` and comparing creation
//! times; other app-servers cannot be seen, so this becomes "warn if it changed": if the catalog
//! or file login differs from what the user last confirmed ([`ACK_FILENAME`]), say they may still
//! be using the old one, and record the current one when the user closes the notice. It falls back
//! the same way when `ps` cannot be read.

use std::process::Output;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::codex_config::{
    codex_config_auth_store_mode, extract_codex_auth_user_identity, get_codex_auth_path,
    get_codex_config_dir, get_codex_model_catalog_path, CodexAuthStoreMode,
};
use crate::live::engine::{sha256_hex, DeviceStore};
use crate::live::project::codex::live_catalog_is_ours;

use super::codex_direct::read_config_text;

pub(crate) const HISTORY_FILENAME: &str = "codex-catalog-history.json";
const LOGIN_HISTORY_FILENAME: &str = "codex-login-history.json";
/// The catalog and file login at the user's last confirmation (closing the notice), used when
/// processes cannot be seen.
const ACK_FILENAME: &str = "codex-client-ack.json";
/// Record at most this many generations. Processes started earlier cannot be judged and are
/// treated as old.
const HISTORY_LIMIT: usize = 32;
/// A process start time is only accurate to the second (`ps` etime), and each generation is
/// recorded only after writing finishes: if the start time is within this long of a generation's
/// beginning, treat it as having read the previous one. When in doubt, rather warn once more.
const MARGIN_MS: u64 = 2_000;
/// Newly started Codex does not read MultiClaude's catalog (no catalog pointer, or it points to
/// someone else's catalog).
const NO_CATALOG: &str = "none";
/// Default and upper limit of the daemon's shutdown grace period (codex-rs
/// `app-server-daemon/src/settings.rs`).
const DEFAULT_SHUTDOWN_GRACE_SECS: u64 = 60;
const MAX_SHUTDOWN_GRACE_SECS: u64 = 300;
/// Margin beyond the grace period for starting the new process and waiting for it to be ready
/// (codex-rs's `OPERATION_LOCK_TIMEOUT` also adds 75 seconds to the grace period).
const RESTART_MARGIN: Duration = Duration::from_secs(75);

/// One generation of the catalog: the catalog newly started Codex reads from `since_ms` (Unix
/// milliseconds) on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Generation {
    since_ms: u64,
    fingerprint: String,
}

/// Codex clients that may still be using the old model list or old file login (for the frontend).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleClients {
    /// The managed daemon (the one the `codex` TUI connects to): can be restarted on the user's
    /// behalf.
    pub daemon: bool,
    /// Other app-servers (desktop app, editor extensions): the user has to quit them completely
    /// and reopen.
    pub others: bool,
    /// The file login identity has changed, and processes may still cache the old account. This is
    /// not a confirmation obtained by querying process memory.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auth: bool,
    /// The desktop app and editor extension processes cannot be seen (Windows, or `ps` cannot be
    /// read): `others` only means the catalog or login changed after the user's last confirmation,
    /// without knowing whether they are open. Call [`acknowledge`] when the user closes the
    /// notice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unverified: bool,
}

/// Result of restarting the daemon (for the frontend).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RestartOutcome {
    Restarted,
    /// The daemon is not running, nothing was done: `restart` would start a new one for the user,
    /// and it starts by itself the next time `codex` is opened.
    NotRunning,
}

/// Start times of the running app-servers (Unix milliseconds).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AppServers {
    daemon: Option<u64>,
    others: Vec<u64>,
    /// No process table: an empty `others` does not mean they are not open.
    others_unknown: bool,
}

/// The catalog and file login at the user's last confirmation ([`ACK_FILENAME`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Acknowledged {
    catalog: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    login: Option<String>,
}

/// External dependencies: process table, clock, restart command. Replaced with fakes in tests.
pub(crate) struct Env {
    /// Output of `ps -Ao pid=,etime=,command=`; `None` when unreadable (or on Windows).
    pub process_table: Box<dyn Fn() -> Option<String> + Send + Sync>,
    /// Without a process table, the start time (Unix milliseconds) of the daemon recorded in
    /// `daemon.pid` if it is still alive. Only Windows can check this way; `None` on other
    /// platforms.
    pub daemon_started: Box<dyn Fn() -> Option<u64> + Send + Sync>,
    /// Unix milliseconds.
    pub now_ms: Box<dyn Fn() -> u64 + Send + Sync>,
    /// Runs `codex app-server daemon restart`; the parameter is the timeout.
    pub restart: Box<dyn Fn(Duration) -> Result<Output, String> + Send + Sync>,
}

impl Env {
    fn real() -> Self {
        Self {
            process_table: Box::new(read_process_table),
            daemon_started: Box::new(read_daemon_started),
            now_ms: Box::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis() as u64)
                    .unwrap_or_default()
            }),
            restart: Box::new(run_restart),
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
}

#[cfg(unix)]
fn read_process_table() -> Option<String> {
    // `-ww`: Linux procps also truncates the command line when output is not a terminal.
    let output = std::process::Command::new("ps")
        .args(["-ww", "-Ao", "pid=,etime=,command="])
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| log::debug!("读取进程表失败: {error}"))
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(not(unix))]
fn read_process_table() -> Option<String> {
    None
}

/// Windows: `daemon.pid` records the daemon's pid and creation time (`processStartTime` in
/// codex-rs `backend/pid.rs`, the decimal FILETIME on Windows). Open the process by pid; it counts
/// as running only if it is still running and the creation time also matches (the pid has not been
/// reused by another process), returning its start time.
#[cfg(windows)]
fn read_daemon_started() -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let (pid, recorded) = daemon_record()?;
    // SAFETY: query only; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let zero = || FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero(), zero(), zero(), zero());
    let mut exit_code = 0u32;
    // SAFETY: the handle is valid, and all output parameters point to local variables.
    let queried = unsafe {
        GetExitCodeProcess(handle, &mut exit_code) != 0
            && GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0
    };
    // SAFETY: the handle returned by OpenProcess is closed only this once.
    unsafe { CloseHandle(handle) };
    let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    if !queried || exit_code != STILL_ACTIVE as u32 || created != recorded {
        return None;
    }
    filetime_to_unix_ms(created)
}

#[cfg(not(windows))]
fn read_daemon_started() -> Option<u64> {
    None
}

/// The pid and `processStartTime` (FILETIME on Windows) from `daemon.pid`.
#[cfg(any(windows, test))]
fn daemon_record() -> Option<(u32, u64)> {
    let bytes = std::fs::read(
        get_codex_config_dir()
            .join("app-server-daemon")
            .join("daemon.pid"),
    )
    .ok()?;
    let record: Value = serde_json::from_slice(&bytes).ok()?;
    let pid = u32::try_from(record.get("pid")?.as_u64()?).ok()?;
    let started = record.get("processStartTime")?.as_str()?.parse().ok()?;
    Some((pid, started))
}

/// Converts FILETIME (count of 100 ns units since 1601) to Unix milliseconds.
#[cfg(any(windows, test))]
fn filetime_to_unix_ms(filetime: u64) -> Option<u64> {
    const UNIX_EPOCH_AS_FILETIME_MS: u64 = 11_644_473_600_000;
    (filetime / 10_000).checked_sub(UNIX_EPOCH_AS_FILETIME_MS)
}

fn run_restart(timeout: Duration) -> Result<Output, String> {
    // What gets restarted must be the daemon that reads the config MultiClaude writes (the config
    // directory may be overridden elsewhere).
    let codex_dir = get_codex_config_dir();
    let extra_env = [("CODEX_HOME", codex_dir.to_string_lossy().into_owned())];
    crate::commands::run_detected_tool_command_with_timeout(
        "codex",
        &["app-server", "daemon", "restart"],
        Some(timeout),
        &extra_env,
        &codex_dir,
    )
}

/// Read-modify-write of the history file is done by one thread only (writes and queries record at
/// the same time).
fn history_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn read_history(store: &DeviceStore, filename: &str) -> Vec<Generation> {
    let path = store.file(filename);
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        log::warn!(
            "Codex 客户端状态的变化记录 {} 无法解析，当作空的: {error}",
            path.display()
        );
        Vec::new()
    })
}

/// If the current catalog differs from the last generation, record it as a new one, and return the
/// history after recording. Best effort: if it cannot be written, only log, and record next time
/// (the judgement leans toward "old").
fn record(store: &DeviceStore, fingerprint: &str, now_ms: u64) -> Vec<Generation> {
    record_history(store, HISTORY_FILENAME, fingerprint, now_ms)
}

fn record_history(
    store: &DeviceStore,
    filename: &str,
    fingerprint: &str,
    now_ms: u64,
) -> Vec<Generation> {
    let _guard = history_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut history = read_history(store, filename);
    if history
        .last()
        .is_some_and(|last| last.fingerprint == fingerprint)
    {
        return history;
    }
    history.push(Generation {
        since_ms: now_ms,
        fingerprint: fingerprint.to_string(),
    });
    let excess = history.len().saturating_sub(HISTORY_LIMIT);
    history.drain(..excess);
    if let Err(error) = crate::config::write_json_file(&store.file(filename), &history) {
        log::warn!("记录 Codex 客户端状态的变化失败: {error}");
    }
    history
}

/// The catalog a newly started Codex would read now: the hash of the file content when the top
/// level of `config.toml` points to MultiClaude's catalog, otherwise [`NO_CATALOG`].
fn current_fingerprint() -> String {
    if !live_catalog_is_ours(&read_config_text()) {
        return NO_CATALOG.to_string();
    }
    std::fs::read(get_codex_model_catalog_path())
        .map(|bytes| sha256_hex(&bytes))
        .unwrap_or_else(|_| NO_CATALOG.to_string())
}

/// Records the catalog and file login identity a newly started Codex would read. Called once after
/// every write of client files (direct, entering/leaving the proxy, adding/removing Stack, writing
/// back on exit) and after attaching at startup.
pub(crate) fn observe(store: &DeviceStore) {
    let now = (env().now_ms)();
    record(store, &current_fingerprint(), now);
    if let Some(login) = current_login_fingerprint() {
        record_history(store, LOGIN_HISTORY_FILENAME, &login, now);
    }
}

/// Tracks only the stable identity in file storage; does not persist tokens, and does not misjudge
/// token rotation as an account switch. The actual identity for keyring/auto/ephemeral cannot be
/// inferred from auth.json and is left to their own login flows.
fn current_login_fingerprint() -> Option<String> {
    if codex_config_auth_store_mode(&read_config_text()) != CodexAuthStoreMode::File {
        return None;
    }
    let bytes = std::fs::read(get_codex_auth_path()).ok()?;
    let auth: Value = serde_json::from_slice(&bytes).ok()?;
    let account = auth.pointer("/tokens/account_id")?.as_str()?;
    if account.trim().is_empty() {
        return None;
    }
    let user = extract_codex_auth_user_identity(&auth);
    Some(sha256_hex(&serde_json::to_vec(&(account, user)).ok()?))
}

/// Clients that may cache an old account or catalog. `check_catalog` only affects the catalog; the
/// account check is not restricted by mode. It reads the process table and must be called on the
/// blocking thread pool; it does not query the processes' actual authentication, nor restart
/// automatically.
pub(crate) fn stale_clients(store: &DeviceStore, check_catalog: bool) -> Option<StaleClients> {
    let env = env();
    let current = current_fingerprint();
    // Record once while at it: covers the case where the catalog was changed outside MultiClaude.
    let history = record(store, &current, (env.now_ms)());
    let servers = probe(&env);
    let mut stale = if check_catalog {
        judge(&history, &current, &servers)
    } else {
        None
    };
    let login = current_login_fingerprint();
    if let Some(login) = &login {
        let history = record_history(store, LOGIN_HISTORY_FILENAME, login, (env.now_ms)());
        // The first observation is not an account switch; we cannot claim a process cached
        // another account just because it started before MultiClaude was installed.
        if history.len() > 1 {
            if let Some(auth_stale) = judge(&history, login, &servers) {
                let clients = stale.get_or_insert(StaleClients {
                    daemon: false,
                    others: false,
                    auth: false,
                    unverified: false,
                });
                clients.daemon |= auth_stale.daemon;
                clients.others |= auth_stale.others;
                clients.auth = true;
            }
        }
    }
    if servers.others_unknown {
        let ack = acknowledged(store, &current, login.as_deref());
        let catalog_changed = check_catalog && ack.catalog != current;
        // Not being a file login at confirmation time (no identity recorded) does not count as an
        // account switch, same as the first observation.
        let login_changed =
            matches!((&ack.login, &login), (Some(before), Some(now)) if before != now);
        if catalog_changed || login_changed {
            let clients = stale.get_or_insert(StaleClients {
                daemon: false,
                others: false,
                auth: false,
                unverified: false,
            });
            clients.others = true;
            clients.unverified = true;
            clients.auth |= login_changed;
        }
    }
    stale
}

/// The catalog and login the user last confirmed when processes cannot be seen. If never
/// confirmed, treat the current one as confirmed: no notice the first time after install or
/// upgrade, and we cannot claim open clients still use the old one just because a switch happened
/// in the past.
fn acknowledged(store: &DeviceStore, catalog: &str, login: Option<&str>) -> Acknowledged {
    let _guard = history_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = store.file(ACK_FILENAME);
    if let Some(mut ack) = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Acknowledged>(&bytes).ok())
    {
        // There was no file login yet at confirmation: the first login seen becomes the baseline
        // (logging in is not an account switch), and only a later change triggers a notice.
        if ack.login.is_none() && login.is_some() {
            ack.login = login.map(str::to_string);
            write_ack(store, &ack);
        }
        return ack;
    }
    let ack = Acknowledged {
        catalog: catalog.to_string(),
        login: login.map(str::to_string),
    };
    write_ack(store, &ack);
    ack
}

/// Which catalog and login the notice refers to (for the frontend): after the user closes the
/// notice, only a change in this value (catalog or login changed again) is a new notice to show
/// again.
pub(crate) fn revision() -> String {
    sha256_hex(
        format!(
            "{}\n{:?}",
            current_fingerprint(),
            current_login_fingerprint()
        )
        .as_bytes(),
    )
}

/// The user closes the "may still be using the old one" notice: record the current catalog and
/// login, do not warn for the same one again, only after another change.
pub(crate) fn acknowledge(store: &DeviceStore) {
    let ack = Acknowledged {
        catalog: current_fingerprint(),
        login: current_login_fingerprint(),
    };
    let _guard = history_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    write_ack(store, &ack);
}

fn write_ack(store: &DeviceStore, ack: &Acknowledged) {
    if let Err(error) = crate::config::write_json_file(&store.file(ACK_FILENAME), ack) {
        log::warn!("记录 Codex 客户端提示的确认失败: {error}");
    }
}

fn judge(history: &[Generation], current: &str, servers: &AppServers) -> Option<StaleClients> {
    let daemon = servers
        .daemon
        .is_some_and(|started| is_stale(history, current, started));
    let others = servers
        .others
        .iter()
        .any(|&started| is_stale(history, current, started));
    (daemon || others).then_some(StaleClients {
        daemon,
        others,
        auth: false,
        unverified: false,
    })
}

/// Whether a process started at `started_ms` read a different catalog. For one earlier than the
/// first recorded generation that cannot be judged: if MultiClaude's catalog is not being read now
/// ([`NO_CATALOG`]), treat it as new, otherwise direct users who never used the proxy would also
/// be flagged; treat the rest as old.
fn is_stale(history: &[Generation], current: &str, started_ms: u64) -> bool {
    history
        .iter()
        .rev()
        .find(|generation| generation.since_ms.saturating_add(MARGIN_MS) <= started_ms)
        .map_or(current != NO_CATALOG, |generation| {
            generation.fingerprint != current
        })
}

fn probe(env: &Env) -> AppServers {
    let Some(table) = (env.process_table)() else {
        return AppServers {
            daemon: (env.daemon_started)(),
            others: Vec::new(),
            others_unknown: true,
        };
    };
    let plugins = format!("{}/", get_codex_config_dir().join("plugins").display());
    classify(&table, daemon_pid(), &plugins, (env.now_ms)())
}

/// The pid recorded by the daemon itself (`<Codex directory>/app-server-daemon/daemon.pid`).
fn daemon_pid() -> Option<u32> {
    let path = get_codex_config_dir()
        .join("app-server-daemon")
        .join("daemon.pid");
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .get("pid")?
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
}

/// Picks app-servers from the process table. A daemon requires the pid to match `daemon.pid` and
/// the command line to still be `--managed-daemon` (guards against the pid being reused by another
/// process); daemons of other config directories do not count. Those under `plugins_dir` belong to
/// the Chrome extension, have no model picker and do not count.
fn classify(table: &str, daemon_pid: Option<u32>, plugins_dir: &str, now_ms: u64) -> AppServers {
    let mut servers = AppServers::default();
    for line in table.lines() {
        let Some((pid, elapsed_secs, command)) = split_row(line) else {
            continue;
        };
        let Some(role) = app_server_role(command) else {
            continue;
        };
        let started = now_ms.saturating_sub(elapsed_secs.saturating_mul(1000));
        match role {
            Role::Daemon if Some(pid) == daemon_pid => servers.daemon = Some(started),
            Role::Daemon => {}
            Role::Other if command.starts_with(plugins_dir) => {}
            Role::Other => servers.others.push(started),
        }
    }
    servers
}

/// One `pid etime command` line.
fn split_row(line: &str) -> Option<(u32, u64, &str)> {
    let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
    let (etime, command) = rest.trim_start().split_once(char::is_whitespace)?;
    Some((pid.parse().ok()?, parse_etime(etime)?, command.trim_start()))
}

/// `ps` etime: `[[dd-]hh:]mm:ss`, converted to seconds.
fn parse_etime(value: &str) -> Option<u64> {
    let (days, clock) = match value.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, value),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let mut secs = 0u64;
    for part in parts {
        secs = secs * 60 + part.parse::<u64>().ok()?;
    }
    Some(days * 86_400 + secs)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Daemon,
    Other,
}

/// `…/codex [-c key=value …] app-server …` is an app-server; `app-server daemon …` and `app-server
/// proxy` are subcommands that manage the daemon and do not read the model catalog. The command
/// line is joined by `ps` with spaces, and spaces in paths cannot be told apart, so first find the
/// executable name `codex`, then look at the arguments after it.
fn app_server_role(command: &str) -> Option<Role> {
    let mut words = after_codex_executable(command)?.split_whitespace();
    let subcommand = loop {
        match words.next()? {
            "-c" | "--config" => {
                words.next()?;
            }
            flag if flag.starts_with('-') => {}
            word => break word,
        }
    };
    if subcommand != "app-server" {
        return None;
    }
    let rest: Vec<&str> = words.collect();
    if matches!(rest.first(), Some(&"daemon") | Some(&"proxy")) {
        return None;
    }
    Some(if rest.contains(&"--managed-daemon") {
        Role::Daemon
    } else {
        Role::Other
    })
}

/// The part of the command line after the executable `codex` (`codex` or `…/codex`).
fn after_codex_executable(command: &str) -> Option<&str> {
    const NAME: &str = "codex";
    let mut from = 0;
    while let Some(found) = command[from..].find(NAME) {
        let start = from + found;
        let end = start + NAME.len();
        let rest = &command[end..];
        if (start == 0 || command[..start].ends_with('/'))
            && (rest.is_empty() || rest.starts_with(' '))
        {
            return Some(rest);
        }
        from = end;
    }
    None
}

/// Restarts the managed daemon after user confirmation: Codex's own `codex app-server daemon
/// restart`, which first waits for the running tasks in the daemon to wrap up (at most one grace
/// period), then starts a new one. Does nothing if the daemon is not running.
pub(crate) fn restart_daemon() -> Result<RestartOutcome, String> {
    let env = env();
    if probe(&env).daemon.is_none() {
        return Ok(RestartOutcome::NotRunning);
    }
    let output = (env.restart)(restart_timeout())?;
    let stdout = crate::commands::decode_command_output(&output.stdout);
    if !output.status.success() {
        let stderr = crate::commands::decode_command_output(&output.stderr);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return Err(if detail.is_empty() {
            "重启 Codex 守护进程失败 (Failed to restart the Codex daemon)".to_string()
        } else {
            format!("重启 Codex 守护进程失败 (Failed to restart the Codex daemon): {detail}")
        });
    }
    Ok(match lifecycle_status(&stdout).as_deref() {
        Some("notRunning") => RestartOutcome::NotRunning,
        _ => RestartOutcome::Restarted,
    })
}

/// The `codex app-server daemon` subcommands print a JSON on the last line of stdout (codex-rs
/// `LifecycleOutput`).
fn lifecycle_status(stdout: &str) -> Option<String> {
    let line = stdout.lines().rev().find(|line| !line.trim().is_empty())?;
    serde_json::from_str::<Value>(line.trim())
        .ok()?
        .get("status")?
        .as_str()
        .map(str::to_string)
}

/// The daemon's shutdown grace period (`shutdownGraceSeconds` in `<Codex
/// directory>/app-server-daemon/settings.json`) plus the margin for starting the new process.
fn restart_timeout() -> Duration {
    let grace = std::fs::read(
        get_codex_config_dir()
            .join("app-server-daemon")
            .join("settings.json"),
    )
    .ok()
    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    .and_then(|settings| settings.get("shutdownGraceSeconds")?.as_u64())
    .unwrap_or(DEFAULT_SHUTDOWN_GRACE_SECS)
    .min(MAX_SHUTDOWN_GRACE_SECS);
    Duration::from_secs(grace) + RESTART_MARGIN
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    const DAEMON: &str =
        "/Users/me/.codex/packages/app-server-daemon/releases/0.159.2-aarch64-apple-darwin/bin/codex";

    /// Temporary home (the history file and Codex directory both live here); restores the real
    /// dependencies at the end.
    struct Scope {
        dir: tempfile::TempDir,
        saved: Option<std::ffi::OsString>,
    }

    impl Scope {
        fn new() -> Self {
            let dir = tempfile::TempDir::new().unwrap();
            let saved = std::env::var_os("CC_SWITCH_TEST_HOME");
            std::env::set_var("CC_SWITCH_TEST_HOME", dir.path());
            std::fs::create_dir_all(get_codex_config_dir()).unwrap();
            Self { dir, saved }
        }

        fn store(&self) -> DeviceStore {
            DeviceStore::at(self.dir.path().join(".cc-switch"))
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

    fn generation(since_ms: u64, fingerprint: &str) -> Generation {
        Generation {
            since_ms,
            fingerprint: fingerprint.to_string(),
        }
    }

    /// Fake clock and process table: `clock` is now (Unix milliseconds), `table` is the `ps`
    /// output.
    fn fake_env(clock: Arc<AtomicU64>, table: Arc<Mutex<String>>, restarted: Arc<AtomicBool>) {
        let now = clock.clone();
        set_test_env(Env {
            process_table: Box::new(move || Some(table.lock().unwrap().clone())),
            daemon_started: Box::new(|| None),
            now_ms: Box::new(move || now.load(Ordering::SeqCst)),
            restart: Box::new(move |_| {
                restarted.store(true, Ordering::SeqCst);
                Ok(success(r#"{"status":"restarted","pid":1}"#))
            }),
        });
    }

    /// Environment without a visible process table (Windows): `daemon` is the daemon start time
    /// looked up by `daemon.pid`.
    fn fake_env_without_table(
        clock: Arc<AtomicU64>,
        daemon: Arc<Mutex<Option<u64>>>,
        restarted: Arc<AtomicBool>,
    ) {
        let now = clock.clone();
        set_test_env(Env {
            process_table: Box::new(|| None),
            daemon_started: Box::new(move || *daemon.lock().unwrap()),
            now_ms: Box::new(move || now.load(Ordering::SeqCst)),
            restart: Box::new(move |_| {
                restarted.store(true, Ordering::SeqCst);
                Ok(success(r#"{"status":"restarted","pid":1}"#))
            }),
        });
    }

    fn write_file_login(account: &str) {
        std::fs::write(
            get_codex_config_dir().join("auth.json"),
            serde_json::json!({"tokens": {"account_id": account, "access_token": "token"}})
                .to_string(),
        )
        .unwrap();
    }

    fn unverified(daemon: bool, auth: bool) -> Option<StaleClients> {
        Some(StaleClients {
            daemon,
            others: true,
            auth,
            unverified: true,
        })
    }

    #[cfg(unix)]
    fn success(stdout: &str) -> Output {
        use std::os::unix::process::ExitStatusExt;
        Output {
            status: std::process::ExitStatus::from_raw(0),
            stdout: format!("{stdout}\n").into_bytes(),
            stderr: Vec::new(),
        }
    }

    #[cfg(windows)]
    fn success(stdout: &str) -> Output {
        use std::os::windows::process::ExitStatusExt;
        Output {
            status: std::process::ExitStatus::from_raw(0),
            stdout: format!("{stdout}\n").into_bytes(),
            stderr: Vec::new(),
        }
    }

    fn write_daemon_pid(pid: u32) {
        let dir = get_codex_config_dir().join("app-server-daemon");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("daemon.pid"), format!(r#"{{"pid":{pid}}}"#)).unwrap();
    }

    /// Makes newly started Codex read MultiClaude's catalog (`catalog` is the catalog content);
    /// `None` removes the pointer.
    fn point_at_catalog(catalog: Option<&str>) {
        let config = get_codex_config_dir().join("config.toml");
        match catalog {
            Some(content) => {
                std::fs::write(
                    &config,
                    "openai_base_url = \"http://127.0.0.1:15721/v1\"\nmodel_catalog_json = \"cc-switch-model-catalog.json\"\n",
                )
                .unwrap();
                std::fs::write(get_codex_model_catalog_path(), content).unwrap();
            }
            None => std::fs::write(&config, "model = \"gpt-6-astra\"\n").unwrap(),
        }
    }

    #[test]
    fn parses_etime() {
        assert_eq!(parse_etime("05:03"), Some(303));
        assert_eq!(parse_etime("02:53:10"), Some(2 * 3600 + 53 * 60 + 10));
        assert_eq!(parse_etime("3-01:02:03"), Some(3 * 86_400 + 3723));
        assert_eq!(
            parse_etime("02-11:19:30"),
            Some(2 * 86_400 + 11 * 3600 + 19 * 60 + 30)
        );
        assert_eq!(parse_etime("12"), None);
        assert_eq!(parse_etime("a:b"), None);
    }

    #[test]
    fn classifies_app_servers() {
        let table = [
            format!("35946 02-11:19:30 {DAEMON} app-server daemon pid-update-loop"),
            format!("59013       07:19 {DAEMON} app-server --listen unix:// --managed-daemon"),
            // Daemon of another config directory: the pid does not match, does not count.
            format!("70000       00:10 {DAEMON} app-server --listen unix:// --managed-daemon"),
            "62347       04:57 /Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex -c features.code_mode_host=true app-server --analytics-default-enabled -c plugins.codex-app-tools@openai-bundled.mcp_servers.codex_app.enabled=true".to_string(),
            "83919    02:11:54 /Users/me/.codex/plugins/.plugin-appserver/codex-cli/CodexCLI.app/Contents/MacOS/codex app-server --analytics-default-enabled".to_string(),
            "81234       01:00 /Users/me/Library/Application Support/Code/User/globalStorage/openai.chatgpt/bin/codex app-server".to_string(),
            "90000       00:05 /opt/homebrew/bin/codex app-server proxy".to_string(),
            "91000       00:05 /opt/homebrew/bin/codex --no-daemon".to_string(),
            "92000       00:05 /usr/bin/vim /Users/me/.codex/config.toml".to_string(),
            "93000       00:05 /Users/me/codex-tools/run app-server".to_string(),
        ]
        .join("\n");
        let now = 10_000_000;
        let servers = classify(&table, Some(59013), "/Users/me/.codex/plugins/", now);
        assert_eq!(servers.daemon, Some(now - 439_000));
        assert_eq!(servers.others, vec![now - 297_000, now - 60_000]);
        // The process daemon.pid points to is not the daemon (pid was reused): does not count as
        // the daemon.
        assert_eq!(
            classify(&table, Some(62347), "/Users/me/.codex/plugins/", now).daemon,
            None
        );
    }

    #[test]
    fn judges_by_generation_started_before() {
        let history = [generation(1_000_000, "a"), generation(2_000_000, "b")];
        // Started after b: what it read is the current one.
        assert!(!is_stale(&history, "b", 2_000_000 + MARGIN_MS));
        // Within the margin of b's start: treat it as having read a.
        assert!(is_stale(&history, "b", 2_000_000 + MARGIN_MS - 1));
        assert!(is_stale(&history, "b", 1_500_000));
        // Earlier than the first generation: cannot be judged, treated as old.
        assert!(is_stale(&history, "b", 500_000));
        // MultiClaude's catalog is not being read now: those earlier than the first generation
        // are treated as new; those started while on our catalog are still old.
        let history = [
            generation(1_000_000, "a"),
            generation(2_000_000, NO_CATALOG),
        ];
        assert!(!is_stale(&history, NO_CATALOG, 500_000));
        assert!(is_stale(&history, NO_CATALOG, 1_500_000));
        // Switching back and forth: a → b → a, a process started at the first a read exactly the
        // current one.
        let history = [
            generation(1_000_000, "a"),
            generation(2_000_000, "b"),
            generation(3_000_000, "a"),
        ];
        assert!(!is_stale(&history, "a", 1_500_000));
        assert!(is_stale(&history, "a", 2_500_000));
    }

    #[test]
    #[serial]
    fn records_only_changes_and_trims() {
        let scope = Scope::new();
        let store = scope.store();
        assert_eq!(record(&store, "a", 1).len(), 1);
        assert_eq!(record(&store, "a", 2), vec![generation(1, "a")]);
        for step in 0..40u64 {
            record(&store, &format!("f{step}"), 10 + step);
        }
        let history = read_history(&store, HISTORY_FILENAME);
        assert_eq!(history.len(), HISTORY_LIMIT);
        assert_eq!(history.last(), Some(&generation(49, "f39")));
        assert_eq!(history.first(), Some(&generation(18, "f8")));
    }

    #[test]
    #[serial]
    fn fingerprint_follows_the_catalog_pointer() {
        let _scope = Scope::new();
        assert_eq!(current_fingerprint(), NO_CATALOG);
        point_at_catalog(Some("{\"models\":[]}"));
        let fingerprint = current_fingerprint();
        assert_eq!(fingerprint, sha256_hex(b"{\"models\":[]}"));
        // Points to someone else's catalog: newly started Codex does not read MultiClaude's
        // catalog.
        std::fs::write(
            get_codex_config_dir().join("config.toml"),
            "model_catalog_json = \"/elsewhere/models.json\"\n",
        )
        .unwrap();
        assert_eq!(current_fingerprint(), NO_CATALOG);
        point_at_catalog(None);
        assert_eq!(current_fingerprint(), NO_CATALOG);
    }

    /// Enter Stack → daemon starts → exit MultiClaude (pointer removed) → reopen (same catalog
    /// written back): the daemon read exactly the current one, no notice. A daemon restarted while
    /// we were exited read a config without a catalog and needs a notice.
    #[test]
    #[serial]
    fn quitting_and_reopening_cc_switch_is_not_stale() {
        let scope = Scope::new();
        let store = scope.store();
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let table = Arc::new(Mutex::new(String::new()));
        fake_env(
            clock.clone(),
            table.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        let daemon_row = |elapsed: &str| {
            format!("59013 {elapsed} {DAEMON} app-server --listen unix:// --managed-daemon")
        };
        write_daemon_pid(59013);

        point_at_catalog(Some("stack"));
        observe(&store);
        // The daemon starts 10 seconds after entering Stack.
        clock.store(1_010_000, Ordering::SeqCst);
        *table.lock().unwrap() = daemon_row("00:00");
        clock.store(1_060_000, Ordering::SeqCst);
        *table.lock().unwrap() = daemon_row("00:50");
        assert_eq!(stale_clients(&store, true), None);

        // Exit MultiClaude and reopen one minute later.
        point_at_catalog(None);
        observe(&store);
        clock.store(1_120_000, Ordering::SeqCst);
        point_at_catalog(Some("stack"));
        observe(&store);
        *table.lock().unwrap() = daemon_row("01:50");
        assert_eq!(stale_clients(&store, true), None);

        // The catalog changed (Stack added/removed): the daemon still holds the old one.
        clock.store(1_200_000, Ordering::SeqCst);
        point_at_catalog(Some("stack + kimi"));
        observe(&store);
        *table.lock().unwrap() = daemon_row("03:10");
        assert_eq!(
            stale_clients(&store, true),
            Some(StaleClients {
                daemon: true,
                others: false,
                auth: false,
                unverified: false
            })
        );

        // The daemon was restarted while we were exited (e.g. Codex auto-upgrade).
        point_at_catalog(None);
        observe(&store);
        clock.store(1_300_000, Ordering::SeqCst);
        *table.lock().unwrap() = daemon_row("00:30");
        clock.store(1_400_000, Ordering::SeqCst);
        point_at_catalog(Some("stack + kimi"));
        observe(&store);
        *table.lock().unwrap() = daemon_row("02:10");
        assert_eq!(
            stale_clients(&store, true),
            Some(StaleClients {
                daemon: true,
                others: false,
                auth: false,
                unverified: false
            })
        );
    }

    #[test]
    #[serial]
    fn desktop_app_servers_are_reported_separately() {
        let scope = Scope::new();
        let store = scope.store();
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let table = Arc::new(Mutex::new(String::new()));
        fake_env(
            clock.clone(),
            table.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        point_at_catalog(Some("old"));
        observe(&store);
        clock.store(1_100_000, Ordering::SeqCst);
        point_at_catalog(Some("new"));
        observe(&store);
        clock.store(1_200_000, Ordering::SeqCst);
        // The desktop app started while on the old catalog; the daemon is not running.
        *table.lock().unwrap() =
            "62347 02:30 /Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex -c features.code_mode_host=true app-server".to_string();
        assert_eq!(
            stale_clients(&store, true),
            Some(StaleClients {
                daemon: false,
                others: true,
                auth: false,
                unverified: false
            })
        );
        // Still warn after the pointer is removed: the desktop app still holds MultiClaude's old
        // catalog, while a newly started Codex reads the built-in list.
        point_at_catalog(None);
        assert_eq!(
            stale_clients(&store, true),
            Some(StaleClients {
                daemon: false,
                others: true,
                auth: false,
                unverified: false
            })
        );
    }

    #[test]
    #[serial]
    fn account_switch_is_reported_without_a_catalog_and_refresh_is_not() {
        let scope = Scope::new();
        let store = scope.store();
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let table = Arc::new(Mutex::new(String::new()));
        let restarted = Arc::new(AtomicBool::new(false));
        fake_env(clock.clone(), table.clone(), restarted.clone());
        point_at_catalog(None);
        let auth = |account: &str, token: &str| {
            std::fs::write(
                get_codex_config_dir().join("auth.json"),
                serde_json::json!({"tokens": {"account_id": account, "access_token": token}})
                    .to_string(),
            )
            .unwrap();
        };
        auth("a", "old-token");
        observe(&store);
        clock.store(1_100_000, Ordering::SeqCst);
        *table.lock().unwrap() = "62347 01:30 /opt/bin/codex app-server".to_string();
        assert_eq!(
            stale_clients(&store, true),
            None,
            "initial observation is not a switch"
        );
        auth("a", "refreshed-token");
        observe(&store);
        assert_eq!(
            stale_clients(&store, true),
            None,
            "token refresh is not an account switch"
        );

        auth("b", "target-token");
        observe(&store);
        assert!(
            stale_clients(&store, true).is_some(),
            "the running server still caches account a"
        );
        assert!(
            !restarted.load(Ordering::SeqCst),
            "observing must not restart anything"
        );
        clock.store(1_200_000, Ordering::SeqCst);
        *table.lock().unwrap() = "62347 00:30 /opt/bin/codex app-server".to_string();
        assert_eq!(
            stale_clients(&store, true),
            None,
            "a new server reads account b"
        );
        // Switch back to a: the process that first read a does not need a restart, the one that
        // read b does.
        auth("a", "another-token");
        observe(&store);
        *table.lock().unwrap() = "62347 03:10 /opt/bin/codex app-server".to_string();
        assert_eq!(stale_clients(&store, false), None);
        *table.lock().unwrap() = "62347 00:30 /opt/bin/codex app-server".to_string();
        let notice = stale_clients(&store, false).unwrap();
        assert!(notice.auth && notice.others && !notice.daemon);
        write_daemon_pid(59013);
        *table.lock().unwrap() = format!("59013 00:30 {DAEMON} app-server --managed-daemon");
        let notice = stale_clients(&store, false).unwrap();
        assert!(notice.auth && notice.daemon && !notice.others);
        assert!(!restarted.load(Ordering::SeqCst));
        for mode in ["keyring", "auto", "ephemeral"] {
            std::fs::write(
                get_codex_config_dir().join("config.toml"),
                format!("cli_auth_credentials_store = \"{mode}\"\n"),
            )
            .unwrap();
            assert_eq!(
                stale_clients(&store, false),
                None,
                "{mode} is not file auth"
            );
        }
    }

    #[test]
    #[serial]
    fn file_login_fingerprint_separates_users_in_the_same_workspace() {
        use base64::Engine;
        let scope = Scope::new();
        point_at_catalog(None);
        let login = |user: &str| {
            let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(serde_json::json!({"sub": user}).to_string());
            std::fs::write(
                get_codex_auth_path(),
                serde_json::json!({"tokens": {
                    "account_id": "shared-workspace",
                    "id_token": format!("eyJhbGciOiJub25lIn0.{claims}.synthetic"),
                    "access_token": "not-persisted"
                }})
                .to_string(),
            )
            .unwrap();
        };
        login("a");
        let first = current_login_fingerprint().unwrap();
        observe(&scope.store());
        login("b");
        assert_ne!(current_login_fingerprint().unwrap(), first);
        let history = std::fs::read_to_string(scope.store().file(LOGIN_HISTORY_FILENAME)).unwrap();
        assert!(!history.contains("not-persisted"));
        assert!(!history.contains("shared-workspace"));
    }

    #[test]
    #[serial]
    fn restart_skips_when_the_daemon_is_not_running() {
        let _scope = Scope::new();
        let restarted = Arc::new(AtomicBool::new(false));
        let table = Arc::new(Mutex::new(String::new()));
        fake_env(
            Arc::new(AtomicU64::new(1_000_000)),
            table.clone(),
            restarted.clone(),
        );
        assert_eq!(restart_daemon(), Ok(RestartOutcome::NotRunning));
        assert!(!restarted.load(Ordering::SeqCst));

        write_daemon_pid(59013);
        *table.lock().unwrap() =
            format!("59013 07:19 {DAEMON} app-server --listen unix:// --managed-daemon");
        assert_eq!(restart_daemon(), Ok(RestartOutcome::Restarted));
        assert!(restarted.load(Ordering::SeqCst));
    }

    #[test]
    #[serial]
    fn without_a_process_table_changes_since_the_last_acknowledgement_are_reported() {
        let scope = Scope::new();
        let store = scope.store();
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let daemon = Arc::new(Mutex::new(None));
        fake_env_without_table(clock.clone(), daemon, Arc::new(AtomicBool::new(false)));
        point_at_catalog(Some("a"));
        observe(&store);
        // First check: never confirmed, treat the current one as confirmed, no notice.
        assert_eq!(stale_clients(&store, true), None);

        clock.store(1_100_000, Ordering::SeqCst);
        point_at_catalog(Some("b"));
        observe(&store);
        assert_eq!(stale_clients(&store, true), unverified(false, false));
        // Do not check the catalog when the route provider manages the catalog itself.
        assert_eq!(stale_clients(&store, false), None);

        // The user closes the notice: no more notices for the same one.
        acknowledge(&store);
        assert_eq!(stale_clients(&store, true), None);

        // Removing the pointer is also a change: open clients still hold MultiClaude's catalog.
        point_at_catalog(None);
        observe(&store);
        assert_eq!(stale_clients(&store, true), unverified(false, false));
        acknowledge(&store);

        // Exiting MultiClaude removes it and restarting writes back the same one: in the end it
        // equals the one at confirmation, no notice.
        point_at_catalog(Some("b"));
        observe(&store);
        point_at_catalog(None);
        observe(&store);
        assert_eq!(stale_clients(&store, true), None);
    }

    #[test]
    #[serial]
    fn without_a_process_table_the_daemon_is_judged_by_its_start_time() {
        let scope = Scope::new();
        let store = scope.store();
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let daemon = Arc::new(Mutex::new(None));
        fake_env_without_table(
            clock.clone(),
            daemon.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        point_at_catalog(Some("a"));
        observe(&store);
        clock.store(1_100_000, Ordering::SeqCst);
        // The daemon started at a.
        *daemon.lock().unwrap() = Some(1_050_000);
        assert_eq!(stale_clients(&store, true), None);

        clock.store(1_200_000, Ordering::SeqCst);
        point_at_catalog(Some("b"));
        observe(&store);
        assert_eq!(stale_clients(&store, true), unverified(true, false));

        // The user closes the notice: the desktop part no longer warns, the daemon is still old.
        acknowledge(&store);
        assert_eq!(
            stale_clients(&store, true),
            Some(StaleClients {
                daemon: true,
                others: false,
                auth: false,
                unverified: false
            })
        );
        // After the daemon restart: what it read is the current one.
        *daemon.lock().unwrap() = Some(1_300_000);
        clock.store(1_400_000, Ordering::SeqCst);
        assert_eq!(stale_clients(&store, true), None);
    }

    #[test]
    #[serial]
    fn without_a_process_table_an_account_switch_is_reported_but_a_first_login_is_not() {
        let scope = Scope::new();
        let store = scope.store();
        let clock = Arc::new(AtomicU64::new(1_000_000));
        fake_env_without_table(
            clock.clone(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        point_at_catalog(None);
        // There was no file login yet at the first check: a later login does not count as an
        // account switch, but it must be recorded so that changing accounts again can warn.
        assert_eq!(stale_clients(&store, true), None);
        write_file_login("a");
        observe(&store);
        assert_eq!(stale_clients(&store, true), None);

        write_file_login("b");
        observe(&store);
        assert_eq!(stale_clients(&store, true), unverified(false, true));
        acknowledge(&store);
        assert_eq!(stale_clients(&store, true), None);
    }

    #[test]
    #[serial]
    fn without_a_process_table_restart_needs_a_live_daemon() {
        let _scope = Scope::new();
        let restarted = Arc::new(AtomicBool::new(false));
        let daemon = Arc::new(Mutex::new(None));
        fake_env_without_table(
            Arc::new(AtomicU64::new(1_000_000)),
            daemon.clone(),
            restarted.clone(),
        );
        // `codex app-server daemon restart` starts a new one when the daemon is not running: do
        // not call it.
        assert_eq!(restart_daemon(), Ok(RestartOutcome::NotRunning));
        assert!(!restarted.load(Ordering::SeqCst));

        *daemon.lock().unwrap() = Some(900_000);
        assert_eq!(restart_daemon(), Ok(RestartOutcome::Restarted));
        assert!(restarted.load(Ordering::SeqCst));
    }

    #[test]
    #[serial]
    fn the_revision_changes_with_the_catalog_and_the_login() {
        let _scope = Scope::new();
        point_at_catalog(Some("{\"models\":[1]}"));
        let first = revision();
        assert_eq!(revision(), first, "same catalog, same notice");

        point_at_catalog(Some("{\"models\":[2]}"));
        let second = revision();
        assert_ne!(second, first, "the catalog changed again");

        write_file_login("a");
        assert_ne!(revision(), second, "the login changed");
    }

    #[test]
    #[serial]
    fn reads_the_daemon_record_and_converts_filetime() {
        let _scope = Scope::new();
        assert_eq!(daemon_record(), None);
        let dir = get_codex_config_dir().join("app-server-daemon");
        std::fs::create_dir_all(&dir).unwrap();
        // 2026-10-10T00:00:00Z
        std::fs::write(
            dir.join("daemon.pid"),
            r#"{"pid":4242,"processStartTime":"134360640000000000"}"#,
        )
        .unwrap();
        assert_eq!(daemon_record(), Some((4242, 134_360_640_000_000_000)));
        assert_eq!(
            filetime_to_unix_ms(134_360_640_000_000_000),
            Some(1_791_590_400_000)
        );
        assert_eq!(filetime_to_unix_ms(0), None);
        // On Unix processStartTime is the lstart text of `ps`, not a number: not recognized.
        std::fs::write(
            dir.join("daemon.pid"),
            r#"{"pid":4242,"processStartTime":"Sat Oct 10 08:00:00 2026"}"#,
        )
        .unwrap();
        assert_eq!(daemon_record(), None);
    }

    #[test]
    fn reads_the_lifecycle_status() {
        assert_eq!(
            lifecycle_status("warning: x\n{\"status\":\"restarted\",\"pid\":1}\n\n").as_deref(),
            Some("restarted")
        );
        assert_eq!(lifecycle_status("not json"), None);
    }
}

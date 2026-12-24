//! `live-state.json`: the client file state of each app on this device.
//!
//! - `mode`, `attached`, `proxy_route`, `contract`: direct / proxy mode (`mode::controller`);
//! - `written`: what MultiClaude last wrote into client files and must later delete according to
//!   the record (Grok's model tables);
//! - `stack`: Stack models of proxy mode (`mode::stack`);
//! - `pending`: the intent written by a client file operation before publishing, recording per
//!   file the hashes before and after the write and the prepared temp file, used after a crash to
//!   roll forward or discard (`mode::operation`).
//!
//! Unrecognized fields are preserved as is on read and write.
//!
//! The file is device-local (0600, not synced); see [`DeviceStore`] for the path.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::stage_write;
use crate::error::AppError;
use crate::live::engine::DeviceStore;

pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveState {
    #[serde(default = "state_version")]
    pub version: u32,
    #[serde(default)]
    pub apps: BTreeMap<String, AppLiveState>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn state_version() -> u32 {
    STATE_VERSION
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            apps: BTreeMap::new(),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Direct,
    Proxy,
}

/// The contract written into client files when entering the proxy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contract {
    pub version: u32,
    /// Digest of the contract content: when changing route, if the digest is the same the client
    /// files need no change.
    pub key: String,
    /// The exclusive fields the contract wrote into the client. Deleted according to this when
    /// exiting the proxy (only if the value is the same): the routed provider's row may have been
    /// edited since, so they can't be recomputed from the row at that point.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub exclusive: Map<String, Value>,
}

/// One app's mode state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModeState {
    /// No value: this device has never run a version with dual modes, so it is determined at
    /// startup from the takeover state left by the old version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// Whether the client files currently point at the proxy. Detached when quitting MultiClaude
    /// and attached again on the next startup.
    #[serde(default, skip_serializing_if = "is_false")]
    pub attached: bool,
    /// The provider routed to in proxy mode. Independent of the direct pointer, and kept when
    /// exiting the proxy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<Contract>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl ModeState {
    pub fn is_proxy(&self) -> bool {
        self.mode == Some(Mode::Proxy)
    }

    /// In proxy mode, the provider routed to is `id`.
    pub fn routes_to(&self, id: &str) -> bool {
        self.is_proxy() && self.proxy_route.as_deref() == Some(id)
    }
}

/// What MultiClaude last wrote into client files and must delete according to the record when
/// switching away.
///
/// It can't be found from what live contains now: the client changes it itself. Grok's `/settings`
/// changes `models.default` to a built-in model, and looking up the table by that would miss
/// deleting the previous provider's table; and MultiClaude's default table name `grok-4.5` happens
/// to be a built-in model ID, so a leftover table would override the built-in model and send
/// official requests, along with the third-party key, to the third-party address.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Written {
    /// The `[model."<名称>"]` tables (`<名称>` = name) MultiClaude wrote in Grok Build's
    /// `config.toml`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Stack models of proxy mode: the models of these providers are published to the client with
/// prefixed ids, and selecting one sends requests straight to that provider (`mode::stack`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StackState {
    /// Stack mode: in proxy mode, publish Stack models and do no failover (in the UI it is an
    /// either-or with routing mode, see `controller::enter`). Only meaningful in proxy mode: it is
    /// set according to the mode the user chose each time the proxy is entered, is left alone when
    /// exiting the proxy, and the member list is kept too.
    #[serde(default, skip_serializing_if = "is_false")]
    pub enabled: bool,
    /// Provider ids currently in the Stack, in the order they were added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    /// Key registry: key → provider id. Once assigned, a key belongs to that provider forever and
    /// is not reclaimed on removing the member or deleting the provider: clients keep carrying ids
    /// that were once selected, and if a key were repointed, an old id would silently be sent to
    /// another provider.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl StackState {
    pub fn is_empty(&self) -> bool {
        !self.enabled && self.members.is_empty() && self.keys.is_empty() && self.extra.is_empty()
    }

    /// This provider's key in the registry.
    pub fn key_of(&self, provider_id: &str) -> Option<&str> {
        self.keys
            .iter()
            .find(|(_, id)| id.as_str() == provider_id)
            .map(|(key, _)| key.as_str())
    }

    pub fn is_member(&self, provider_id: &str) -> bool {
        self.members.iter().any(|id| id == provider_id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppLiveState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub attached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<Contract>,
    /// No value: no new version has written this app's files on this device yet (they were written
    /// by an old version before the upgrade; infer from the row).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<Written>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
    #[serde(default, skip_serializing_if = "StackState::is_empty")]
    pub stack: StackState,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl AppLiveState {
    fn is_empty(&self) -> bool {
        self.pending.is_none()
            && self.written.is_none()
            && self.stack.is_empty()
            && self.mode_state() == ModeState::default()
            && self.extra.is_empty()
    }

    pub fn mode_state(&self) -> ModeState {
        ModeState {
            mode: self.mode,
            attached: self.attached,
            proxy_route: self.proxy_route.clone(),
            contract: self.contract.clone(),
        }
    }

    pub fn set_mode_state(&mut self, state: ModeState) {
        self.mode = state.mode;
        self.attached = state.attached;
        self.proxy_route = state.proxy_route;
        self.contract = state.contract;
    }
}

/// Operation name. A string rather than an enum, so that an old version reading an operation name
/// written by a new version can still roll it forward or discard it as usual.
pub mod op {
    /// Switch provider (changes the pointer).
    pub const SWITCH: &str = "switch";
    /// Write the current provider into client files again (editing, syncing etc.).
    pub const APPLY: &str = "apply";
    /// Enter proxy mode: client files are written as the proxy contract.
    pub const ENTER: &str = "enter";
    /// Exit proxy mode: client files are written back to the direct provider.
    pub const EXIT: &str = "exit";
    /// Point the client back to direct when quitting MultiClaude; the mode is unchanged.
    pub const DETACH: &str = "detach";
    /// Point the client at the proxy again at startup.
    pub const ATTACH: &str = "attach";
    /// Change route in proxy mode (if the contract changed, the client is rewritten first within
    /// the same operation).
    pub const ROUTE: &str = "route";
    /// Add or remove Stack models (if the contract changed, the client is rewritten first within
    /// the same operation).
    pub const STACK: &str = "stack";
    /// Codex switches to the model catalog generated by MultiClaude (clicked by the user on the
    /// Stack notice): always rewrite the client.
    pub const CATALOG: &str = "catalog";
}

/// The pre-write intent of one operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub op: String,
    pub files: Vec<PendingFile>,
    #[serde(default)]
    pub target: PendingTarget,
    /// Publishing has started: recorded before swapping in the first file, so it is always present
    /// once any file has been published. A published file may later be changed by the client again
    /// (Codex refreshing the login), and then the file content alone can't tell whether publishing
    /// had started; recovery relies on this to decide between rolling forward and discarding.
    #[serde(default, skip_serializing_if = "is_false")]
    pub published: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingFile {
    pub path: PathBuf,
    /// Hash of the content before the write; `None` means the file didn't exist before the write.
    pub pre: Option<String>,
    /// Hash of the content after the write; `None` means this operation deletes it.
    #[serde(default)]
    pub planned: Option<String>,
    /// The temp file already holding the post-write content and waiting for rename; none when
    /// deleting a file.
    #[serde(default)]
    pub staged: Option<PathBuf>,
}

/// The state to settle after all files are written.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PendingTarget {
    /// Direct pointer: who the current provider is after a successful switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Mode state: when present, replaces this app's mode, attached, proxy_route and contract as a
    /// whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ModeState>,
    /// Write record: when present, replaced as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<Written>,
    /// Stack models: when present, replaces this app's `stack` (members and registry together) as
    /// a whole. Not put inside `state`: `state` is replaced as a whole, so rolling forward a
    /// pending written by a version that doesn't know `stack` would empty the member list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<StackState>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl PendingTarget {
    /// Change only the direct pointer (`None` means don't change).
    pub fn pointer(pointer: Option<String>) -> Self {
        Self {
            pointer,
            ..Self::default()
        }
    }

    /// Settle only the mode state.
    pub fn mode(state: ModeState) -> Self {
        Self {
            state: Some(state),
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pointer.is_none()
            && self.state.is_none()
            && self.written.is_none()
            && self.stack.is_none()
            && self.extra.is_empty()
    }
}

/// The state file is shared by all apps, so read-modify-write must be serialized.
fn state_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

/// Read the state file. If it doesn't exist it is an empty state; if the content is corrupt, move
/// it aside (`live-state.json.corrupt-<时间>`, `<时间>` = time) and start from an empty state: this is
/// MultiClaude's own file and holds only the intents of unfinished operations.
pub fn load(store: &DeviceStore) -> Result<LiveState, AppError> {
    let path = store.state_path();
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(LiveState::default()),
        Err(source) => return Err(AppError::io(&path, source)),
    };
    match serde_json::from_slice::<LiveState>(&bytes) {
        Ok(state) => Ok(state),
        Err(err) => {
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
            let aside = path.with_file_name(format!("live-state.json.corrupt-{stamp}"));
            log::warn!(
                "live-state.json 无法解析（{err}），已移到 {} 并从空状态开始",
                aside.display()
            );
            fs::rename(&path, &aside).map_err(|source| AppError::io(&path, source))?;
            Ok(LiveState::default())
        }
    }
}

fn save(store: &DeviceStore, state: &LiveState) -> Result<(), AppError> {
    let bytes =
        serde_json::to_vec_pretty(state).map_err(|source| AppError::JsonSerialize { source })?;
    stage_write(&store.state_path(), &bytes, Some(0o600), true)?.commit()
}

/// Read-modify-write the state file.
pub fn update<R>(
    store: &DeviceStore,
    change: impl FnOnce(&mut LiveState) -> R,
) -> Result<R, AppError> {
    let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut state = load(store)?;
    let result = change(&mut state);
    state.apps.retain(|_, app| !app.is_empty());
    save(store, &state)?;
    Ok(result)
}

pub fn pending(store: &DeviceStore, app: &str) -> Result<Option<Pending>, AppError> {
    let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    Ok(load(store)?
        .apps
        .get(app)
        .and_then(|state| state.pending.clone()))
}

pub fn set_pending(
    store: &DeviceStore,
    app: &str,
    pending: Option<Pending>,
) -> Result<(), AppError> {
    update(store, |state| {
        state.apps.entry(app.to_string()).or_default().pending = pending;
    })
}

/// This app's mode state.
/// The mode state of several apps, reading the state file only once.
pub fn mode_states<const N: usize>(
    store: &DeviceStore,
    apps: [&str; N],
) -> Result<[ModeState; N], AppError> {
    let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    let state = load(store)?;
    Ok(apps.map(|app| {
        state
            .apps
            .get(app)
            .map(AppLiveState::mode_state)
            .unwrap_or_default()
    }))
}

pub fn mode_state(store: &DeviceStore, app: &str) -> Result<ModeState, AppError> {
    let [mode] = mode_states(store, [app])?;
    Ok(mode)
}

/// This app's write record; `None` means the new version hasn't written yet.
pub fn written(store: &DeviceStore, app: &str) -> Result<Option<Written>, AppError> {
    let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    Ok(load(store)?
        .apps
        .get(app)
        .and_then(|state| state.written.clone()))
}

/// This app's Stack models (members and key registry).
pub fn stack(store: &DeviceStore, app: &str) -> Result<StackState, AppError> {
    let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    Ok(load(store)?
        .apps
        .get(app)
        .map(|state| state.stack.clone())
        .unwrap_or_default())
}

/// Whether this app is in Stack mode (proxy mode with Stack mode on), reading the state file only
/// once.
pub fn stack_mode(store: &DeviceStore, app: &str) -> Result<bool, AppError> {
    let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    Ok(load(store)?
        .apps
        .get(app)
        .is_some_and(|state| state.mode == Some(Mode::Proxy) && state.stack.enabled))
}

/// Apps with unfinished operations.
pub fn apps_with_pending(store: &DeviceStore) -> Result<Vec<String>, AppError> {
    let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    Ok(load(store)?
        .apps
        .into_iter()
        .filter(|(_, state)| state.pending.is_some())
        .map(|(app, _)| app)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_pending() -> Pending {
        Pending {
            op: op::SWITCH.to_string(),
            files: vec![PendingFile {
                path: PathBuf::from("/tmp/settings.json"),
                pre: None,
                planned: Some("abc".to_string()),
                staged: Some(PathBuf::from("/tmp/settings.json.tmp.1")),
            }],
            target: PendingTarget::pointer(Some("p1".to_string())),
            published: false,
        }
    }

    #[test]
    fn pending_round_trips_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::at(dir.path());

        assert_eq!(pending(&store, "claude").unwrap(), None);
        set_pending(&store, "claude", Some(sample_pending())).unwrap();
        assert_eq!(pending(&store, "claude").unwrap(), Some(sample_pending()));
        assert_eq!(
            apps_with_pending(&store).unwrap(),
            vec!["claude".to_string()]
        );

        set_pending(&store, "claude", None).unwrap();
        assert_eq!(pending(&store, "claude").unwrap(), None);
        let raw: Value = serde_json::from_slice(&fs::read(store.state_path()).unwrap()).unwrap();
        assert_eq!(raw, json!({"version": 1, "apps": {}}));
    }

    #[test]
    fn unknown_fields_survive_a_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::at(dir.path());
        fs::write(
            store.state_path(),
            r#"{"version": 2, "future": true, "apps": {"codex": {"mode": "proxy"}}}"#,
        )
        .unwrap();

        set_pending(&store, "claude", Some(sample_pending())).unwrap();
        set_pending(&store, "claude", None).unwrap();

        let raw: Value = serde_json::from_slice(&fs::read(store.state_path()).unwrap()).unwrap();
        assert_eq!(
            raw,
            json!({"version": 2, "future": true, "apps": {"codex": {"mode": "proxy"}}})
        );
    }

    #[test]
    fn a_corrupt_state_file_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::at(dir.path());
        fs::write(store.state_path(), "{ not json").unwrap();

        assert_eq!(load(&store).unwrap(), LiveState::default());
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .any(|name| name.starts_with("live-state.json.corrupt-")),
            "{names:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn state_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::at(dir.path());
        set_pending(&store, "claude", Some(sample_pending())).unwrap();
        let mode = fs::metadata(store.state_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

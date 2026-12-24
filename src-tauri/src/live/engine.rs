//! Write engine: the only low-level path through which MultiClaude modifies client files.
//!
//! A write takes several steps: read the bytes and record the hash → parse by format, stop if
//! parsing fails → change the key fields in memory → serialize into new bytes ([`plan`]) → write
//! the temporary file ([`stage`]) → before publishing, make one byte-level backup of the file
//! (only once per file) → finally reread and compare the hash; rename only if unchanged, and if it
//! changed recompute on top of the new content. Write-ahead intent for multi-file operations and
//! crash recovery are in `mode::operation`.
//!
//! Conflict detection is optimistic: MultiClaude's own writers share the [`lock_app`] lock and
//! never overwrite each other; external processes such as Claude Code do not take part in this
//! lock, so a tiny window remains between "reread and compare" and rename, and an external write
//! landing exactly in it would still be overwritten.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};

use sha2::{Digest, Sha256};

use crate::config::{atomic_write_private, stage_write, StagedWrite};
use crate::error::AppError;

use super::patch::{LivePatch, LiveWriteError};

/// This device's own state directory: `live-state.json` and the first-write backups are kept here.
///
/// The path is fixed at `get_home_dir()/.cc-switch` and, like `settings.json`, does not follow the
/// config directory override: the override directory may point to a cloud-synced folder, while
/// write-ahead intents and backups are facts about this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStore {
    root: PathBuf,
}

impl DeviceStore {
    pub fn for_device() -> Self {
        // MultiClaude's device directory is not shared with the official CC Switch:
        // live-state.json records who is taking over which client configs, and two apps writing
        // the same file would overwrite each other's takeover state.
        Self::at(crate::config::get_home_dir().join(crate::config::APP_CONFIG_DIR_NAME))
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn state_path(&self) -> PathBuf {
        self.root.join("live-state.json")
    }

    /// A file under this device's state directory (for example Codex's stashed login).
    pub fn file(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub fn first_write_backup_dir(&self) -> PathBuf {
        self.root.join("backups").join("live-first-write")
    }
}

/// A client file managed by the engine. When `private` is true it is written with 0600 (the file
/// contains a key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveFile {
    pub path: PathBuf,
    pub private: bool,
}

impl LiveFile {
    pub fn private(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            private: true,
        }
    }

    pub fn shared(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            private: false,
        }
    }
}

/// Hash of the file content; `None` if the file does not exist.
pub fn digest(bytes: Option<&[u8]>) -> Option<String> {
    bytes.map(sha256_hex)
}

/// SHA-256 in hexadecimal.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Read the current bytes; returns `None` if the file does not exist, and reports other read
/// errors as usual.
pub fn read_current(path: &Path) -> Result<Option<Vec<u8>>, LiveWriteError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(source) => Err(LiveWriteError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// A write that has been computed in memory.
#[derive(Debug, Clone)]
pub struct Planned {
    pub file: LiveFile,
    /// Hash of the content before the write, `None` means the file does not exist.
    pub pre: Option<String>,
    pre_bytes: Option<Vec<u8>>,
    /// Hash of the content after the write; `None` means the file is deleted.
    pub planned: Option<String>,
    bytes: Option<Vec<u8>>,
}

impl Planned {
    pub fn is_noop(&self) -> bool {
        self.pre == self.planned
    }

    pub fn pre_bytes(&self) -> Option<&[u8]> {
        self.pre_bytes.as_deref()
    }
}

/// Read the current content and compute the new content in memory; nothing is written.
pub fn plan(file: &LiveFile, patch: &dyn LivePatch) -> Result<Planned, LiveWriteError> {
    let pre_bytes = read_current(&file.path)?;
    plan_from(file, patch, pre_bytes)
}

pub(crate) fn plan_from(
    file: &LiveFile,
    patch: &dyn LivePatch,
    pre_bytes: Option<Vec<u8>>,
) -> Result<Planned, LiveWriteError> {
    let bytes = patch.apply_file(&file.path, pre_bytes.as_deref())?;
    Ok(Planned {
        file: file.clone(),
        pre: digest(pre_bytes.as_deref()),
        pre_bytes,
        planned: digest(bytes.as_deref()),
        bytes,
    })
}

/// Write the new content to a temporary file next to the target (fsynced, so it can be used to
/// roll forward after a crash). When the file is to be deleted there is no temporary file and
/// `None` is returned.
pub fn stage(planned: &Planned) -> Result<Option<StagedWrite>, AppError> {
    let Some(bytes) = planned.bytes.as_deref() else {
        return Ok(None);
    };
    let mode = planned.file.private.then_some(0o600);
    stage_write(&planned.file.path, bytes, mode, true).map(Some)
}

/// Before the first write of this file through the engine, keep a byte-level backup of the
/// original file.
///
/// A safety net for users running the new version for the first time: in case the engine has a
/// bug, the original pre-upgrade file can still be recovered. Keyed by the file's absolute path,
/// each file is backed up only once; backups are in `<device>/backups/live-first-write/`, with the
/// original path recorded in the adjacent `.source`. If the file did not exist before the write,
/// only `.source` is recorded, and it is never backed up later (the content at that point was
/// written by MultiClaude itself).
pub fn ensure_first_write_backup(
    store: &DeviceStore,
    path: &Path,
    current: Option<&[u8]>,
) -> Result<(), AppError> {
    let dir = store.first_write_backup_dir();
    let key = digest(Some(path.to_string_lossy().as_bytes())).expect("digest");
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let backup = dir.join(format!("{}-{name}", &key[..12]));
    let marker = dir.join(format!("{}-{name}.source", &key[..12]));
    if marker.exists() {
        return Ok(());
    }
    if let Some(bytes) = current {
        atomic_write_private(&backup, bytes)?;
    }
    atomic_write_private(&marker, path.to_string_lossy().as_bytes())
}

/// Write lock of an app: every writer in MultiClaude that modifies this app's client files
/// (switching, editor, mode operations, tray) must acquire it first. Not reentrant.
#[derive(Debug)]
pub struct AppWriteGuard {
    app: String,
}

impl AppWriteGuard {
    pub fn app(&self) -> &str {
        &self.app
    }
}

fn lock_table() -> &'static (Mutex<HashSet<String>>, Condvar) {
    static LOCKS: OnceLock<(Mutex<HashSet<String>>, Condvar)> = OnceLock::new();
    LOCKS.get_or_init(|| (Mutex::new(HashSet::new()), Condvar::new()))
}

pub fn lock_app(app: &str) -> AppWriteGuard {
    let (held, released) = lock_table();
    let mut held = held.lock().unwrap_or_else(|e| e.into_inner());
    while held.contains(app) {
        held = released.wait(held).unwrap_or_else(|e| e.into_inner());
    }
    held.insert(app.to_string());
    AppWriteGuard {
        app: app.to_string(),
    }
}

impl Drop for AppWriteGuard {
    fn drop(&mut self) {
        let (held, released) = lock_table();
        held.lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.app);
        released.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::patch::json::JsonPatch;
    use crate::live::patch::KeyPath;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn set_patch(key: &str, value: &str) -> JsonPatch {
        JsonPatch {
            set: vec![(KeyPath::new(&[key]), json!(value))],
            ..JsonPatch::default()
        }
    }

    #[test]
    fn plan_writes_nothing_and_refuses_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{ broken").unwrap();
        let before = fs::metadata(&path).unwrap().modified().unwrap();

        let err = plan(&LiveFile::shared(&path), &set_patch("a", "b")).expect_err("refused");
        assert!(matches!(err, LiveWriteError::Parse { .. }));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ broken");
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temp files"
        );
    }

    #[test]
    fn plan_reports_noops() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{\n  \"a\": \"b\"\n}").unwrap();
        let planned = plan(&LiveFile::shared(&path), &set_patch("a", "b")).unwrap();
        assert!(planned.is_noop());
        let planned = plan(&LiveFile::shared(&path), &set_patch("a", "c")).unwrap();
        assert!(!planned.is_noop());
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_staged_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let planned = plan(&LiveFile::private(&path), &set_patch("a", "b")).unwrap();
        stage(&planned).unwrap().unwrap().commit().unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn first_write_backup_keeps_the_original_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::at(dir.path().join("device"));
        let path = dir.path().join("settings.json");

        ensure_first_write_backup(&store, &path, Some(b"original")).unwrap();
        ensure_first_write_backup(&store, &path, Some(b"later")).unwrap();

        let backups: Vec<_> = fs::read_dir(store.first_write_backup_dir())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 2, "{backups:?}");
        let backup = backups
            .iter()
            .find(|p| !p.to_string_lossy().ends_with(".source"))
            .unwrap();
        assert_eq!(fs::read(backup).unwrap(), b"original");
    }

    #[test]
    fn app_lock_serializes_writers_of_the_same_app() {
        let guard = lock_app("lock-test-app");
        let entered = Arc::new(AtomicBool::new(false));
        let flag = entered.clone();
        let waiter = std::thread::spawn(move || {
            let _other = lock_app("lock-test-app");
            flag.store(true, Ordering::SeqCst);
        });
        let _unrelated = lock_app("lock-test-other-app");
        std::thread::sleep(Duration::from_millis(50));
        assert!(!entered.load(Ordering::SeqCst), "second writer must wait");
        drop(guard);
        waiter.join().unwrap();
        assert!(entered.load(Ordering::SeqCst));
    }
}

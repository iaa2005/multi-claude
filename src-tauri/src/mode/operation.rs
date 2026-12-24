//! One operation writing client files: record the pre-write intent (pending) per file, publish one
//! by one, and roll forward or discard after a crash.
//!
//! A switch is committed as a single operation:
//! - a failure before publishing (parse failure, route validation failure, concurrent conflict)
//!   changes nothing;
//! - once publishing starts, pending is authoritative and the operation is rolled forward. If the
//!   write fails halfway or the process crashes, the remaining files and state (pointers etc.) are
//!   completed from pending the next time this app is operated on or at the next startup.
//!
//! Merely swapping the order of "write the files first, change the pointer later" is not enough:
//! if the file is written as B and updating the pointer fails, things are still inconsistent.
//! Recovery rules (compare each file's current content with the hashes before and after the write.
//! Files are published in order, so if one has the post-write content, publishing has started;
//! before swapping in the first file, pending also records "publishing started", so it is still
//! recognized even if a published file is later changed by the client again, for example Codex
//! refreshing the just-written `auth.json`):
//! - no file has the post-write content: publishing hasn't started, so discard. The same applies
//!   if files were changed externally; touch nothing;
//! - publishing has started: complete the files that still have the pre-write content using the
//!   prepared temp files, then settle the state. For files changed externally (neither content),
//!   the external one wins and they are left alone, and the state is settled all the same:
//!   stopping halfway would leave the published files inconsistent with the pointer and mode. For
//!   example, Codex has deleted `auth.json`, the login hasn't been written into the stash yet, and
//!   the pointer still points at the official card, so the next switch would take it as the user
//!   having logged out on the official card and forget the login along with it.

use std::fs;
use std::path::PathBuf;

use crate::config::{commit_staged, delete_file};
use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::{
    digest, ensure_first_write_backup, plan, plan_from, read_current, stage, AppWriteGuard,
    DeviceStore, LiveFile, Planned,
};
use crate::live::patch::{LivePatch, LiveWriteError};

use super::state::{self, Pending, PendingFile, PendingTarget};

/// Maximum number of times to recompute on top of the new content when a file is found modified
/// during publishing.
const MAX_REPLANS: usize = 3;

/// A file in an operation: compute the new content with `patch` on top of the current content.
pub struct FileChange<'a> {
    pub file: LiveFile,
    pub patch: &'a dyn LivePatch,
}

/// Settle the state after all files are written (such as changing the pointer). Must be safe to
/// run repeatedly: crash recovery may run it again.
pub type CommitTarget<'a> = &'a dyn Fn(&PendingTarget) -> Result<(), AppError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryOutcome {
    /// Publishing hadn't started; discarded.
    Discarded,
    /// The remaining files and state were completed.
    RolledForward,
    /// The other files and state were completed; these files were changed externally (or the temp
    /// file is unusable) and are left as they are.
    RolledForwardExcept { paths: Vec<PathBuf> },
    /// These files were changed externally before publishing started: the operation is discarded
    /// and nothing was changed.
    Abandoned { paths: Vec<PathBuf> },
}

#[derive(Debug, Default)]
pub struct OperationReport {
    /// The files actually changed.
    pub changed: Vec<PathBuf>,
    /// The previous unfinished operation completed or abandoned before starting.
    pub recovered: Option<RecoveryOutcome>,
}

/// Run one operation. The caller holds this app's write lock.
pub fn run(
    store: &DeviceStore,
    guard: &AppWriteGuard,
    op: &str,
    changes: &[FileChange<'_>],
    target: PendingTarget,
    commit_target: CommitTarget<'_>,
) -> Result<OperationReport, AppError> {
    let mut report = OperationReport {
        recovered: recover(store, guard, commit_target)?,
        ..OperationReport::default()
    };

    // 1. Compute every file in memory; if any one fails to parse, write nothing.
    let mut plans = Vec::with_capacity(changes.len());
    for change in changes {
        let planned = plan(&change.file, change.patch)?;
        if !planned.is_noop() {
            plans.push((planned, change.patch));
        }
    }
    if plans.is_empty() {
        commit_target(&target)?;
        return Ok(report);
    }

    // 2. Prepare all temp files (none for files to be deleted); on failure clean them up, with
    //    nothing changed.
    let mut staged = Vec::with_capacity(plans.len());
    for (planned, _) in &plans {
        match stage(planned) {
            Ok(write) => staged.push(write.map(|write| write.tmp_path().to_path_buf())),
            Err(err) => {
                discard_all(&staged);
                return Err(err);
            }
        }
    }
    failpoint::hit("staged")?;

    // 3. Write down the intent. From here on, any failure leaves pending in place to await
    //    roll-forward.
    let mut pending = Pending {
        op: op.to_string(),
        files: plans
            .iter()
            .zip(&staged)
            .map(|((planned, _), staged)| pending_file(planned, staged.clone()))
            .collect(),
        target,
        published: false,
    };
    if let Err(err) = state::set_pending(store, guard.app(), Some(pending.clone())) {
        discard_all(&staged);
        return Err(err);
    }
    failpoint::hit("pending")?;

    // 4. Publish one by one: re-read one last time before the rename, and if it was changed,
    //    recompute on top of the new content.
    let mut published_any = false;
    for (index, (planned, patch)) in plans.iter().enumerate() {
        let mut current_planned = planned.clone();
        let mut replans = 0;
        loop {
            failpoint::before_publish(index, &current_planned.file.path);
            let current = read_current(&current_planned.file.path)?;
            if digest(current.as_deref()) == current_planned.pre {
                ensure_first_write_backup(store, &current_planned.file.path, current.as_deref())?;
                // Record "publishing started" before swapping in the first file, and don't
                // publish if it can't be recorded: if it were recorded after the swap, then after
                // a crash in between, with this file changed again by the client (Codex
                // refreshing the login), recovery couldn't tell whether publishing had started,
                // and the not-yet-published login stash would be discarded as useless.
                if !pending.published {
                    pending.published = true;
                    let marked = failpoint::hit("mark").and_then(|()| {
                        state::set_pending(store, guard.app(), Some(pending.clone()))
                    });
                    if let Err(err) = marked {
                        drop_unpublished(store, guard, &pending);
                        return Err(err);
                    }
                    failpoint::hit("marked")?;
                }
                // When the replacement fails (file in use, read-only) the temp file is still
                // there: if something was already published, keep pending to await roll-forward;
                // if nothing was, abandon the whole operation (nothing changed).
                if let Err(err) = publish(&pending.files[index]) {
                    if !published_any {
                        drop_unpublished(store, guard, &pending);
                    }
                    return Err(err);
                }
                published_any = true;
                report.changed.push(current_planned.file.path.clone());
                break;
            }

            replans += 1;
            if replans > MAX_REPLANS {
                return Err(give_up_on_conflict(
                    store,
                    guard,
                    &pending,
                    published_any,
                    &current_planned.file.path,
                ));
            }
            // Recomputing on top of the new content failed (the new content can't be parsed, or
            // the patch refuses to change it): if no file has been published yet, abandon the
            // whole operation; if some has, keep pending to await roll-forward.
            let replanned = match plan_from(&current_planned.file, *patch, current) {
                Ok(replanned) => replanned,
                Err(err) => {
                    if !published_any {
                        drop_unpublished(store, guard, &pending);
                    }
                    return Err(err.into());
                }
            };
            if replanned.is_noop() {
                // The result of the external write happens to be exactly the target content.
                discard_staged(&pending.files[index]);
                pending.files[index] = pending_file(&replanned, None);
                state::set_pending(store, guard.app(), Some(pending.clone()))?;
                break;
            }
            let old = pending.files[index].clone();
            let new_staged = stage(&replanned)?.map(|write| write.tmp_path().to_path_buf());
            pending.files[index] = pending_file(&replanned, new_staged);
            state::set_pending(store, guard.app(), Some(pending.clone()))?;
            discard_staged(&old);
            current_planned = replanned;
        }
        failpoint::hit(&format!("published:{index}"))?;
    }

    // 5. Settle the state, then clear the intent.
    commit_target(&pending.target).map_err(|err| {
        AppError::Message(format!(
            "文件已写入，但状态更新失败，将在下次操作或启动时补完: {err}"
        ))
    })?;
    failpoint::hit("target")?;
    state::set_pending(store, guard.app(), None)?;
    Ok(report)
}

/// Complete or abandon this app's last unfinished operation. The caller holds this app's write
/// lock.
pub fn recover(
    store: &DeviceStore,
    guard: &AppWriteGuard,
    commit_target: CommitTarget<'_>,
) -> Result<Option<RecoveryOutcome>, AppError> {
    let Some(pending) = state::pending(store, guard.app())? else {
        return Ok(None);
    };

    enum At {
        Pre,
        Planned,
        Elsewhere,
    }
    let mut positions = Vec::with_capacity(pending.files.len());
    for file in &pending.files {
        let current = digest(read_current(&file.path)?.as_deref());
        positions.push(if current == file.planned {
            At::Planned
        } else if current == file.pre {
            At::Pre
        } else {
            At::Elsewhere
        });
    }
    let elsewhere = || -> Vec<PathBuf> {
        pending
            .files
            .iter()
            .zip(&positions)
            .filter(|(_, at)| matches!(at, At::Elsewhere))
            .map(|(file, _)| file.path.clone())
            .collect()
    };

    if !pending.published && !positions.iter().any(|at| matches!(at, At::Planned)) {
        discard_pending_files(&pending);
        state::set_pending(store, guard.app(), None)?;
        let paths = elsewhere();
        if paths.is_empty() {
            log::info!("[{}] 丢弃未开始发布的操作 {}", guard.app(), pending.op);
            return Ok(Some(RecoveryOutcome::Discarded));
        }
        log::warn!(
            "[{}] 上次未完成的操作 {} 还没开始发布，这些文件就被外部修改了，丢弃: {paths:?}",
            guard.app(),
            pending.op
        );
        return Ok(Some(RecoveryOutcome::Abandoned { paths }));
    }

    let mut skipped = elsewhere();
    for (file, at) in pending.files.iter().zip(&positions) {
        if !matches!(at, At::Pre) {
            continue;
        }
        let staged_ok = match &file.staged {
            Some(staged) => digest(read_current(staged)?.as_deref()) == file.planned,
            None => file.planned.is_none(),
        };
        if !staged_ok {
            skipped.push(file.path.clone());
            continue;
        }
        let current = read_current(&file.path)?;
        ensure_first_write_backup(store, &file.path, current.as_deref())?;
        publish(file)?;
    }
    failpoint::hit("recover:target")?;
    commit_target(&pending.target)?;
    // Published temp files have already been swapped in; the remaining ones (changed externally,
    // wrong content) are no longer useful.
    discard_pending_files(&pending);
    state::set_pending(store, guard.app(), None)?;
    if skipped.is_empty() {
        log::info!("[{}] 已补完上次未完成的操作 {}", guard.app(), pending.op);
        return Ok(Some(RecoveryOutcome::RolledForward));
    }
    log::warn!(
        "[{}] 已补完上次未完成的操作 {}；这些文件被外部修改过或临时文件不可用，保持原样: {skipped:?}",
        guard.app(),
        pending.op
    );
    Ok(Some(RecoveryOutcome::RolledForwardExcept {
        paths: skipped,
    }))
}

/// Whether this app has an operation that has been published but not yet settled. Used after a
/// failed write to decide whether to withdraw the just-saved provider row: if there is one, it
/// will be completed on the next operation or at startup, so the row must stay. If the state file
/// can't be read, count it as none.
pub(crate) fn has_pending(app: &str) -> bool {
    state::pending(&DeviceStore::for_device(), app)
        .ok()
        .flatten()
        .is_some()
}

/// Whether the pending left by this app's last operation has started publishing: `Some(true)`
/// means it will be rolled forward on the next operation or at startup, `Some(false)` means it
/// will be discarded, `None` means there is no pending. Used after an operation returns an error
/// to decide between "nothing changed" and "partially written, awaiting completion".
pub(crate) fn pending_published(store: &DeviceStore, app: &str) -> Result<Option<bool>, AppError> {
    Ok(state::pending(store, app)?.map(|pending| pending.published))
}

/// Call before reading the pointer, the mode or "who live currently belongs to": first complete
/// this app's last unfinished operation so that what is read is settled state. The caller must not
/// hold this app's write lock (not reentrant); if the proxy switch lock is needed, take it first.
pub fn settle(db: &Database, app: &str) -> Result<Option<RecoveryOutcome>, AppError> {
    let store = DeviceStore::for_device();
    let guard = crate::live::engine::lock_app(app);
    recover(&store, &guard, &|target| {
        commit_target(db, &store, app, target)
    })
}

/// An app's write function calls this after taking the write lock and before reading any file.
///
/// The caller computed from the pointer, before taking the lock, who live currently belongs to and
/// which exclusive fields to delete. If the previous operation is only completed now, the pointer,
/// mode and files may have changed, and writing as planned would leave the previous provider's
/// exclusive fields behind and treat the just-completed files as external modifications. So stop
/// after having completed something and let the caller redo it with the new state (those that call
/// [`settle`] at the entry point never get here).
pub fn recover_before_write(
    store: &DeviceStore,
    guard: &AppWriteGuard,
    commit_target: CommitTarget<'_>,
) -> Result<(), AppError> {
    match recover(store, guard, commit_target)? {
        // A discarded operation changed nothing (neither pointer nor mode moved).
        None | Some(RecoveryOutcome::Discarded | RecoveryOutcome::Abandoned { .. }) => Ok(()),
        Some(outcome) => {
            log::info!("[{}] 写入前补完了上一次的操作: {outcome:?}", guard.app());
            Err(AppError::localized(
                "live.recovered_before_write",
                "上一次没做完的写入刚刚补完，当前状态已经变了。这次什么都没改，请重新操作一次",
                "An unfinished write from last time was just completed, so the current state has changed. Nothing was changed this time; please try again",
            ))
        }
    }
}

/// One write for one app: holds this app's write lock, with the last unfinished operation already
/// completed. Each app's write function starts with [`AppWrite::begin`] and then computes the
/// patch from the state read after taking the lock.
pub struct AppWrite<'a> {
    db: &'a Database,
    pub store: DeviceStore,
    pub guard: AppWriteGuard,
}

impl<'a> AppWrite<'a> {
    /// Take the write lock and first complete the previous operation; stop after having completed
    /// something (see [`recover_before_write`]).
    pub fn begin(db: &'a Database, app: &str) -> Result<Self, AppError> {
        let write = Self {
            db,
            store: DeviceStore::for_device(),
            guard: crate::live::engine::lock_app(app),
        };
        recover_before_write(&write.store, &write.guard, &|target| write.commit(target))?;
        Ok(write)
    }

    fn commit(&self, target: &PendingTarget) -> Result<(), AppError> {
        commit_target(self.db, &self.store, self.guard.app(), target)
    }

    /// Run one operation (see [`run`]).
    pub fn run(
        &self,
        op: &str,
        changes: &[FileChange<'_>],
        target: PendingTarget,
    ) -> Result<OperationReport, AppError> {
        run(&self.store, &self.guard, op, changes, target, &|target| {
            self.commit(target)
        })
    }
}

/// Complete the unfinished operations of all apps at startup.
pub fn recover_all(
    store: &DeviceStore,
    commit_target: &dyn Fn(&str, &PendingTarget) -> Result<(), AppError>,
) -> Vec<(String, Result<RecoveryOutcome, AppError>)> {
    let apps = match state::apps_with_pending(store) {
        Ok(apps) => apps,
        Err(err) => return vec![("*".to_string(), Err(err))],
    };
    apps.into_iter()
        .filter_map(|app| {
            let guard = crate::live::engine::lock_app(&app);
            let commit = |target: &PendingTarget| commit_target(&app, target);
            match recover(store, &guard, &commit) {
                Ok(Some(outcome)) => Some((app, Ok(outcome))),
                Ok(None) => None,
                Err(err) => Some((app, Err(err))),
            }
        })
        .collect()
}

/// Settle the target state. Must be safe to run repeatedly (crash recovery may run it again).
///
/// - Direct pointer: the device-local `current_provider_*` and the DB's `is_current`, using the
///   same mechanism as existing switching;
/// - Mode state: written into `live-state.json`, and `proxy_config.enabled` is additionally
///   mirrored as "mode == proxy". Old versions only look at this column to decide whether to take
///   over at startup, so this keeps them working after a downgrade.
pub fn commit_target(
    db: &crate::database::Database,
    store: &DeviceStore,
    app: &str,
    target: &PendingTarget,
) -> Result<(), AppError> {
    if let Some(id) = target.pointer.as_deref() {
        let app_type: crate::app_config::AppType = app.parse()?;
        crate::settings::set_current_provider(&app_type, Some(id))?;
        db.set_current_provider(app, id)?;
    }
    // Mode, write record and Stack models are settled in the same state file write.
    if target.state.is_some() || target.written.is_some() || target.stack.is_some() {
        state::update(store, |live| {
            let entry = live.apps.entry(app.to_string()).or_default();
            if let Some(mode) = &target.state {
                entry.set_mode_state(mode.clone());
            }
            if let Some(written) = &target.written {
                entry.written = Some(written.clone());
            }
            if let Some(stack) = &target.stack {
                entry.stack = stack.clone();
            }
        })?;
    }
    if let Some(mode) = &target.state {
        mirror_proxy_flag(db, app, mode.is_proxy())?;
    }
    Ok(())
}

/// `proxy_config.enabled := (mode == proxy)`。
pub fn mirror_proxy_flag(
    db: &crate::database::Database,
    app: &str,
    proxy: bool,
) -> Result<(), AppError> {
    let (enabled, auto_failover) = db.get_proxy_flags_sync(app);
    if enabled == proxy {
        return Ok(());
    }
    db.set_proxy_flags_sync(app, proxy, auto_failover)
}

/// Called at startup: complete the client file writes left by the last crash. Must come before any
/// startup step that writes client files.
pub fn recover_on_startup(db: &crate::database::Database) {
    let store = DeviceStore::for_device();
    for (app, outcome) in recover_all(&store, &|app, target| {
        commit_target(db, &store, app, target)
    }) {
        match outcome {
            Ok(RecoveryOutcome::Abandoned { paths }) => {
                log::warn!("[{app}] 上次未完成的写入还没开始就有文件被外部修改，已丢弃: {paths:?}")
            }
            Ok(RecoveryOutcome::RolledForwardExcept { paths }) => {
                log::warn!(
                    "[{app}] 上次未完成的写入已补完，这些文件被外部修改过，保持原样: {paths:?}"
                )
            }
            Ok(outcome) => log::info!("[{app}] 上次未完成的写入: {outcome:?}"),
            Err(err) => log::error!("[{app}] 补完上次未完成的写入失败: {err}"),
        }
    }
}

fn pending_file(planned: &Planned, staged: Option<PathBuf>) -> PendingFile {
    PendingFile {
        path: planned.file.path.clone(),
        pre: planned.pre.clone(),
        planned: planned.planned.clone(),
        staged,
    }
}

/// Publish one file: replace the target with the temp file, or delete it.
fn publish(file: &PendingFile) -> Result<(), AppError> {
    match &file.staged {
        Some(staged) => commit_staged(staged, &file.path),
        None => delete_file(&file.path),
    }
}

fn discard_all(staged: &[Option<PathBuf>]) {
    for path in staged.iter().flatten() {
        let _ = fs::remove_file(path);
    }
}

fn discard_staged(file: &PendingFile) {
    if let Some(staged) = &file.staged {
        let _ = fs::remove_file(staged);
    }
}

fn discard_pending_files(pending: &Pending) {
    for file in &pending.files {
        discard_staged(file);
    }
}

/// Abandon when nothing has been published yet: delete the temp files and pending, with nothing
/// changed.
fn drop_unpublished(store: &DeviceStore, guard: &AppWriteGuard, pending: &Pending) {
    discard_pending_files(pending);
    if let Err(err) = state::set_pending(store, guard.app(), None) {
        log::warn!("清除写前意图失败: {err}");
    }
}

/// Persistent conflict: if no file has been published yet, abandon the whole operation (nothing
/// changed); if some has, keep pending to await roll-forward.
fn give_up_on_conflict(
    store: &DeviceStore,
    guard: &AppWriteGuard,
    pending: &Pending,
    published_any: bool,
    path: &std::path::Path,
) -> AppError {
    if !published_any {
        drop_unpublished(store, guard, pending);
    }
    LiveWriteError::Conflict {
        path: path.to_path_buf(),
    }
    .into()
}

/// Fault injection point for tests: simulate the process crashing at a certain step (return an
/// error directly, with no cleanup).
pub(crate) mod failpoint {
    #[cfg(test)]
    use std::cell::RefCell;
    use std::path::Path;

    use crate::error::AppError;

    #[cfg(test)]
    type PublishHook = Box<dyn FnMut(usize, &Path)>;

    #[cfg(test)]
    thread_local! {
        static CRASH_AT: RefCell<Option<String>> = const { RefCell::new(None) };
        static BEFORE_PUBLISH: RefCell<Option<PublishHook>> =
            const { RefCell::new(None) };
    }

    #[cfg(test)]
    pub fn crash_at(point: Option<&str>) {
        CRASH_AT.with(|slot| *slot.borrow_mut() = point.map(str::to_string));
    }

    #[cfg(test)]
    pub fn on_before_publish(hook: Option<PublishHook>) {
        BEFORE_PUBLISH.with(|slot| *slot.borrow_mut() = hook);
    }

    pub fn hit(point: &str) -> Result<(), AppError> {
        #[cfg(test)]
        if CRASH_AT.with(|slot| slot.borrow().as_deref() == Some(point)) {
            return Err(AppError::Message(format!("injected crash at {point}")));
        }
        let _ = point;
        Ok(())
    }

    pub fn before_publish(index: usize, path: &Path) {
        #[cfg(test)]
        BEFORE_PUBLISH.with(|slot| {
            if let Some(hook) = slot.borrow_mut().as_mut() {
                hook(index, path);
            }
        });
        let _ = (index, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::engine::lock_app;
    use crate::live::patch::json::JsonPatch;
    use crate::live::patch::KeyPath;
    use serde_json::{json, Value};
    use std::cell::RefCell;
    use std::path::Path;

    struct Fixture {
        _dir: tempfile::TempDir,
        store: DeviceStore,
        a: PathBuf,
        b: PathBuf,
        app: String,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let a = dir.path().join("client/a.json");
            let b = dir.path().join("client/b.json");
            fs::create_dir_all(a.parent().unwrap()).unwrap();
            fs::write(&a, "{\n  \"user\": 1,\n  \"key\": \"old\"\n}").unwrap();
            fs::write(&b, "{\n  \"key\": \"old\"\n}").unwrap();
            // Each test uses its own app name so that write locks don't interfere.
            let app = format!("op-test-{}", dir.path().display());
            Self {
                store: DeviceStore::at(dir.path().join("device")),
                a,
                b,
                app,
                _dir: dir,
            }
        }

        fn read(&self, path: &Path) -> Value {
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
        }

        fn temp_files(&self) -> Vec<PathBuf> {
            fs::read_dir(self.a.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.to_string_lossy().contains(".tmp."))
                .collect()
        }
    }

    fn set_key(value: &str) -> JsonPatch {
        JsonPatch {
            set: vec![(KeyPath::new(&["key"]), json!(value))],
            ..JsonPatch::default()
        }
    }

    fn switch(
        fx: &Fixture,
        pointer: &RefCell<Option<String>>,
    ) -> Result<OperationReport, AppError> {
        let patch = set_key("new");
        let guard = lock_app(&fx.app);
        run(
            &fx.store,
            &guard,
            state::op::SWITCH,
            &[
                FileChange {
                    file: LiveFile::shared(&fx.a),
                    patch: &patch,
                },
                FileChange {
                    file: LiveFile::shared(&fx.b),
                    patch: &patch,
                },
            ],
            PendingTarget::pointer(Some("B".into())),
            &|target| {
                *pointer.borrow_mut() = target.pointer.clone();
                Ok(())
            },
        )
    }

    fn recover_now(fx: &Fixture, pointer: &RefCell<Option<String>>) -> Option<RecoveryOutcome> {
        failpoint::crash_at(None);
        let guard = lock_app(&fx.app);
        recover(&fx.store, &guard, &|target| {
            *pointer.borrow_mut() = target.pointer.clone();
            Ok(())
        })
        .unwrap()
    }

    fn assert_old(fx: &Fixture) {
        assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "old"}));
        assert_eq!(fx.read(&fx.b), json!({"key": "old"}));
    }

    fn assert_new(fx: &Fixture) {
        assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "new"}));
        assert_eq!(fx.read(&fx.b), json!({"key": "new"}));
    }

    /// Change a, delete b, and crash at some step after `stage`.
    fn write_a_delete_b(fx: &Fixture, crash: &str) -> RefCell<Option<String>> {
        let pointer = RefCell::new(None);
        let patch = set_key("new");
        let delete = crate::live::patch::WholeFile::Delete;
        failpoint::crash_at(Some(crash));
        let guard = lock_app(&fx.app);
        let result = run(
            &fx.store,
            &guard,
            state::op::SWITCH,
            &[
                FileChange {
                    file: LiveFile::shared(&fx.a),
                    patch: &patch,
                },
                FileChange {
                    file: LiveFile::shared(&fx.b),
                    patch: &delete,
                },
            ],
            PendingTarget::pointer(Some("B".into())),
            &|target| {
                *pointer.borrow_mut() = target.pointer.clone();
                Ok(())
            },
        );
        failpoint::crash_at(None);
        drop(guard);
        assert!(result.is_err(), "crash injected at {crash}");
        pointer
    }

    #[test]
    fn deleting_a_file_is_part_of_the_operation_and_rolls_forward() {
        let fx = Fixture::new();
        let pointer = write_a_delete_b(&fx, "pending");
        assert_eq!(recover_now(&fx, &pointer), Some(RecoveryOutcome::Discarded));
        assert_old(&fx);

        for crash in ["published:0", "published:1", "target"] {
            let fx = Fixture::new();
            let pointer = write_a_delete_b(&fx, crash);
            let pending = state::pending(&fx.store, &fx.app)
                .unwrap()
                .expect("pending");
            assert_eq!(pending.files[1].planned, None, "{crash}: deletion recorded");
            assert_eq!(pending.files[1].staged, None, "{crash}: nothing staged");

            assert_eq!(
                recover_now(&fx, &pointer),
                Some(RecoveryOutcome::RolledForward),
                "{crash}"
            );
            assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "new"}), "{crash}");
            assert!(!fx.b.exists(), "{crash}: b deleted");
            assert_eq!(*pointer.borrow(), Some("B".into()), "{crash}");
            assert!(fx.temp_files().is_empty(), "{crash}");
        }
    }

    #[test]
    fn deleting_a_missing_file_is_a_noop() {
        let fx = Fixture::new();
        fs::remove_file(&fx.b).unwrap();
        let guard = lock_app(&fx.app);
        let delete = crate::live::patch::WholeFile::Delete;
        let report = run(
            &fx.store,
            &guard,
            state::op::SWITCH,
            &[FileChange {
                file: LiveFile::shared(&fx.b),
                patch: &delete,
            }],
            PendingTarget::default(),
            &|_| Ok(()),
        )
        .unwrap();
        assert!(report.changed.is_empty());
        assert!(!fx.b.exists());
    }

    #[test]
    fn a_clean_run_writes_every_file_then_the_target() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        let report = switch(&fx, &pointer).unwrap();
        assert_new(&fx);
        assert_eq!(report.changed, vec![fx.a.clone(), fx.b.clone()]);
        assert_eq!(*pointer.borrow(), Some("B".into()));
        assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
        assert!(fx.temp_files().is_empty());
    }

    #[test]
    fn a_crash_before_the_intent_is_recorded_changes_nothing() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        failpoint::crash_at(Some("staged"));
        switch(&fx, &pointer).expect_err("crash");
        assert_eq!(recover_now(&fx, &pointer), None);
        assert_old(&fx);
        assert_eq!(*pointer.borrow(), None);
    }

    #[test]
    fn a_crash_before_publishing_is_discarded() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        failpoint::crash_at(Some("pending"));
        switch(&fx, &pointer).expect_err("crash");
        assert!(
            !fx.temp_files().is_empty(),
            "staged files survive the crash"
        );

        assert_eq!(recover_now(&fx, &pointer), Some(RecoveryOutcome::Discarded));
        assert_old(&fx);
        assert_eq!(*pointer.borrow(), None);
        assert!(fx.temp_files().is_empty());
        assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
    }

    #[test]
    fn a_crash_halfway_through_publishing_rolls_forward() {
        for point in ["published:0", "published:1", "target"] {
            let fx = Fixture::new();
            let pointer = RefCell::new(None);
            failpoint::crash_at(Some(point));
            switch(&fx, &pointer).expect_err("crash");
            *pointer.borrow_mut() = None;

            assert_eq!(
                recover_now(&fx, &pointer),
                Some(RecoveryOutcome::RolledForward),
                "{point}"
            );
            assert_new(&fx);
            assert_eq!(*pointer.borrow(), Some("B".into()), "{point}");
            assert!(fx.temp_files().is_empty(), "{point}");
            assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
        }
    }

    #[test]
    fn the_next_operation_finishes_a_crashed_one_first() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        failpoint::crash_at(Some("published:0"));
        switch(&fx, &pointer).expect_err("crash");
        failpoint::crash_at(None);

        let report = switch(&fx, &pointer).unwrap();
        assert_eq!(report.recovered, Some(RecoveryOutcome::RolledForward));
        assert_new(&fx);
    }

    #[test]
    fn a_file_changed_after_publishing_started_is_left_alone_and_the_rest_rolls_forward() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        failpoint::crash_at(Some("published:0"));
        switch(&fx, &pointer).expect_err("crash");
        fs::write(&fx.b, "{\"key\": \"user edit\"}").unwrap();

        assert_eq!(
            recover_now(&fx, &pointer),
            Some(RecoveryOutcome::RolledForwardExcept {
                paths: vec![fx.b.clone()]
            })
        );
        assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "new"}));
        assert_eq!(fx.read(&fx.b), json!({"key": "user edit"}));
        assert_eq!(
            *pointer.borrow(),
            Some("B".into()),
            "the target follows the files already published"
        );
        assert!(fx.temp_files().is_empty());
        assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
    }

    #[test]
    fn a_file_changed_before_anything_was_published_discards_the_operation() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        failpoint::crash_at(Some("pending"));
        switch(&fx, &pointer).expect_err("crash");
        fs::write(&fx.b, "{\"key\": \"user edit\"}").unwrap();

        assert_eq!(
            recover_now(&fx, &pointer),
            Some(RecoveryOutcome::Abandoned {
                paths: vec![fx.b.clone()]
            })
        );
        assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "old"}));
        assert_eq!(fx.read(&fx.b), json!({"key": "user edit"}));
        assert_eq!(*pointer.borrow(), None, "target is not committed");
        assert!(fx.temp_files().is_empty());
        assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
    }

    /// Don't publish if "publishing started" can't be recorded (here simulated by the state file
    /// write failing): nothing changes, and the intent is cleared too.
    #[test]
    fn nothing_is_published_when_the_publish_marker_cannot_be_recorded() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        failpoint::crash_at(Some("mark"));
        switch(&fx, &pointer).expect_err("marker not recorded");
        failpoint::crash_at(None);

        assert_old(&fx);
        assert_eq!(*pointer.borrow(), None);
        assert!(fx.temp_files().is_empty());
        assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
    }

    /// "Publishing started" is recorded before swapping in the first file: a crash after this,
    /// with the first file changed externally again, still rolls forward on recovery; the changed
    /// file is left alone, and the stashed content of the other files is still published instead
    /// of being discarded as "not started yet".
    #[test]
    fn a_file_changed_after_the_publish_marker_still_rolls_forward() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        failpoint::crash_at(Some("marked"));
        switch(&fx, &pointer).expect_err("crash");
        assert!(
            state::pending(&fx.store, &fx.app)
                .unwrap()
                .unwrap()
                .published
        );
        fs::write(&fx.a, "{\"user\": 1, \"key\": \"client refresh\"}").unwrap();

        assert_eq!(
            recover_now(&fx, &pointer),
            Some(RecoveryOutcome::RolledForwardExcept {
                paths: vec![fx.a.clone()]
            })
        );
        assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "client refresh"}));
        assert_eq!(fx.read(&fx.b), json!({"key": "new"}));
        assert_eq!(*pointer.borrow(), Some("B".into()));
        assert!(fx.temp_files().is_empty());
        assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
    }

    /// Abandoning must not also throw away files not yet published: after Codex deletes
    /// `auth.json`, the login exists only in the stashed temp file.
    #[test]
    fn files_still_waiting_to_be_published_are_finished_even_if_another_file_changed() {
        let fx = Fixture::new();
        let stash = fx.store.file("stash.json");
        fs::create_dir_all(stash.parent().unwrap()).unwrap();
        fs::write(&stash, "old stash").unwrap();
        let pointer = RefCell::new(None);
        let delete = crate::live::patch::WholeFile::Delete;
        let patch = set_key("new");
        let write_stash = crate::live::patch::WholeFile::Write(b"login".to_vec());
        failpoint::crash_at(Some("published:0"));
        let guard = lock_app(&fx.app);
        let result = run(
            &fx.store,
            &guard,
            state::op::SWITCH,
            &[
                FileChange {
                    file: LiveFile::private(&fx.a),
                    patch: &delete,
                },
                FileChange {
                    file: LiveFile::shared(&fx.b),
                    patch: &patch,
                },
                FileChange {
                    file: LiveFile::private(&stash),
                    patch: &write_stash,
                },
            ],
            PendingTarget::pointer(Some("B".into())),
            &|_| Ok(()),
        );
        failpoint::crash_at(None);
        drop(guard);
        result.expect_err("crash");
        assert!(!fx.a.exists(), "the login already left a");
        fs::write(&fx.b, "{\"key\": \"client edit\"}").unwrap();

        assert_eq!(
            recover_now(&fx, &pointer),
            Some(RecoveryOutcome::RolledForwardExcept {
                paths: vec![fx.b.clone()]
            })
        );
        assert_eq!(fs::read(&stash).unwrap(), b"login");
        assert_eq!(fx.read(&fx.b), json!({"key": "client edit"}));
        assert_eq!(*pointer.borrow(), Some("B".into()));
    }

    #[test]
    fn a_missing_staged_file_is_skipped_and_the_rest_rolls_forward() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        failpoint::crash_at(Some("published:0"));
        switch(&fx, &pointer).expect_err("crash");
        for tmp in fx.temp_files() {
            fs::remove_file(tmp).unwrap();
        }

        assert_eq!(
            recover_now(&fx, &pointer),
            Some(RecoveryOutcome::RolledForwardExcept {
                paths: vec![fx.b.clone()]
            })
        );
        assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "new"}));
        assert_eq!(fx.read(&fx.b), json!({"key": "old"}));
        assert_eq!(*pointer.borrow(), Some("B".into()));
    }

    #[test]
    fn a_write_that_finds_an_unfinished_operation_finishes_it_and_asks_to_retry() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        let commit = |target: &PendingTarget| {
            *pointer.borrow_mut() = target.pointer.clone();
            Ok(())
        };
        let guard = lock_app(&fx.app);
        recover_before_write(&fx.store, &guard, &commit).expect("nothing pending");
        drop(guard);

        failpoint::crash_at(Some("published:0"));
        switch(&fx, &pointer).expect_err("crash");
        failpoint::crash_at(None);
        let guard = lock_app(&fx.app);
        let err = recover_before_write(&fx.store, &guard, &commit).expect_err("state moved");
        assert!(
            matches!(
                err,
                AppError::Localized {
                    key: "live.recovered_before_write",
                    ..
                }
            ),
            "{err}"
        );
        assert_new(&fx);
        assert_eq!(*pointer.borrow(), Some("B".into()));
        recover_before_write(&fx.store, &guard, &commit).expect("finished now");

        // A discarded operation changed nothing; carry on writing as usual.
        drop(guard);
        fs::write(&fx.a, "{\"user\": 1, \"key\": \"old\"}").unwrap();
        fs::write(&fx.b, "{\"key\": \"old\"}").unwrap();
        failpoint::crash_at(Some("pending"));
        switch(&fx, &pointer).expect_err("crash");
        failpoint::crash_at(None);
        let guard = lock_app(&fx.app);
        recover_before_write(&fx.store, &guard, &commit).expect("discarded");
    }

    /// On macOS, use the immutable flag to make the replacement fail (what a target in use or
    /// read-only looks like).
    #[cfg(target_os = "macos")]
    struct Immutable(PathBuf);

    #[cfg(target_os = "macos")]
    impl Immutable {
        fn set(path: &Path, on: bool) {
            let status = std::process::Command::new("/usr/bin/chflags")
                .arg(if on { "uchg" } else { "nouchg" })
                .arg(path)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for Immutable {
        fn drop(&mut self) {
            Self::set(&self.0, false);
        }
    }

    #[cfg(target_os = "macos")]
    fn switch_with_locked_file(fx: &Fixture, index: usize) -> RefCell<Option<String>> {
        let path = if index == 0 {
            fx.a.clone()
        } else {
            fx.b.clone()
        };
        let _unlock = Immutable(path.clone());
        let pointer = RefCell::new(None);
        failpoint::on_before_publish(Some(Box::new(move |at, _| {
            if at == index {
                Immutable::set(&path, true);
            }
        })));
        let result = switch(fx, &pointer);
        failpoint::on_before_publish(None);
        result.expect_err("the file cannot be replaced");
        pointer
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_publish_that_fails_midway_keeps_its_staged_file_and_rolls_forward_later() {
        let fx = Fixture::new();
        let pointer = switch_with_locked_file(&fx, 1);
        assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "new"}));
        assert_eq!(fx.temp_files().len(), 1, "b's staged file is kept");
        assert!(state::pending(&fx.store, &fx.app).unwrap().is_some());

        assert_eq!(
            recover_now(&fx, &pointer),
            Some(RecoveryOutcome::RolledForward)
        );
        assert_new(&fx);
        assert_eq!(*pointer.borrow(), Some("B".into()));
        assert!(fx.temp_files().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_publish_that_fails_on_the_first_file_changes_nothing() {
        let fx = Fixture::new();
        let pointer = switch_with_locked_file(&fx, 0);
        assert_old(&fx);
        assert_eq!(*pointer.borrow(), None);
        assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
        assert!(fx.temp_files().is_empty());
    }

    #[test]
    fn a_concurrent_edit_is_merged_by_replanning() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        let b = fx.b.clone();
        let mut fired = false;
        failpoint::on_before_publish(Some(Box::new(move |index, _| {
            if index == 1 && !fired {
                fired = true;
                fs::write(&b, "{\n  \"key\": \"old\",\n  \"added\": true\n}").unwrap();
            }
        })));
        let result = switch(&fx, &pointer);
        failpoint::on_before_publish(None);

        result.unwrap();
        assert_eq!(fx.read(&fx.b), json!({"key": "new", "added": true}));
        assert_eq!(*pointer.borrow(), Some("B".into()));
        assert!(fx.temp_files().is_empty());
    }

    #[test]
    fn a_file_that_keeps_changing_before_anything_is_published_changes_nothing() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        let a = fx.a.clone();
        let mut round = 0;
        failpoint::on_before_publish(Some(Box::new(move |index, _| {
            if index == 0 {
                round += 1;
                fs::write(&a, format!("{{\"user\": {round}, \"key\": \"old\"}}")).unwrap();
            }
        })));
        let result = switch(&fx, &pointer);
        failpoint::on_before_publish(None);

        assert!(matches!(result, Err(AppError::Conflict(_))), "{result:?}");
        assert_eq!(fx.read(&fx.b), json!({"key": "old"}));
        assert_eq!(*pointer.borrow(), None);
        assert_eq!(state::pending(&fx.store, &fx.app).unwrap(), None);
        assert!(fx.temp_files().is_empty());
    }

    #[test]
    fn a_broken_file_stops_the_whole_operation_up_front() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        fs::write(&fx.b, "{ broken").unwrap();
        let err = switch(&fx, &pointer).expect_err("refused");
        assert!(err.to_string().contains("b.json"), "{err}");
        assert_eq!(fx.read(&fx.a), json!({"user": 1, "key": "old"}));
        assert_eq!(fs::read_to_string(&fx.b).unwrap(), "{ broken");
        assert_eq!(*pointer.borrow(), None);
        assert!(fx.temp_files().is_empty());
    }

    #[test]
    fn every_file_is_backed_up_once_before_its_first_write() {
        let fx = Fixture::new();
        let pointer = RefCell::new(None);
        switch(&fx, &pointer).unwrap();
        let backups: Vec<Vec<u8>> = fs::read_dir(fx.store.first_write_backup_dir())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| !path.to_string_lossy().ends_with(".source"))
            .map(|path| fs::read(path).unwrap())
            .collect();
        assert_eq!(backups.len(), 2);
        assert!(backups.contains(&b"{\n  \"user\": 1,\n  \"key\": \"old\"\n}".to_vec()));
    }
}

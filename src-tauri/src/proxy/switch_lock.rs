//! Per-app switch lock
//!
//! Ensures that only one switch or enter/exit-proxy operation runs at a time for the same app,
//! preventing concurrent operations from leaving the pointer, proxy route and client files
//! inconsistent.

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

/// One mutex per app type, guaranteeing that switch operations of the same app run serially.
///
/// Different apps (such as Claude and Codex) can switch in parallel.
#[derive(Clone, Default)]
pub struct SwitchLockManager {
    locks: Arc<RwLock<HashMap<String, Arc<Mutex<()>>>>>,
}

impl SwitchLockManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire the switch lock of the given app.
    ///
    /// Returns an `OwnedMutexGuard`; while it is held, other switches of the same `app_type` queue
    /// and wait.
    pub async fn lock_for_app(&self, app_type: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let locks = self.locks.read().await;
            if let Some(lock) = locks.get(app_type) {
                lock.clone()
            } else {
                drop(locks);
                let mut locks = self.locks.write().await;
                locks
                    .entry(app_type.to_string())
                    .or_insert_with(|| Arc::new(Mutex::new(())))
                    .clone()
            }
        };
        lock.lock_owned().await
    }
}

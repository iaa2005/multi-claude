//! Real-time usage statistics refresh event module
//!
//! When new data is written to the `proxy_request_logs` table (proxy logs, session sync,
//! archiving, etc.), this module emits a `usage-log-recorded` event to the frontend, so that
//! UsageDashboard invalidates its query cache immediately without waiting for the polling
//! interval.
//!
//! Design points:
//! - Global singleton AppHandle: the log writing path does not hold an AppHandle; it is shared via
//!   OnceCell.
//! - 200ms debounce merging: scenarios such as streaming responses may write multiple logs in a
//!   short time, and merging them into one event avoids repeated invalidation by the frontend.
//! - Does not block writes: a failed notification only logs a warn and does not propagate the
//!   error upward.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use tauri::{AppHandle, Emitter};

/// Name of the event the frontend listens for
pub const EVENT_USAGE_LOG_RECORDED: &str = "usage-log-recorded";

/// Debounce window: merge multiple notifications within 200ms.
const DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);

static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

/// Debounce flag: true means a scheduled task is already waiting to emit, and subsequent
/// notifications are merged into it.
static EMIT_SCHEDULED: AtomicBool = AtomicBool::new(false);

/// Called once during the application setup phase to inject the AppHandle.
///
/// Repeated calls are harmless (with OnceLock only the first write takes effect), but during
/// application startup it should only be called once by `lib.rs::run`.
pub fn init(handle: AppHandle) {
    if APP_HANDLE.set(handle).is_err() {
        log::debug!("usage_events::init 重复调用，已忽略");
    } else {
        log::info!("[usage-event] AppHandle 已注入，事件推送启用");
    }
}

/// Notify the frontend that new usage logs have been written.
///
/// The caller does **not** need to hold an AppHandle and can call this from any thread / any write
/// path. Merged internally with a 200ms debounce; never blocks the calling thread.
pub fn notify_log_recorded() {
    #[cfg(test)]
    TEST_NOTIFY_COUNT.with(|count| count.set(count.get().saturating_add(1)));

    // AppHandle not injected (typically in unit tests or before setup): just give up.
    let Some(handle) = APP_HANDLE.get() else {
        return;
    };

    // A scheduled task already exists: this notification is merged into it, no need to start
    // another thread.
    if EMIT_SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }

    let handle = handle.clone();
    std::thread::spawn(move || {
        std::thread::sleep(DEBOUNCE_WINDOW);
        // The flag must be cleared before emitting: if a new notification arrives during the
        // emit, the next debounce window schedules again, so nothing is lost.
        EMIT_SCHEDULED.store(false, Ordering::Release);

        if let Err(e) = handle.emit(EVENT_USAGE_LOG_RECORDED, ()) {
            log::warn!("emit {EVENT_USAGE_LOG_RECORDED} 失败: {e}");
        }
    });
}

#[cfg(test)]
thread_local! {
    static TEST_NOTIFY_COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_test_notify_count() -> u32 {
    TEST_NOTIFY_COUNT.with(|count| count.replace(0))
}

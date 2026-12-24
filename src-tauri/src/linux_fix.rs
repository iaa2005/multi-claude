//! Linux-only main window recovery patch.
//!
//! Fixes the "cannot click" problem in Tauri 2.x on some Linux distributions (especially Wayland /
//! certain WebKitGTK versions) after startup or after restoring from the tray / hidden state:
//!
//! - **Failure mode A** (Tauri #10746 / wry #637): the webview does not get keyboard focus after
//!   `show()`, so the first click is used by X11/Wayland as click-to-activate instead of being
//!   passed to the webview.
//! - **Failure mode B**: input region size negotiation between the GTK surface and the
//!   WebKitWebView fails on the `visible:false` → `show()` path, the whole window never responds
//!   to clicks, and only another `size_allocate` recovers it.
//! - **Failure mode C** (#7405 / #2736 / #7499): Tao 0.34's Wayland `WlHeader` wraps the
//!   `HeaderBar` in `EventBox::set_above_child(true)`, so the EventBox's GdkWindow sits on top of
//!   the buttons and swallows clicks. Web content is still clickable, but the native title bar
//!   buttons are all dead. The upstream fix is
//!   [tao#1218](https://github.com/tauri-apps/tao/pull/1218) (removes the custom CSD, released
//!   with tao 0.36 / Tauri 2.12). Until then, this module sets `above_child` back to `false` so
//!   the buttons receive pointer events again.
//!
//! This module exports [`nudge_main_window`]. The sequence is fire-and-forget with zero twitching:
//! 1. `set_focus` immediately on activation; only the current runner's first round may retry once
//!    after realize, and queued requests never steal focus late;
//! 2. Decoration reconciliation: `set_decorations` only when it differs from the setting;
//! 3. Patch the Wayland CSD `EventBox.above_child` (maximized windows go through this too, without
//!    changing geometry);
//! 4. For non-maximized windows only, additionally refresh the WebKit input region with a ±1
//!    logical pixel `LogicalSize` change. `set_size` is strictly forbidden on maximized windows
//!    (hard compositor constraint, it would drift / jitter).
//!
//! The concurrency strategy is queue-latest rather than cancelling midway: once `set_size(bumped)`
//! has been issued, it must be restored before handling the next round, so the window is never
//! left permanently at width+1.
//!
//! Every path that "puts the main window in front of the user" (normal startup, deeplink,
//! single_instance, tray show_main, lightweight exit/rebuild) should append one call after the
//! existing `set_focus()`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tauri::{LogicalSize, PhysicalSize, WebviewWindow};

static IS_NUDGING: AtomicBool = AtomicBool::new(false);

/// Keep only the latest nudge request. When lightweight mode destroys and rebuilds the window, the
/// old task is still running, so the new window's request must overwrite the queue instead of
/// being dropped by the mutual exclusion.
static PENDING_NUDGE: LatestSlot<PendingNudge> = LatestSlot::new();

/// Delay after webview realize, waiting for the GTK main loop to process the realize event.
const REALIZE_WAIT: Duration = Duration::from_millis(200);

/// Interval between the two steps of the fake resize. Tao's size API on Linux is asynchronous
/// (`gtk_window_resize` → compositor configure), and too short an interval gets coalesced.
const RESIZE_GAP: Duration = Duration::from_millis(100);

/// Extra wait before reading back for size reconciliation, to make sure the compositor has
/// processed the resize message queue.
const RECONCILE_WAIT: Duration = Duration::from_millis(500);

struct PendingNudge {
    window: WebviewWindow,
    reason: &'static str,
}

/// Overwriting slot: concurrent writes keep only the latest value, to be taken after the current
/// nudge task ends.
struct LatestSlot<T> {
    inner: Mutex<Option<T>>,
}

impl<T> LatestSlot<T> {
    const fn new() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }

    fn store(&self, value: T) {
        *self.lock() = Some(value);
    }

    fn take(&self) -> Option<T> {
        self.lock().take()
    }

    fn has(&self) -> bool {
        self.lock().is_some()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<T>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn try_acquire_nudge() -> bool {
    IS_NUDGING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
}

fn calculate_nudge_sizes(
    physical: PhysicalSize<u32>,
    scale_factor: f64,
) -> (LogicalSize<f64>, LogicalSize<f64>) {
    let scale = if scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let logical = physical.to_logical::<f64>(scale);
    let bumped = LogicalSize::new(logical.width + 1.0, logical.height);
    (logical, bumped)
}

fn has_size_drift(current: LogicalSize<f64>, expected: LogicalSize<f64>) -> bool {
    (current.width - expected.width).abs() >= 0.5 || (current.height - expected.height).abs() >= 0.5
}

fn decorations_need_restore(current: bool, desired: bool) -> bool {
    current != desired
}

fn is_window_alive(window: &WebviewWindow) -> bool {
    window.is_visible().is_ok()
}

fn is_window_visible(window: &WebviewWindow) -> bool {
    window.is_visible().unwrap_or(false)
}

fn should_retry_focus(allow_delayed_focus: bool, currently_focused: bool) -> bool {
    allow_delayed_focus && !currently_focused
}

fn next_delayed_focus_eligibility(
    allow_delayed_focus: bool,
    completed_on_live_window: bool,
) -> bool {
    allow_delayed_focus && !completed_on_live_window
}

struct NudgeGuard;

impl Drop for NudgeGuard {
    fn drop(&mut self) {
        IS_NUDGING.store(false, Ordering::SeqCst);
    }
}

/// Run the Linux-only "focus + HeaderBar + surface reactivation" sequence on the main window.
///
/// The call is fire-and-forget: it spawns an async task internally and returns immediately without
/// blocking the UI. `reason` identifies the trigger source (startup / tray-show-main etc.), for
/// troubleshooting in logs.
///
/// Only one sequence runs at a time. Later requests overwrite the queue, and after the current
/// sequence (including any bump→restore already issued) ends, it runs once more on the latest
/// window.
pub(crate) fn nudge_main_window(window: WebviewWindow, reason: &'static str) {
    let _ = window.set_focus();
    PENDING_NUDGE.store(PendingNudge { window, reason });

    if !try_acquire_nudge() {
        log::debug!("Linux: 正在执行主窗口重激活，已排队最新请求 (reason: {reason})");
        return;
    }

    tauri::async_runtime::spawn(async move {
        // Only the first live window following the launch of this activation is allowed one more
        // focus after realize. A queued request for the same window may have waited a long time
        // for the previous resize/reconcile round, and the user may have switched to another app
        // by then, so focus must not be stolen late. If the old window was destroyed by
        // lightweight mode, keep the eligibility for the queued replacement window, because its
        // immediate focus may have happened before realize.
        let mut allow_delayed_focus = true;
        loop {
            {
                let _guard = NudgeGuard;
                while let Some(PendingNudge { window, reason }) = PENDING_NUDGE.take() {
                    let completed_on_live_window =
                        run_nudge_sequence(window, reason, allow_delayed_focus).await;
                    allow_delayed_focus = next_delayed_focus_eligibility(
                        allow_delayed_focus,
                        completed_on_live_window,
                    );
                }
            }
            // The Guard has released IS_NUDGING. If another request was queued during the release
            // window, try to reacquire execution; failing to acquire means another runner has
            // taken over.
            if !PENDING_NUDGE.has() {
                break;
            }
            if !try_acquire_nudge() {
                break;
            }
        }
    });
}

async fn run_nudge_sequence(
    window: WebviewWindow,
    reason: &'static str,
    allow_delayed_focus: bool,
) -> bool {
    if !is_window_alive(&window) {
        log::debug!("Linux: 窗口已销毁，跳过重激活 (reason: {reason})");
        return false;
    }

    tokio::time::sleep(REALIZE_WAIT).await;

    if !is_window_alive(&window) {
        log::debug!("Linux: 窗口在等待 realize 期间被销毁，跳过重激活 (reason: {reason})");
        return false;
    }

    // The user has hidden it to the tray again: do not set_focus / change decorations, which
    // would map the window back.
    if !is_window_visible(&window) {
        log::debug!("Linux: 窗口已隐藏，跳过重激活 (reason: {reason})");
        return false;
    }

    if should_retry_focus(allow_delayed_focus, window.is_focused().unwrap_or(false)) {
        let _ = window.set_focus();
    }

    restore_decorations_if_needed(&window);

    // Failure mode C: the EventBox of Tao 0.34's WlHeader sits on top of the HeaderBar buttons.
    // Toggling set_resizable does not work: that only changes decoration_layout from
    // "menu:minimize,maximize,close" to "menu:minimize,close" and back, the maximize button
    // flickers, and it is not an API for rebinding the subsurface either.
    patch_wayland_header_event_box(&window);

    let is_maximized = window.is_maximized().unwrap_or(false);

    // Failure mode B: only non-maximized windows get the LogicalSize tweak. Maximized size is a
    // hard compositor constraint; set_size has no effect and causes drift and jitter. Once the
    // bump has been issued, it must be restored even if the window gets hidden afterwards.
    if !is_maximized {
        pseudo_resize_logical(&window).await;
    }

    if is_window_alive(&window) {
        log::info!(
            "Linux: 已对主窗口执行 focus + HeaderBar 控制按钮与 surface 重激活 (reason: {reason}, maximized={is_maximized})"
        );
        true
    } else {
        log::debug!("Linux: 窗口在重激活期间被销毁 (reason: {reason})");
        false
    }
}

fn restore_decorations_if_needed(window: &WebviewWindow) {
    let desired = !crate::settings::get_settings().use_app_window_controls;
    match window.is_decorated() {
        Ok(current) if decorations_need_restore(current, desired) => {
            if let Err(e) = window.set_decorations(desired) {
                log::warn!("Linux: 恢复窗口装饰失败: {e}");
            } else {
                log::info!("Linux: 已恢复窗口装饰 decorated={desired}");
            }
        }
        Ok(_) => {}
        Err(e) => log::warn!("Linux: 读取窗口装饰状态失败: {e}"),
    }
}

/// Turn off `above_child` on the EventBox in Tao 0.34's Wayland `WlHeader`.
///
/// `tao-0.34.6/src/platform_impl/linux/wayland/header.rs` puts the HeaderBar into an `EventBox`
/// and calls `set_above_child(true)`. Per the GTK docs, the EventBox's GdkWindow is stacked above
/// the child widget, so the child receives no pointer events. On X11 the buttons' own X window may
/// still be clickable; on Wayland, subsurface stacking often leaves the whole button group dead
/// (tauri#13440 / tao#1218).
///
/// The `set_decoration_layout` in `connect_resizable_notify` only switches between
/// `"menu:minimize,maximize,close"` and `"menu:minimize,close"` depending on resizability; it is
/// not an API for rebinding input.
///
/// Widgets must be changed on the GTK main thread. `run_on_main_thread` + `gtk_window()` on the
/// main thread goes through wry's inline `handle_user_message` and does not wait on itself.
fn patch_wayland_header_event_box(window: &WebviewWindow) {
    let window = window.clone();
    if let Err(e) = window.clone().run_on_main_thread(move || {
        apply_wayland_header_event_box_patch(&window);
    }) {
        log::warn!("Linux: 无法在 GTK 主线程修补 HeaderBar EventBox: {e}");
    }
}

fn apply_wayland_header_event_box_patch(window: &WebviewWindow) {
    use gtk::prelude::{Cast, EventBoxExt, GtkWindowExt};

    let gtk_window = match window.gtk_window() {
        Ok(gtk_window) => gtk_window,
        Err(e) => {
            log::warn!("Linux: 获取 gtk_window 失败: {e}");
            return;
        }
    };
    let Some(titlebar) = gtk_window.titlebar() else {
        return;
    };
    let Ok(event_box) = titlebar.downcast::<gtk::EventBox>() else {
        return;
    };
    if event_box.is_above_child() {
        event_box.set_above_child(false);
        log::info!("Linux: 已关闭 Wayland CSD EventBox above_child，标题栏按钮可接收点击");
    }
}

/// Do a ±1 logical pixel fake resize using LogicalSize, to avoid PhysicalSize +1 being truncated
/// into a no-op by the logical conversion on HiDPI.
///
/// Once `set_size(bumped)` has been issued, this function guarantees a following
/// `set_size(original)`, even if the window is hidden during RESIZE_GAP. This is why
/// generation-cancel is deliberately not used.
async fn pseudo_resize_logical(window: &WebviewWindow) {
    let (physical, scale) = match (window.inner_size(), window.scale_factor()) {
        (Ok(physical), Ok(scale)) => (physical, scale),
        (Err(e), _) => {
            log::warn!("Linux nudge: 读取 inner_size 失败，跳过伪 resize: {e}");
            return;
        }
        (_, Err(e)) => {
            log::warn!("Linux nudge: 读取 scale_factor 失败，跳过伪 resize: {e}");
            return;
        }
    };

    let (logical, bumped) = calculate_nudge_sizes(physical, scale);
    let _ = window.set_size(bumped);
    tokio::time::sleep(RESIZE_GAP).await;
    let _ = window.set_size(logical);

    tokio::time::sleep(RECONCILE_WAIT).await;
    if !is_window_alive(window) {
        return;
    }

    match (window.inner_size(), window.scale_factor()) {
        (Ok(after_physical), Ok(after_scale)) => {
            let after_scale = if after_scale > 0.0 { after_scale } else { 1.0 };
            let after_logical = after_physical.to_logical::<f64>(after_scale);
            if has_size_drift(after_logical, logical) {
                log::info!(
                    "Linux nudge 尺寸 drift: expected={:?}, got={:?}，已补偿",
                    logical,
                    after_logical
                );
                let _ = window.set_size(logical);

                if let (Ok(final_physical), Ok(final_scale)) =
                    (window.inner_size(), window.scale_factor())
                {
                    let final_scale = if final_scale > 0.0 { final_scale } else { 1.0 };
                    let final_logical = final_physical.to_logical::<f64>(final_scale);
                    if has_size_drift(final_logical, logical) {
                        log::warn!(
                            "Linux nudge 尺寸 drift 补偿后仍不一致: expected={:?}, got={:?}",
                            logical,
                            final_logical
                        );
                    }
                }
            }
        }
        (Err(e), _) => log::warn!("Linux nudge: 对账回读 inner_size 失败: {e}"),
        (_, Err(e)) => log::warn!("Linux nudge: 对账回读 scale_factor 失败: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_slot_keeps_newest_while_busy() {
        let slot = LatestSlot::new();
        slot.store("destroyed-window");
        slot.store("replacement-window");
        assert!(slot.has());
        assert_eq!(slot.take(), Some("replacement-window"));
        assert!(!slot.has());
        assert_eq!(slot.take(), None);
    }

    #[test]
    fn calculate_nudge_sizes_various_hidpi_scales() {
        let (logical, bumped) = calculate_nudge_sizes(PhysicalSize::new(800, 600), 1.0);
        assert_eq!(logical.width, 800.0);
        assert_eq!(bumped.width, 801.0);
        assert_eq!(bumped.height, 600.0);

        let (logical, bumped) = calculate_nudge_sizes(PhysicalSize::new(1000, 750), 1.25);
        assert_eq!(logical.width, 800.0);
        assert_eq!(bumped.width, 801.0);
        assert!((bumped.width - logical.width - 1.0).abs() < 1e-6);

        let (logical, bumped) = calculate_nudge_sizes(PhysicalSize::new(1600, 1200), 2.0);
        assert_eq!(logical.width, 800.0);
        assert_eq!(bumped.width, 801.0);
        assert_eq!(bumped.height, 600.0);

        let (logical, bumped) = calculate_nudge_sizes(PhysicalSize::new(800, 600), 0.0);
        assert_eq!(logical.width, 800.0);
        assert_eq!(bumped.width, 801.0);
    }

    #[test]
    fn has_size_drift_uses_half_logical_pixel() {
        let expected = LogicalSize::new(800.0, 600.0);
        assert!(!has_size_drift(LogicalSize::new(800.0, 600.0), expected));
        assert!(!has_size_drift(LogicalSize::new(800.3, 600.2), expected));
        assert!(has_size_drift(LogicalSize::new(801.0, 600.0), expected));
        assert!(has_size_drift(LogicalSize::new(800.0, 601.0), expected));
    }

    #[test]
    fn decorations_are_only_restored_on_mismatch() {
        assert!(!decorations_need_restore(true, true));
        assert!(!decorations_need_restore(false, false));
        assert!(decorations_need_restore(true, false));
        assert!(decorations_need_restore(false, true));
    }

    #[test]
    fn queued_nudges_never_retry_focus() {
        assert!(should_retry_focus(true, false));
        assert!(!should_retry_focus(false, false));
        assert!(!should_retry_focus(true, true));
    }

    #[test]
    fn destroyed_window_preserves_retry_for_replacement() {
        assert!(!next_delayed_focus_eligibility(true, true));
        assert!(next_delayed_focus_eligibility(true, false));
        assert!(!next_delayed_focus_eligibility(false, false));
    }
}

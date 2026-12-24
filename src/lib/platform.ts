// Lightweight platform detection, avoiding errors in SSR or environments
// without navigator
export const isMac = (): boolean => {
  try {
    const ua = navigator.userAgent || "";
    const plat = (navigator.platform || "").toLowerCase();
    return /mac/i.test(ua) || plat.includes("mac");
  } catch {
    return false;
  }
};

export const isWindows = (): boolean => {
  try {
    const ua = navigator.userAgent || "";
    return /windows|win32|win64/i.test(ua);
  } catch {
    return false;
  }
};

export const isLinux = (): boolean => {
  try {
    const ua = navigator.userAgent || "";
    // On Linux/Wayland/X11 the UA of WebKitGTK/Chromium usually contains Linux
    // or X11
    return (
      /linux|x11/i.test(ua) && !/android/i.test(ua) && !isMac() && !isWindows()
    );
  } catch {
    return false;
  }
};

// Disable all drag regions on Linux to avoid window event anomalies related to
// gtk_window_begin_move_drag under Wayland (Tauri #13440). Original drag
// behavior is kept on macOS; the Windows project never relied on this.
//
// These constants are designed to be consumed by JSX attribute spread
// (`{...DRAG_REGION_ATTR}`), because `data-tauri-drag-region` is an attribute
// presence check on the wry side and the attribute must not be rendered at all
// to count as disabled; an empty string or "false" still triggers it.
export const DRAG_REGION_ENABLED = !isLinux();

export const DRAG_REGION_ATTR: Record<string, unknown> = DRAG_REGION_ENABLED
  ? { "data-tauri-drag-region": true }
  : {};

export const DRAG_REGION_STYLE: Record<string, unknown> = DRAG_REGION_ENABLED
  ? { WebkitAppRegion: "drag" }
  : {};

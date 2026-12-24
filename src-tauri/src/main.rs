// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Set WebKit environment variables on Linux to work around DMA-BUF rendering problems.
    // On some Linux systems (e.g. Debian 13.2, Nvidia GPU), WebKitGTK's DMA-BUF renderer may
    // cause a white/black screen.
    // Reference: https://github.com/tauri-apps/tauri/issues/9394
    #[cfg(target_os = "linux")]
    {
        if std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").is_err() {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
        // Disable WebKitGTK compositing mode to avoid webview crashes on resize and surface
        // negotiation problems under some Wayland compositors (the whole window UI does not
        // respond to clicks and only recovers after maximize-then-restore).
        // Reference: https://github.com/tauri-apps/tauri/issues/9394
        if std::env::var("WEBKIT_DISABLE_COMPOSITING_MODE").is_err() {
            std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
        }

        // The AppImage GTK startup hook (linuxdeploy-plugin-gtk.sh) unconditionally does `export
        // GDK_BACKEND=x11` to force XWayland, to avoid historical Wayland crashes
        // (tauri-apps/tauri#8541). But on newer Wayland + NVIDIA setups, forcing XWayland instead
        // leaves the WebKitGTK webview receiving no pointer events (the title bar is clickable,
        // the web content is not) and a black screen after resize; going back to native Wayland
        // fixes it, and the crash no longer reproduces on WebKitGTK 2.52. Because the hook
        // overrides a user-preset GDK_BACKEND, an escape hatch the hook does not touch is
        // provided here: set CC_SWITCH_GDK_BACKEND=wayland to force the override; default
        // behavior is unchanged (zero regression).
        if let Ok(backend) = std::env::var("CC_SWITCH_GDK_BACKEND") {
            if !backend.is_empty() {
                std::env::set_var("GDK_BACKEND", backend);
            }
        }
    }

    cc_switch_lib::run();
}

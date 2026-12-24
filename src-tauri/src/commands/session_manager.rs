#![allow(non_snake_case)]

use tauri::ipc::{Channel, Response};
use tauri_plugin_dialog::DialogExt;

use crate::session_manager;
use crate::session_manager::cache::chunk_ranges;
use crate::session_manager::content::{self, BlockContent};
use crate::session_manager::model::{ContentRef, ImageRef, TranscriptChunk};

#[tauri::command]
pub async fn list_sessions() -> Result<Vec<session_manager::SessionMeta>, String> {
    let sessions = tauri::async_runtime::spawn_blocking(session_manager::scan_sessions)
        .await
        .map_err(|e| format!("Failed to scan sessions: {e}"))?;
    Ok(sessions)
}

/// Return all messages at once (compatible with the old frontend; one-off scenarios such as "copy
/// the whole thing" also use it). Goes through the parse cache.
#[tauri::command]
pub async fn get_session_messages(
    providerId: String,
    sourcePath: String,
) -> Result<Vec<session_manager::SessionMessage>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::load_transcript(&providerId, &sourcePath)
            .map(|loaded| loaded.transcript.messages.clone())
    })
    .await
    .map_err(|e| format!("Failed to load session messages: {e}"))?
}

/// Stream a session in chunks (§5.1, decision D1): sends `Header` → several `Messages` → `Done` in
/// order.
///
/// On a read failure, first send an `Error` packet, then return `Err` with the same message; the
/// frontend handles either one.
#[tauri::command]
pub async fn stream_session_messages(
    providerId: String,
    sourcePath: String,
    onChunk: Channel<TranscriptChunk>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let loaded = match session_manager::load_transcript(&providerId, &sourcePath) {
            Ok(loaded) => loaded,
            Err(message) => {
                let _ = onChunk.send(TranscriptChunk::Error {
                    message: message.clone(),
                });
                return Err(message);
            }
        };
        let transcript = loaded.transcript;
        let send = |chunk: TranscriptChunk| {
            onChunk
                .send(chunk)
                .map_err(|e| format!("Failed to send session chunk: {e}"))
        };

        send(TranscriptChunk::Header {
            total: transcript.messages.len(),
            turns: transcript.turns.clone(),
            cached: loaded.cached,
            parse_ms: loaded.parse_ms,
        })?;
        for (start, end) in chunk_ranges(&transcript.message_bytes) {
            send(TranscriptChunk::Messages {
                start,
                messages: transcript.messages[start..end].to_vec(),
            })?;
        }
        send(TranscriptChunk::Done {
            payload_bytes: transcript.approx_bytes as u64,
        })
    })
    .await
    .map_err(|e| format!("Failed to stream session messages: {e}"))?
}

/// Get the full text of tool output / arguments / thinking / diff by [`ContentRef`], paged by
/// characters (default and maximum 512K characters per page).
#[tauri::command]
pub async fn get_session_block_content(
    providerId: String,
    sourcePath: String,
    contentRef: ContentRef,
    offset: Option<u32>,
    limit: Option<u32>,
) -> Result<BlockContent, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = content::validate_source(&providerId, &sourcePath)?;
        let full = content::resolve_content_ref(&source, &contentRef)?;
        Ok(content::paginate(&full, offset, limit))
    })
    .await
    .map_err(|e| format!("Failed to load block content: {e}"))?
}

/// Read the raw bytes of a session image (decision D2); the frontend creates a Blob URL according
/// to `ImageRef.mediaType`.
#[tauri::command]
pub async fn get_session_image(
    providerId: String,
    sourcePath: String,
    image: ImageRef,
) -> Result<Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = content::validate_source(&providerId, &sourcePath)?;
        content::load_image(&source, &image).map(Response::new)
    })
    .await
    .map_err(|e| format!("Failed to load session image: {e}"))?
}

/// Show an existing file or directory in the file manager (decision D3); "open with the default
/// program" is not offered.
#[tauri::command]
pub async fn reveal_session_path(path: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = content::resolve_reveal_path(&path)?;
        tauri_plugin_opener::reveal_item_in_dir(&path)
            .map_err(|_| "无法在文件管理器中显示该路径".to_string())?;
        Ok(true)
    })
    .await
    .map_err(|e| format!("Failed to reveal path: {e}"))?
}

/// Resume a session in the terminal the user chose.
///
/// # Security boundary: `command` is deliberately not validated
///
/// This command accepts any string from the renderer and ultimately hands it to a shell. Several
/// external audits reported this as "arbitrary command execution over IPC"; it is explicitly
/// recorded here as a **known and accepted risk**, not a defect to be fixed.
///
/// The basis is that this application treats the renderer as a trusted boundary. The following
/// facts support this judgment, each verified one by one (2026-07):
///
/// 1. There is only one `dangerouslySetInnerHTML` in the whole codebase (`ProviderIcon.tsx`); its
///    input is an icon **name**, and after being gated by `hasIcon()` the SVG is taken from a
///    hand-maintained build-time registry. Users and deep links can only supply a name, not markup
///    content
/// 2. The frontend has no `eval` / `new Function`
/// 3. `frontendDist` in `tauri.conf.json` points to the bundled output, and the webview loads no
///    remote origin; there is no `<iframe>` / `<webview>` in the UI either
/// 4. The CSP is `script-src 'self'`: neither inline scripts nor external scripts are allowed
///
/// So the premise "an attacker can call this IPC", when it holds, already means they can execute
/// code as the current user; in that case going through this command gains them nothing more.
///
/// # What would overturn this conclusion
///
/// If any of the four points above stops holding, this command must be changed to **accept only
/// session / provider identifiers and have the backend rebuild the command from the session
/// record**. Specific triggers:
///
/// - Rendering any rich text / HTML / SVG content that comes from the network or config files
/// - Introducing `<iframe>` or `<webview>`, or letting the webview navigate to a remote origin
/// - Loosening the CSP's `script-src` (for example to load third-party scripts or an analytics
///   SDK)
/// - Introducing any mechanism that executes external code inside the renderer
///
/// By contrast, the handling of `cwd` is **not** covered by this exemption: it is a project path
/// scanned from disk, which may contain `$(...)` in normal use regardless of whether the renderer
/// is trusted, so it is fully single-quote escaped in `session_manager::terminal::shell_escape`.
#[tauri::command]
pub async fn launch_session_terminal(
    command: String,
    cwd: Option<String>,
    custom_config: Option<String>,
) -> Result<bool, String> {
    let command = command.clone();
    let cwd = cwd.clone();
    let custom_config = custom_config.clone();

    // Read preferred terminal from global settings
    let preferred = crate::settings::get_preferred_terminal();
    // Map global setting terminal names to session terminal names
    // Global uses "iterm2", session terminal uses "iterm"
    let target = match preferred.as_deref() {
        Some("iterm2") => "iterm".to_string(),
        Some(t) => t.to_string(),
        None => "terminal".to_string(), // Default to Terminal.app on macOS
    };

    tauri::async_runtime::spawn_blocking(move || {
        session_manager::terminal::launch_terminal(
            &target,
            &command,
            cwd.as_deref(),
            custom_config.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("Failed to launch terminal: {e}"))??;

    Ok(true)
}

#[tauri::command]
pub async fn delete_session(
    providerId: String,
    sessionId: String,
    sourcePath: String,
) -> Result<bool, String> {
    let provider_id = providerId.clone();
    let session_id = sessionId.clone();
    let source_path = sourcePath.clone();

    tauri::async_runtime::spawn_blocking(move || {
        session_manager::delete_session(&provider_id, &session_id, &source_path)
    })
    .await
    .map_err(|e| format!("Failed to delete session: {e}"))?
}

#[tauri::command]
pub async fn delete_sessions(
    items: Vec<session_manager::DeleteSessionRequest>,
) -> Result<Vec<session_manager::DeleteSessionOutcome>, String> {
    tauri::async_runtime::spawn_blocking(move || session_manager::delete_sessions(&items))
        .await
        .map_err(|e| format!("Failed to delete sessions: {e}"))
}

/// Export a session as a Markdown file: the backend opens the save dialog and writes it. The write
/// path can only be the location the user picked in the dialog; the frontend cannot specify an
/// arbitrary path. Returns `None` if the user cancels, otherwise the save path.
#[tauri::command]
pub async fn export_session_markdown<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    #[allow(non_snake_case)] defaultName: String,
    content: String,
) -> Result<Option<String>, String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("Markdown", &["md"])
            .set_file_name(&defaultName)
            .blocking_save_file()
    })
    .await
    .map_err(|e| format!("打开保存对话框失败: {e}"))?;

    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked
        .into_path()
        .map_err(|e| format!("无效的保存路径: {e}"))?;
    crate::config::write_text_file(&path, &content).map_err(|e| e.to_string())?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

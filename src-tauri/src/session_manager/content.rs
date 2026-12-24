//! Session source validation and on-demand content fetching.
//!
//! The `sourcePath`, [`ContentRef`] and [`ImageRef`] sent back by the frontend are all untrusted:
//!
//! - [`validate_source`]: `sourcePath` must fall under the session root directory of the
//!   corresponding provider (compared after canonicalization; symlinks are resolved to the real
//!   location before judging), and SQLite sources only accept the provider's own database
//! - [`resolve_content_ref`]: validates by kind, then reads the full text, ≤ 32MB per request
//! - [`load_image`]: inline images are validated as a ContentRef and decoded; local images are
//!   only allowed from session-related directories, ≤ 20MB

use std::borrow::Cow;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use base64::Engine;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::Value;

use super::model::{ContentRef, ImageRef, ImageSource};
use super::providers::{hermes, opencode};
use super::{canonicalize_existing_path, provider_roots};

/// Upper limit on the full text read at once
pub const MAX_TEXT_BYTES: u64 = 32 * 1024 * 1024;
/// Upper limit on images (after decoding)
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
/// Default / maximum number of characters per page of `get_session_block_content` (512K characters
/// ≤ 2MB UTF-8)
pub const MAX_PAGE_CHARS: u32 = 512 * 1024;

/// Common message when a JSONL range does not match the current file
const STALE: &str = "会话已更新，请重新读取";
const NOT_TEXT: &str = "引用的内容不是文本";
const OUTSIDE: &str = "引用的路径不在会话目录内";
const TOO_LARGE_TEXT: &str = "内容超过 32MB，请直接打开源文件查看";
const TOO_LARGE_IMAGE: &str = "图片超过 20MB，无法预览";

/// Extensions allowed for local images (SVG is rejected separately: it may contain scripts, so the
/// frontend only shows the path)
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// A validated session source.
#[derive(Debug, Clone)]
pub struct ValidatedSource {
    pub provider_id: String,
    /// The original sourcePath passed by the frontend (used for the cache key and
    /// `session_manager::load_messages` dispatch)
    pub raw: String,
    pub location: SourceLocation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceLocation {
    /// A file or directory (old OpenCode storage is a message directory); both `path` and `root`
    /// are canonicalized
    Path { path: PathBuf, root: PathBuf },
    /// A session in SQLite; `db` is canonicalized and equals the provider's own database
    Sqlite { db: PathBuf, session_id: String },
}

impl ValidatedSource {
    /// The path handed to the parser: file sources use the canonicalized path, ensuring that what
    /// is read is the file that was validated
    pub fn load_path(&self) -> String {
        match &self.location {
            SourceLocation::Path { path, .. } => path.to_string_lossy().into_owned(),
            SourceLocation::Sqlite { .. } => self.raw.clone(),
        }
    }

    /// Directory where tool output is saved to disk: `<sourcePath without extension>/` (Claude
    /// `<sessionId>/tool-results/`)
    fn sidecar_base(&self) -> Option<PathBuf> {
        match &self.location {
            SourceLocation::Path { path, .. } if path.is_file() => Some(path.with_extension("")),
            SourceLocation::Path { path, .. } => Some(path.clone()),
            SourceLocation::Sqlite { .. } => None,
        }
    }
}

/// Validate that `sourcePath` belongs where it claims, see the module docs.
pub fn validate_source(provider_id: &str, source_path: &str) -> Result<ValidatedSource, String> {
    let location = match provider_id {
        "mcode" => {
            let id = source_path
                .strip_prefix("mcode:")
                .filter(|id| !id.is_empty())
                .ok_or("Invalid MCode session source")?;
            SourceLocation::Sqlite {
                db: canonicalize_existing_path(
                    &super::providers::mcode::database_path(),
                    "MCode database",
                )?,
                session_id: id.to_string(),
            }
        }
        "opencode" if source_path.starts_with("sqlite:") => validate_sqlite_source(
            source_path,
            opencode::parse_sqlite_source(source_path),
            &crate::opencode_config::get_opencode_db_path(),
        )?,
        "hermes" if source_path.starts_with("sqlite:") => validate_sqlite_source(
            source_path,
            hermes::parse_sqlite_source(source_path),
            &crate::hermes_config::get_hermes_dir().join("state.db"),
        )?,
        _ => {
            let roots = provider_roots(provider_id)?;
            let source = codex_source_or_sibling(provider_id, Path::new(source_path));
            let (root, path) = resolve_under_roots(provider_id, &source, &roots)?;
            SourceLocation::Path { path, root }
        }
    };
    Ok(ValidatedSource {
        provider_id: provider_id.to_string(),
        raw: source_path.to_string(),
        location,
    })
}

/// After the frontend gets `sourcePath`, Codex may compress it into `.jsonl.zst` (or decompress it
/// back when resuming the conversation); if the original path is gone, switch to the other form.
/// The content is the same, so line-offset references stay valid.
pub(super) fn codex_source_or_sibling<'a>(provider_id: &str, source: &'a Path) -> Cow<'a, Path> {
    if provider_id != "codex" || source.exists() {
        return Cow::Borrowed(source);
    }
    match crate::codex_rollout_file::sibling(source) {
        Some(sibling) if sibling.exists() => Cow::Owned(sibling),
        _ => Cow::Borrowed(source),
    }
}

/// Require that the canonicalized `source` lies under some (existing) root, and return the
/// canonicalized `(root, source)` paths. Deleting and reading sessions share this check.
pub(super) fn resolve_under_roots(
    provider_id: &str,
    source: &Path,
    roots: &[PathBuf],
) -> Result<(PathBuf, PathBuf), String> {
    let validated_source = canonicalize_existing_path(source, "session source")?;

    let mut saw_existing_root = false;
    for root in roots {
        if !root.exists() {
            continue;
        }
        saw_existing_root = true;
        let validated_root = canonicalize_existing_path(root, "session root")?;
        if validated_source.starts_with(&validated_root) {
            return Ok((validated_root, validated_source));
        }
    }

    if !saw_existing_root {
        return Err(format!(
            "Session root not found for provider {provider_id}: {}",
            roots
                .first()
                .map(|root| root.display().to_string())
                .unwrap_or_else(|| "<none>".to_string())
        ));
    }

    Err(format!(
        "Session source path is outside provider roots: {}",
        source.display()
    ))
}

fn validate_sqlite_source(
    raw: &str,
    parsed: Option<(PathBuf, String)>,
    expected_db: &Path,
) -> Result<SourceLocation, String> {
    let (db, session_id) = parsed.ok_or_else(|| format!("Invalid SQLite session source: {raw}"))?;
    let db = canonicalize_existing_path(&db, "session database")?;
    let expected = canonicalize_existing_path(expected_db, "session database")?;
    if db != expected {
        return Err("Session database is not the provider's own database".to_string());
    }
    Ok(SourceLocation::Sqlite { db, session_id })
}

// ── ContentRef ──────────────────────────────────────────────────────

/// Paginated full text (§5.1 `BlockContent`). `offset` / `limit` / `total_len` are all counted in
/// characters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockContent {
    pub text: String,
    pub total_len: u32,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
}

/// Slice the characters `[offset, offset + limit)` from the full text; `limit` defaults to and is
/// capped at [`MAX_PAGE_CHARS`].
pub fn paginate(full: &str, offset: Option<u32>, limit: Option<u32>) -> BlockContent {
    let offset = offset.unwrap_or(0) as usize;
    let limit = limit.unwrap_or(MAX_PAGE_CHARS).clamp(1, MAX_PAGE_CHARS) as usize;
    let total = full.chars().count();
    let text: String = full.chars().skip(offset).take(limit).collect();
    let end = offset.saturating_add(limit);
    let truncated = end < total;
    BlockContent {
        text,
        total_len: total.min(u32::MAX as usize) as u32,
        truncated,
        next_offset: truncated.then(|| end.min(u32::MAX as usize) as u32),
    }
}

/// Validate by kind and read the full text pointed to by a [`ContentRef`].
pub fn resolve_content_ref(
    source: &ValidatedSource,
    content: &ContentRef,
) -> Result<String, String> {
    match content {
        ContentRef::Jsonl {
            offset,
            len,
            pointer,
        } => {
            let path = jsonl_path(source)?;
            let line = read_jsonl_line(&path, *offset, *len)?;
            let value: Value = serde_json::from_slice(&line).map_err(|_| STALE.to_string())?;
            extract_text(&value, pointer)
        }
        ContentRef::Sqlite {
            table,
            id,
            column,
            pointer,
        } => {
            let SourceLocation::Sqlite { db, session_id } = &source.location else {
                return Err(STALE.to_string());
            };
            let raw = read_sqlite_cell(&source.provider_id, db, session_id, table, id, column)?;
            if pointer.is_empty() {
                return Ok(raw);
            }
            let value: Value = serde_json::from_str(&raw).map_err(|_| STALE.to_string())?;
            extract_text(&value, pointer)
        }
        ContentRef::File { rel_path, pointer } => {
            let SourceLocation::Path { root, .. } = &source.location else {
                return Err(OUTSIDE.to_string());
            };
            let file = safe_join(root, rel_path)?;
            let bytes = read_limited(&file, MAX_TEXT_BYTES, TOO_LARGE_TEXT)?;
            let value: Value = if source.provider_id == "gemini" {
                // The pointer is numbered by the parser's restored `/messages/<i>`, so JSONL must
                // be replayed the same way
                std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(super::providers::gemini::parse_session_document)
                    .ok_or_else(|| STALE.to_string())?
            } else {
                serde_json::from_slice(&bytes).map_err(|_| STALE.to_string())?
            };
            // Multiple Gemini thoughts are merged into one block: format by the same rule as the
            // parser instead of returning JSON
            if source.provider_id == "gemini" && pointer.ends_with("/thoughts") {
                if let Some(thoughts) = value
                    .pointer(pointer)
                    .and_then(super::providers::gemini::format_thoughts)
                {
                    return Ok(thoughts.text);
                }
            }
            extract_text(&value, pointer)
        }
        ContentRef::Sidecar { rel_path } => {
            let base = source.sidecar_base().ok_or_else(|| OUTSIDE.to_string())?;
            let SourceLocation::Path { root, .. } = &source.location else {
                return Err(OUTSIDE.to_string());
            };
            let base = canonicalize_existing_path(&base, "sidecar directory")
                .map_err(|_| "附属输出目录不存在".to_string())?;
            if !base.starts_with(root) {
                return Err(OUTSIDE.to_string());
            }
            let file = safe_join(&base, rel_path)?;
            let bytes = read_limited(&file, MAX_TEXT_BYTES, TOO_LARGE_TEXT)?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
}

/// Name of the Grok Build session body file: sourcePath is `summary.json` in the same directory
pub(crate) const GROK_CHAT_HISTORY: &str = "chat_history.jsonl";

/// The file that `ContentRef::Jsonl` points to. Usually the session source itself; the Grok Build
/// source is `summary.json` and the body is in `chat_history.jsonl`, a fixed name in the same
/// directory. Only this file name is accepted, and after canonicalization it must still be inside
/// the session root.
fn jsonl_path(source: &ValidatedSource) -> Result<PathBuf, String> {
    let SourceLocation::Path { path, root } = &source.location else {
        return Err(STALE.to_string());
    };
    if source.provider_id != "grokbuild" {
        return Ok(path.clone());
    }
    if path.file_name().and_then(|name| name.to_str()) != Some("summary.json") {
        return Err(OUTSIDE.to_string());
    }
    let chat = path
        .with_file_name(GROK_CHAT_HISTORY)
        .canonicalize()
        .map_err(|_| "会话正文文件不存在".to_string())?;
    if !chat.starts_with(root)
        || chat.file_name().and_then(|n| n.to_str()) != Some(GROK_CHAT_HISTORY)
    {
        return Err(OUTSIDE.to_string());
    }
    Ok(chat)
}

/// Read one line of JSONL: the range must be inside the file, the previous byte must be a newline
/// (or the start of the file), and it must end with a newline or end of file with no newline in
/// between. `len` may or may not include the trailing `\n`.
fn read_jsonl_line(path: &Path, offset: u64, len: u32) -> Result<Vec<u8>, String> {
    if len == 0 {
        return Err(STALE.to_string());
    }
    if u64::from(len) > MAX_TEXT_BYTES {
        return Err(TOO_LARGE_TEXT.to_string());
    }
    let end = offset
        .checked_add(u64::from(len))
        .ok_or_else(|| STALE.to_string())?;
    // Read one extra byte before and after, to check line boundaries
    let start = offset.saturating_sub(1);
    let (buf, more_after_end) = if crate::codex_rollout_file::is_compressed(path) {
        read_compressed_window(path, start, end)?
    } else {
        read_plain_window(path, start, end)?
    };

    let line_start = (offset - start) as usize;
    if offset > 0 && buf[0] != b'\n' {
        return Err(STALE.to_string());
    }
    let mut line = &buf[line_start..line_start + len as usize];
    if line.last() == Some(&b'\n') {
        line = &line[..line.len() - 1];
    } else if more_after_end {
        let next = buf[buf.len() - 1];
        if next != b'\n' && next != b'\r' {
            return Err(STALE.to_string());
        }
    }
    if line.last() == Some(&b'\r') {
        line = &line[..line.len() - 1];
    }
    if line.is_empty() || line.contains(&b'\n') {
        return Err(STALE.to_string());
    }
    Ok(line.to_vec())
}

/// Read `[start, end]` (including one byte past the end, if any); the second value says whether
/// there is more content after `end`.
fn read_plain_window(path: &Path, start: u64, end: u64) -> Result<(Vec<u8>, bool), String> {
    let mut file = File::open(path).map_err(|_| "无法读取会话文件".to_string())?;
    let file_len = file
        .metadata()
        .map_err(|_| "无法读取会话文件".to_string())?
        .len();
    if end > file_len {
        return Err(STALE.to_string());
    }
    let read_end = (end + 1).min(file_len);
    let mut buf = vec![0u8; (read_end - start) as usize];
    file.seek(SeekFrom::Start(start))
        .and_then(|_| file.read_exact(&mut buf))
        .map_err(|_| STALE.to_string())?;
    Ok((buf, end < file_len))
}

/// Codex compressed rollouts (`.jsonl.zst`) cannot be randomly seeked: offsets are computed on the
/// decompressed content, so decompress from the start, discard `start` bytes, then read the
/// window.
fn read_compressed_window(path: &Path, start: u64, end: u64) -> Result<(Vec<u8>, bool), String> {
    let mut reader =
        crate::codex_rollout_file::open_reader(path).map_err(|_| "无法读取会话文件".to_string())?;
    let skipped = std::io::copy(&mut (&mut reader).take(start), &mut std::io::sink())
        .map_err(|_| STALE.to_string())?;
    if skipped < start {
        return Err(STALE.to_string());
    }
    let mut buf = Vec::new();
    reader
        .take(end + 1 - start)
        .read_to_end(&mut buf)
        .map_err(|_| STALE.to_string())?;
    let wanted = (end - start) as usize;
    if buf.len() < wanted {
        return Err(STALE.to_string());
    }
    let more_after_end = buf.len() > wanted;
    Ok((buf, more_after_end))
}

/// Get text by JSON Pointer:
/// - String → as is
/// - Array → string items or `{text}` items joined by line (the content array of Claude
///   tool_result)
/// - Object / array without text items → pretty-printed JSON (tool argument `input_full`)
/// - Number / boolean / null → rejected
fn extract_text(value: &Value, pointer: &str) -> Result<String, String> {
    let target = if pointer.is_empty() {
        value
    } else {
        value.pointer(pointer).ok_or_else(|| STALE.to_string())?
    };
    match target {
        Value::String(text) => Ok(text.clone()),
        Value::Array(items) => {
            let texts: Vec<&str> = items
                .iter()
                .filter_map(|item| match item {
                    Value::String(text) => Some(text.as_str()),
                    Value::Object(map) => map.get("text").and_then(Value::as_str),
                    _ => None,
                })
                .collect();
            if texts.is_empty() {
                pretty_json(target)
            } else {
                Ok(texts.join("\n"))
            }
        }
        Value::Object(_) => pretty_json(target),
        _ => Err(NOT_TEXT.to_string()),
    }
}

fn pretty_json(value: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(value).map_err(|_| NOT_TEXT.to_string())
}

/// The (table, column) pairs each provider allows fetching; id and session_id are bound as
/// parameters, ensuring only rows of this session can be read
fn sqlite_allowed(provider_id: &str, table: &str, column: &str) -> bool {
    let (tables, columns): (&[&str], &[&str]) = match provider_id {
        "opencode" => (
            &["part", "message", "session_message"],
            &["data", "content"],
        ),
        // Hermes: body, full reasoning, tool_calls JSON (arguments taken by pointer)
        "hermes" => (&["messages"], &["content", "reasoning", "tool_calls"]),
        _ => (&[], &[]),
    };
    tables.contains(&table) && columns.contains(&column)
}

fn read_sqlite_cell(
    provider_id: &str,
    db: &Path,
    session_id: &str,
    table: &str,
    id: &str,
    column: &str,
) -> Result<String, String> {
    if !sqlite_allowed(provider_id, table, column) {
        return Err("不支持的内容引用".to_string());
    }
    let conn = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| "无法打开会话数据库".to_string())?;
    // Table and column names come from the whitelist above, so they can be concatenated safely
    let sql = format!(
        "SELECT length(CAST({column} AS BLOB)), {column} FROM {table} WHERE id = ?1 AND session_id = ?2"
    );
    let (size, cell): (Option<i64>, rusqlite::types::Value) = conn
        .query_row(&sql, rusqlite::params![id, session_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|_| STALE.to_string())?;
    if size.unwrap_or(0) as u64 > MAX_TEXT_BYTES {
        return Err(TOO_LARGE_TEXT.to_string());
    }
    match cell {
        rusqlite::types::Value::Text(text) => Ok(text),
        rusqlite::types::Value::Blob(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        _ => Err(NOT_TEXT.to_string()),
    }
}

/// Join a relative path under `base`: only normal path segments are allowed; after joining,
/// canonicalize (resolving symlinks) and confirm it is still inside `base`.
fn safe_join(base: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let rel = Path::new(rel_path);
    if rel_path.is_empty()
        || !rel
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(OUTSIDE.to_string());
    }
    let base = base
        .canonicalize()
        .map_err(|_| "会话目录不存在".to_string())?;
    let joined = base
        .join(rel)
        .canonicalize()
        .map_err(|_| "引用的文件不存在".to_string())?;
    if !joined.starts_with(&base) {
        return Err(OUTSIDE.to_string());
    }
    Ok(joined)
}

/// Read a whole file, rejecting anything over `max` bytes (check the metadata first, then limit
/// again while reading in case the file grows during the read)
fn read_limited(path: &Path, max: u64, too_large: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|_| "无法读取文件".to_string())?;
    let meta = file.metadata().map_err(|_| "无法读取文件".to_string())?;
    if !meta.is_file() {
        return Err("引用的不是文件".to_string());
    }
    if meta.len() > max {
        return Err(too_large.to_string());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取文件".to_string())?;
    if bytes.len() as u64 > max {
        return Err(too_large.to_string());
    }
    Ok(bytes)
}

// ── Images ────────────────────────────────────────────────────────────

/// Read the raw image bytes. `Inline` is validated as a ContentRef and base64 decoded; for
/// `LocalFile` see [`local_image_dirs`].
pub fn load_image(source: &ValidatedSource, image: &ImageRef) -> Result<Vec<u8>, String> {
    match &image.source {
        ImageSource::Inline { content } => {
            let encoded = resolve_content_ref(source, content)?;
            decode_inline_image(&encoded, MAX_IMAGE_BYTES)
        }
        ImageSource::LocalFile { path } => {
            let canonical = canonical_local_image(path)?;
            let mut allowed = local_image_dirs(source);
            if !allowed.iter().any(|dir| canonical.starts_with(dir)) {
                // Check the session's project_dir last (requires scanning that provider's session
                // list)
                if let Some(project) = project_dir_for(source) {
                    allowed.push(project);
                }
            }
            read_local_image(&canonical, &allowed, MAX_IMAGE_BYTES)
        }
    }
}

/// Strip the `data:<mime>;base64,` prefix and decode; the encoded length is checked roughly first,
/// then the limit is checked precisely after decoding.
fn decode_inline_image(encoded: &str, max: u64) -> Result<Vec<u8>, String> {
    let data = match encoded.strip_prefix("data:") {
        Some(rest) => rest
            .split_once(',')
            .map(|(_, data)| data)
            .ok_or("图片数据格式无效")?,
        None => encoded,
    };
    if data.len() as u64 > max / 3 * 4 + 8 {
        return Err(TOO_LARGE_IMAGE.to_string());
    }
    let engine = base64::engine::general_purpose::STANDARD;
    let bytes = engine.decode(data.trim()).or_else(|_| {
        let compact: String = data.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        engine.decode(compact)
    });
    let bytes = bytes.map_err(|_| "图片数据格式无效".to_string())?;
    if bytes.len() as u64 > max {
        return Err(TOO_LARGE_IMAGE.to_string());
    }
    Ok(bytes)
}

/// Canonicalize a local image path: accept an absolute path or a `file://` URL, and only bitmap
/// extensions are allowed
fn canonical_local_image(path: &str) -> Result<PathBuf, String> {
    let path = if path.starts_with("file://") {
        url::Url::parse(path)
            .ok()
            .and_then(|url| url.to_file_path().ok())
            .ok_or("图片路径无效")?
    } else {
        PathBuf::from(path)
    };
    if !path.is_absolute() {
        return Err("图片路径无效".to_string());
    }
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "svg" {
        return Err("SVG 图片不直接显示".to_string());
    }
    if !IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        return Err("不支持的图片格式".to_string());
    }
    path.canonicalize()
        .map_err(|_| "图片文件不存在".to_string())
}

/// Directories allowed for local images (all canonicalized): session root, session attachment
/// directory, provider's own directory
fn local_image_dirs(source: &ValidatedSource) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let SourceLocation::Path { root, .. } = &source.location {
        dirs.push(root.clone());
    }
    if let Some(base) = source.sidecar_base() {
        dirs.push(base);
    }
    if source.provider_id == "codex" {
        dirs.push(crate::codex_config::get_codex_config_dir().join("visualizations"));
    }
    dirs.into_iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect()
}

fn read_local_image(canonical: &Path, allowed: &[PathBuf], max: u64) -> Result<Vec<u8>, String> {
    if !allowed.iter().any(|dir| canonical.starts_with(dir)) {
        return Err("图片不在会话项目或工具目录内，无法预览".to_string());
    }
    read_limited(canonical, max, TOO_LARGE_IMAGE)
}

/// The session's project directory: looked up by sourcePath in that provider's session list (the
/// scan has a file-level cache), and the result is remembered by (provider, sourcePath). Not used
/// when the project directory is the filesystem root.
fn project_dir_for(source: &ValidatedSource) -> Option<PathBuf> {
    static PROJECT_DIRS: LazyLock<Mutex<std::collections::HashMap<(String, String), PathBuf>>> =
        LazyLock::new(Default::default);

    let key = (source.provider_id.clone(), source.raw.clone());
    if let Some(dir) = PROJECT_DIRS.lock().ok()?.get(&key) {
        return Some(dir.clone());
    }

    use super::providers::{
        claude, codex, gemini, grokbuild, hermes, mcode, openclaw, opencode, pi,
    };
    let sessions = match source.provider_id.as_str() {
        "codex" => codex::scan_sessions(),
        "claude" => claude::scan_sessions(),
        "opencode" => opencode::scan_sessions(),
        "openclaw" => openclaw::scan_sessions(),
        "gemini" => gemini::scan_sessions(),
        "grokbuild" => grokbuild::scan_sessions(),
        "hermes" => hermes::scan_sessions(),
        "pi" => pi::scan_sessions(),
        "mcode" => mcode::scan_sessions(),
        _ => return None,
    };
    let project = sessions
        .into_iter()
        .find(|meta| meta.source_path.as_deref() == Some(source.raw.as_str()))?
        .project_dir?;
    let dir = Path::new(&project).canonicalize().ok()?;
    // The filesystem root has no parent: do not treat the whole disk as the project directory
    dir.parent()?;
    if let Ok(mut map) = PROJECT_DIRS.lock() {
        map.insert(key, dir.clone());
    }
    Some(dir)
}

/// Path validation for `reveal_session_path`: an absolute path or `file://` URL that must already
/// exist. It only locates the file in the file manager without opening it, so the directory is not
/// restricted.
pub fn resolve_reveal_path(path: &str) -> Result<PathBuf, String> {
    let path = if path.starts_with("file://") {
        url::Url::parse(path)
            .ok()
            .and_then(|url| url.to_file_path().ok())
            .ok_or("路径无效")?
    } else {
        PathBuf::from(path)
    };
    if !path.is_absolute() {
        return Err("路径无效".to_string());
    }
    path.canonicalize().map_err(|_| "路径不存在".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn jsonl_ref_reads_same_line_from_compressed_rollout() {
        let temp = tempdir().expect("tempdir");
        let plain = temp.path().join("rollout-a.jsonl");
        let compressed = temp.path().join("rollout-a.jsonl.zst");
        // The last line has no newline, covering the "end of file terminates" branch
        let text = "{\"a\":1}\n{\"b\":\"two\"}\r\n{\"c\":3}";
        std::fs::write(&plain, text).expect("write plain");
        std::fs::write(
            &compressed,
            zstd::stream::encode_all(text.as_bytes(), 3).expect("encode"),
        )
        .expect("write zst");

        let mut offset = 0u64;
        for segment in text.split_inclusive('\n') {
            let len = segment.len() as u32;
            let expected = read_jsonl_line(&plain, offset, len).expect("plain line");
            assert_eq!(
                read_jsonl_line(&compressed, offset, len).expect("zst line"),
                expected
            );
            offset += u64::from(len);
        }

        // Offset in the middle of a line or beyond the content: both are treated as the session
        // having been updated
        assert_eq!(read_jsonl_line(&compressed, 3, 4), Err(STALE.to_string()));
        assert_eq!(
            read_jsonl_line(&compressed, offset, 5),
            Err(STALE.to_string())
        );
    }

    fn file_source(root: &Path, path: &Path) -> ValidatedSource {
        let roots = vec![root.to_path_buf()];
        let (root, path) = resolve_under_roots("claude", path, &roots).expect("valid source");
        ValidatedSource {
            provider_id: "claude".into(),
            raw: path.to_string_lossy().into_owned(),
            location: SourceLocation::Path { path, root },
        }
    }

    fn jsonl(offset: u64, len: u32, pointer: &str) -> ContentRef {
        ContentRef::Jsonl {
            offset,
            len,
            pointer: pointer.into(),
        }
    }

    /// Two lines of JSONL; returns (source, offset of the second line, length of the second line
    /// including the newline)
    fn two_line_session() -> (tempfile::TempDir, ValidatedSource, u64, u32) {
        let dir = tempdir().unwrap();
        let line1 = "{\"a\":1}\n";
        let line2 = "{\"message\":{\"content\":[{\"text\":\"x\"},{\"text\":\"y\"}],\"n\":3,\"s\":\"full\"}}\n";
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, format!("{line1}{line2}")).unwrap();
        let source = file_source(dir.path(), &path);
        (dir, source, line1.len() as u64, line2.len() as u32)
    }

    #[test]
    fn source_outside_roots_or_via_symlink_is_rejected() {
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let secret = outside.path().join("secret.jsonl");
        std::fs::write(&secret, "{}").unwrap();
        let roots = vec![root.path().to_path_buf()];

        let err = resolve_under_roots("claude", &secret, &roots).unwrap_err();
        assert!(err.contains("outside provider roots"));

        let traversal = root.path().join("..").join(
            outside
                .path()
                .strip_prefix(outside.path().parent().unwrap())
                .unwrap(),
        );
        let err =
            resolve_under_roots("claude", &traversal.join("secret.jsonl"), &roots).unwrap_err();
        assert!(err.contains("outside provider roots"));

        #[cfg(unix)]
        {
            let link = root.path().join("link.jsonl");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let err = resolve_under_roots("claude", &link, &roots).unwrap_err();
            assert!(err.contains("outside provider roots"));
        }
    }

    #[test]
    fn sqlite_source_must_be_provider_database() {
        let dir = tempdir().unwrap();
        let own = dir.path().join("opencode.db");
        let other = dir.path().join("other.db");
        std::fs::write(&own, "").unwrap();
        std::fs::write(&other, "").unwrap();

        let raw = format!("sqlite:{}:ses_1", own.display());
        let ok = validate_sqlite_source(&raw, opencode::parse_sqlite_source(&raw), &own).unwrap();
        assert!(
            matches!(ok, SourceLocation::Sqlite { ref session_id, .. } if session_id == "ses_1")
        );

        let raw = format!("sqlite:{}:ses_1", other.display());
        assert!(validate_sqlite_source(&raw, opencode::parse_sqlite_source(&raw), &own).is_err());
        assert!(hermes::parse_sqlite_source("sqlite:/x/state.db#").is_none());
    }

    /// Very long injected text and compaction summaries only send a preview: `full` must be able
    /// to fetch the original (Claude and Codex parsers)
    #[test]
    fn oversized_injected_text_and_summary_refs_resolve_to_original() {
        use super::super::model::{SessionBlock, SessionMessage};
        use super::super::providers::{claude, codex};
        use serde_json::json;

        fn check(source: &ValidatedSource, messages: &[SessionMessage], originals: &[&str]) {
            let mut resolved = Vec::new();
            for block in messages.iter().flat_map(|m| &m.blocks) {
                let (preview, full) = match block {
                    SessionBlock::Text {
                        text,
                        full: Some(full),
                    } => (text.clone(), full),
                    SessionBlock::Event {
                        text: Some(text),
                        full: Some(full),
                        ..
                    } => (text.clone(), full),
                    _ => continue,
                };
                let text = resolve_content_ref(source, full).unwrap();
                assert!(text.starts_with(preview.trim_end()), "预览应是全文开头");
                assert!(text.chars().count() > preview.chars().count());
                resolved.push(text);
            }
            let mut expected: Vec<&str> = originals.to_vec();
            expected.sort_unstable();
            let mut resolved: Vec<&str> = resolved.iter().map(String::as_str).collect();
            resolved.sort_unstable();
            assert_eq!(resolved, expected);
        }

        let dir = tempdir().unwrap();
        let notification = format!(
            "<task-notification>{}</task-notification>",
            "n".repeat(9000)
        );
        let summary = format!("This session is being continued. {}", "s".repeat(800));
        let lines = [
            json!({ "type": "user", "uuid": "u1", "message": { "role": "user", "content": notification } }),
            json!({ "type": "user", "uuid": "u2", "message": { "role": "user", "content": "short question" } }),
            json!({ "type": "user", "isCompactSummary": true, "uuid": "u3", "message": { "role": "user", "content": summary } }),
        ];
        let path = dir.path().join("claude.jsonl");
        std::fs::write(&path, lines.map(|l| format!("{l}\n")).concat()).unwrap();
        let messages = claude::load_messages(&path).unwrap();
        check(
            &file_source(dir.path(), &path),
            &messages,
            &[&notification, &summary],
        );
        // Short text is sent in full as usual
        assert!(messages.iter().flat_map(|m| &m.blocks).any(
            |b| matches!(b, SessionBlock::Text { text, full: None } if text == "short question")
        ));

        let developer = format!("<permissions instructions>{}", "d".repeat(9000));
        let agents = format!("# AGENTS.md instructions for /repo\n\n{}", "a".repeat(9000));
        let compacted = format!("Summary: {}", "c".repeat(800));
        let ts = "2026-03-06T21:50:12Z";
        let lines = [
            json!({ "timestamp": ts, "type": "response_item", "payload": { "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": developer }] } }),
            json!({ "timestamp": ts, "type": "response_item", "payload": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": agents }, { "type": "input_text", "text": "real question" }] } }),
            json!({ "timestamp": ts, "type": "compacted", "payload": { "message": compacted } }),
        ];
        let path = dir.path().join("rollout.jsonl");
        std::fs::write(&path, lines.map(|l| format!("{l}\n")).concat()).unwrap();
        let messages = codex::load_messages(&path).unwrap();
        check(
            &file_source(dir.path(), &path),
            &messages,
            &[&developer, &agents, &compacted],
        );
    }

    /// Grok Build: sourcePath is summary.json, and Jsonl references read chat_history.jsonl in the
    /// same directory
    #[test]
    fn grokbuild_jsonl_refs_read_chat_history_next_to_summary() {
        use super::super::model::SessionBlock;
        use super::super::providers::grokbuild;
        use serde_json::json;

        let root = tempdir().unwrap();
        let dir = root.path().join("s1");
        std::fs::create_dir(&dir).unwrap();
        let summary = dir.join("summary.json");
        std::fs::write(&summary, "{}").unwrap();
        let output = (0..40).map(|i| format!("line {i}\n")).collect::<String>();
        let lines = [
            json!({ "type": "user", "content": "run it" }),
            json!({ "type": "assistant", "content": "", "tool_calls": [{ "id": "c1", "function": { "name": "bash", "arguments": "{\"command\":\"ls\"}" } }] }),
            json!({ "type": "tool", "tool_call_id": "c1", "content": output }),
        ];
        std::fs::write(
            dir.join(GROK_CHAT_HISTORY),
            lines.map(|l| format!("{l}\n")).concat(),
        )
        .unwrap();

        let messages = grokbuild::load_messages(&summary).unwrap();
        let full = messages
            .iter()
            .flat_map(|m| &m.blocks)
            .find_map(|b| match b {
                SessionBlock::ToolResult { full, .. } => full.clone(),
                _ => None,
            })
            .expect("长输出应带引用");
        let mut source = file_source(root.path(), &summary);
        source.provider_id = "grokbuild".into();
        assert_eq!(resolve_content_ref(&source, &full).unwrap(), output);

        // When the source is not summary.json, do not read another file instead
        let mut other = file_source(root.path(), &dir.join(GROK_CHAT_HISTORY));
        other.provider_id = "grokbuild".into();
        assert_eq!(resolve_content_ref(&other, &full).unwrap_err(), OUTSIDE);

        // Reject when chat_history.jsonl is a symlink pointing outside the session root
        #[cfg(unix)]
        {
            let outside = tempdir().unwrap();
            let target = outside.path().join(GROK_CHAT_HISTORY);
            std::fs::rename(dir.join(GROK_CHAT_HISTORY), &target).unwrap();
            std::os::unix::fs::symlink(&target, dir.join(GROK_CHAT_HISTORY)).unwrap();
            assert_eq!(resolve_content_ref(&source, &full).unwrap_err(), OUTSIDE);
        }
    }

    /// Hermes: full reasoning and tool_calls arguments are fetched by whitelisted columns, still
    /// limited to rows of this session
    #[test]
    fn hermes_sqlite_refs_cover_reasoning_and_tool_calls() {
        if crate::config::sqlite_unsupported_in_temp_dir() {
            return;
        }
        use super::super::model::SessionBlock;
        use super::super::providers::hermes;

        let dir = tempdir().unwrap();
        let db = dir.path().join("state.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE messages (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL,
                 role TEXT NOT NULL, content TEXT, tool_call_id TEXT, tool_calls TEXT,
                 tool_name TEXT, timestamp REAL NOT NULL, reasoning TEXT);",
        )
        .unwrap();
        let reasoning = "r".repeat(1000);
        let command = "c".repeat(1000);
        let calls = serde_json::json!([
            { "id": "c1", "function": { "name": "terminal", "arguments": serde_json::json!({ "command": command }).to_string() } },
            { "id": "c2", "name": "terminal", "arguments": serde_json::json!({ "command": command }).to_string() },
        ]);
        conn.execute(
            "INSERT INTO messages (session_id, role, content, tool_calls, timestamp, reasoning)
             VALUES ('s1', 'assistant', 'ok', ?1, 1.0, ?2)",
            rusqlite::params![calls.to_string(), reasoning],
        )
        .unwrap();
        drop(conn);

        let messages =
            hermes::load_messages_sqlite(&format!("sqlite:{}#s1", db.display())).unwrap();
        let source = ValidatedSource {
            provider_id: "hermes".into(),
            raw: String::new(),
            location: SourceLocation::Sqlite {
                db: db.canonicalize().unwrap(),
                session_id: "s1".into(),
            },
        };
        let mut seen = Vec::new();
        for block in messages.iter().flat_map(|m| &m.blocks) {
            let full = match block {
                SessionBlock::Thinking { full: Some(f), .. } => f,
                SessionBlock::ToolCall {
                    input_full: Some(f),
                    ..
                } => f,
                _ => continue,
            };
            seen.push(resolve_content_ref(&source, full).unwrap());
        }
        let args = serde_json::json!({ "command": command }).to_string();
        assert_eq!(seen, vec![reasoning, args.clone(), args]);

        // Another session cannot read this row; columns outside the whitelist are rejected
        let other = ValidatedSource {
            location: SourceLocation::Sqlite {
                db: db.canonicalize().unwrap(),
                session_id: "s2".into(),
            },
            ..source.clone()
        };
        let cell = |column: &str| ContentRef::Sqlite {
            table: "messages".into(),
            id: "1".into(),
            column: column.into(),
            pointer: String::new(),
        };
        assert_eq!(
            resolve_content_ref(&other, &cell("reasoning")).unwrap_err(),
            STALE
        );
        assert!(resolve_content_ref(&source, &cell("role")).is_err());
    }

    /// Gemini: multiple thoughts merged into one block, the full text formatted by the same rule
    /// (not JSON)
    #[test]
    fn gemini_merged_thoughts_resolve_to_formatted_text() {
        use super::super::model::SessionBlock;
        use super::super::providers::gemini;
        use serde_json::json;

        let root = tempdir().unwrap();
        let chats = root.path().join("hash").join("chats");
        std::fs::create_dir_all(&chats).unwrap();
        let path = chats.join("session-1.json");
        let long = "d".repeat(500);
        let session = json!({
            "sessionId": "s1",
            "messages": [
                { "id": "1", "type": "user", "content": "hi" },
                { "id": "2", "type": "gemini", "content": "done", "thoughts": [
                    { "subject": "Plan", "description": long, "timestamp": "x" },
                    { "subject": "Check", "description": "ok" }
                ] }
            ]
        });
        std::fs::write(&path, session.to_string()).unwrap();

        let messages = gemini::load_messages(&path).unwrap();
        let (preview, full) = messages
            .iter()
            .flat_map(|m| &m.blocks)
            .find_map(|b| match b {
                SessionBlock::Thinking {
                    text,
                    full: Some(full),
                    ..
                } => Some((text.clone(), full.clone())),
                _ => None,
            })
            .expect("长思考应带引用");
        let mut source = file_source(root.path(), &path);
        source.provider_id = "gemini".into();
        let text = resolve_content_ref(&source, &full).unwrap();
        assert_eq!(text, format!("**Plan**\n\n{long}\n\n**Check**\n\nok"));
        assert!(text.starts_with(&preview));
    }

    /// Gemini JSONL: the `/messages/<i>` pointer resolves by the message numbering after replay
    #[test]
    fn gemini_jsonl_tool_output_resolves_by_replayed_index() {
        use super::super::model::SessionBlock;
        use super::super::providers::gemini;
        use serde_json::json;

        let root = tempdir().unwrap();
        let chats = root.path().join("hash").join("chats");
        std::fs::create_dir_all(&chats).unwrap();
        let path = chats.join("session-1.jsonl");
        let long: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let lines = [
            json!({ "sessionId": "s1", "projectHash": "h" }),
            json!({ "id": "1", "type": "user", "content": [{ "text": "hi" }] }),
            json!({ "id": "2", "type": "gemini", "content": "", "toolCalls": [
                { "id": "c1", "name": "run_shell_command", "args": { "command": "ls" },
                  "status": "success", "resultDisplay": long }
            ] }),
        ];
        let data: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, data).unwrap();

        let messages = gemini::load_messages(&path).unwrap();
        let full = messages
            .iter()
            .flat_map(|m| &m.blocks)
            .find_map(|b| match b {
                SessionBlock::ToolResult {
                    full: Some(full), ..
                } => Some(full.clone()),
                _ => None,
            })
            .expect("长输出应带引用");
        let mut source = file_source(root.path(), &path);
        source.provider_id = "gemini".into();
        assert_eq!(resolve_content_ref(&source, &full).unwrap(), long);
    }

    #[test]
    fn jsonl_ref_reads_line_and_pointer() {
        let (_dir, source, offset, len) = two_line_session();
        // len both with and without the newline is accepted
        for len in [len, len - 1] {
            let text = resolve_content_ref(&source, &jsonl(offset, len, "/message/s")).unwrap();
            assert_eq!(text, "full");
        }
        let joined = resolve_content_ref(&source, &jsonl(offset, len, "/message/content")).unwrap();
        assert_eq!(joined, "x\ny");
        let first = resolve_content_ref(&source, &jsonl(0, 8, "")).unwrap();
        assert!(first.contains("\"a\": 1"));
    }

    #[test]
    fn jsonl_ref_out_of_bounds_is_rejected() {
        let (_dir, source, offset, len) = two_line_session();
        let err = resolve_content_ref(&source, &jsonl(offset, len + 1, "/message/s")).unwrap_err();
        assert_eq!(err, STALE);
        let err = resolve_content_ref(&source, &jsonl(u64::MAX, 1, "")).unwrap_err();
        assert_eq!(err, STALE);
        let err = resolve_content_ref(&source, &jsonl(0, 0, "")).unwrap_err();
        assert_eq!(err, STALE);
    }

    #[test]
    fn jsonl_ref_partial_line_is_rejected() {
        let (_dir, source, offset, len) = two_line_session();
        // Start not at the beginning of a line
        let err = resolve_content_ref(&source, &jsonl(offset + 1, len - 1, "")).unwrap_err();
        assert_eq!(err, STALE);
        // End not at the end of a line
        let err = resolve_content_ref(&source, &jsonl(offset, len - 5, "")).unwrap_err();
        assert_eq!(err, STALE);
        // Spanning two lines
        let err = resolve_content_ref(&source, &jsonl(0, 8 + len, "")).unwrap_err();
        assert_eq!(err, STALE);
    }

    #[test]
    fn jsonl_ref_pointer_must_resolve_to_text() {
        let (_dir, source, offset, len) = two_line_session();
        let err = resolve_content_ref(&source, &jsonl(offset, len, "/message/n")).unwrap_err();
        assert_eq!(err, NOT_TEXT);
        let err =
            resolve_content_ref(&source, &jsonl(offset, len, "/message/missing")).unwrap_err();
        assert_eq!(err, STALE);
    }

    #[test]
    fn sidecar_and_file_refs_reject_traversal() {
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        let session = root.path().join("abc.jsonl");
        std::fs::write(&session, "{}\n").unwrap();
        std::fs::create_dir_all(root.path().join("abc/tool-results")).unwrap();
        std::fs::write(root.path().join("abc/tool-results/out.txt"), "full output").unwrap();
        std::fs::write(
            root.path().join("part.json"),
            "{\"state\":{\"output\":\"ok\"}}",
        )
        .unwrap();
        let source = file_source(root.path(), &session);

        let ok = resolve_content_ref(
            &source,
            &ContentRef::Sidecar {
                rel_path: "tool-results/out.txt".into(),
            },
        )
        .unwrap();
        assert_eq!(ok, "full output");
        let ok = resolve_content_ref(
            &source,
            &ContentRef::File {
                rel_path: "part.json".into(),
                pointer: "/state/output".into(),
            },
        )
        .unwrap();
        assert_eq!(ok, "ok");

        let outside_abs = outside
            .path()
            .join("secret.txt")
            .to_string_lossy()
            .into_owned();
        for rel in [
            "../../etc/passwd",
            "tool-results/../../x",
            outside_abs.as_str(),
            "",
        ] {
            let err = resolve_content_ref(
                &source,
                &ContentRef::Sidecar {
                    rel_path: rel.into(),
                },
            )
            .unwrap_err();
            assert_eq!(err, OUTSIDE, "sidecar {rel}");
            let err = resolve_content_ref(
                &source,
                &ContentRef::File {
                    rel_path: rel.into(),
                    pointer: String::new(),
                },
            )
            .unwrap_err();
            assert_eq!(err, OUTSIDE, "file {rel}");
        }

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                outside.path().join("secret.txt"),
                root.path().join("abc/tool-results/link.txt"),
            )
            .unwrap();
            let err = resolve_content_ref(
                &source,
                &ContentRef::Sidecar {
                    rel_path: "tool-results/link.txt".into(),
                },
            )
            .unwrap_err();
            assert_eq!(err, OUTSIDE);
        }
    }

    #[test]
    fn sqlite_ref_is_scoped_to_whitelist_and_session() {
        if crate::config::sqlite_unsupported_in_temp_dir() {
            return;
        }
        let dir = tempdir().unwrap();
        let db = dir.path().join("opencode.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE part (id TEXT, session_id TEXT, data TEXT);
             INSERT INTO part VALUES ('p1', 'ses_1', '{\"state\":{\"output\":\"hello\"}}');
             INSERT INTO part VALUES ('p2', 'ses_2', '{\"state\":{\"output\":\"other\"}}');",
        )
        .unwrap();
        drop(conn);
        let source = ValidatedSource {
            provider_id: "opencode".into(),
            raw: String::new(),
            location: SourceLocation::Sqlite {
                db,
                session_id: "ses_1".into(),
            },
        };
        let sqlite = |table: &str, id: &str, column: &str| ContentRef::Sqlite {
            table: table.into(),
            id: id.into(),
            column: column.into(),
            pointer: "/state/output".into(),
        };
        assert_eq!(
            resolve_content_ref(&source, &sqlite("part", "p1", "data")).unwrap(),
            "hello"
        );
        // Rows of other sessions cannot be read
        assert_eq!(
            resolve_content_ref(&source, &sqlite("part", "p2", "data")).unwrap_err(),
            STALE
        );
        // Table / column not in the whitelist
        assert!(resolve_content_ref(&source, &sqlite("sqlite_master", "p1", "sql")).is_err());
        assert!(
            resolve_content_ref(&source, &sqlite("part; DROP TABLE part", "p1", "data")).is_err()
        );
    }

    #[test]
    fn reveal_path_requires_existing_absolute_path() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(resolve_reveal_path(&file.to_string_lossy()).is_ok());
        assert!(resolve_reveal_path("relative/a.txt").is_err());
        assert!(resolve_reveal_path(&dir.path().join("missing").to_string_lossy()).is_err());
    }

    #[test]
    fn paginate_counts_chars() {
        let page = paginate("你好世界abc", Some(2), Some(3));
        assert_eq!(page.text, "世界a");
        assert_eq!(page.total_len, 7);
        assert!(page.truncated);
        assert_eq!(page.next_offset, Some(5));

        let last = paginate("你好世界abc", Some(5), None);
        assert_eq!(last.text, "bc");
        assert!(!last.truncated);
        assert_eq!(last.next_offset, None);
    }

    #[test]
    fn inline_image_decodes_and_enforces_limit() {
        let engine = base64::engine::general_purpose::STANDARD;
        let encoded = engine.encode([1u8, 2, 3, 4]);
        assert_eq!(
            decode_inline_image(&format!("data:image/png;base64,{encoded}"), 1024).unwrap(),
            vec![1, 2, 3, 4]
        );
        let big = engine.encode(vec![0u8; 64]);
        assert_eq!(decode_inline_image(&big, 32).unwrap_err(), TOO_LARGE_IMAGE);
        assert!(decode_inline_image("not base64!!", 1024).is_err());
    }

    #[test]
    fn local_image_checks_extension_dir_and_size() {
        let allowed = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let ok = allowed.path().join("a.png");
        std::fs::write(&ok, vec![0u8; 16]).unwrap();
        let other = outside.path().join("b.png");
        std::fs::write(&other, vec![0u8; 16]).unwrap();
        let dirs = vec![allowed.path().canonicalize().unwrap()];

        let canonical = canonical_local_image(&ok.to_string_lossy()).unwrap();
        assert_eq!(read_local_image(&canonical, &dirs, 1024).unwrap().len(), 16);
        assert_eq!(
            read_local_image(&canonical, &dirs, 8).unwrap_err(),
            TOO_LARGE_IMAGE
        );

        let canonical = canonical_local_image(&other.to_string_lossy()).unwrap();
        assert!(read_local_image(&canonical, &dirs, 1024).is_err());

        let file_url = url::Url::from_file_path(&ok).unwrap().to_string();
        assert!(canonical_local_image(&file_url).is_ok());
        assert!(canonical_local_image("relative.png").is_err());
        assert!(canonical_local_image("/tmp/x.svg").is_err());
        assert!(canonical_local_image("/etc/passwd").is_err());
    }
}

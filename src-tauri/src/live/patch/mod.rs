//! Order-preserving patchers: based on the existing file, they change only the keys the patch
//! names; all other keys, values and order stay unchanged.
//!
//! Each format has one patch type, and all implement [`LivePatch`]: the input is the bytes before
//! the write (`None` if the file does not exist) and the output is the bytes after the write. If
//! the input cannot be parsed, report an error and never fall back to an empty document (both the
//! C0 incident and v3.11.0 started writing from an empty document after a parse failure, which
//! effectively wiped the user's configuration).

pub mod dotenv;
pub mod json;
pub mod toml;

use std::fmt;
use std::path::{Path, PathBuf};

/// Position of a key in the document: the sequence of keys starting from the root. Keys may
/// contain dots (TOML's `model."grok-4.5"`), so a dot-separated string is not used.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyPath(pub Vec<String>);

impl KeyPath {
    pub fn new(segments: &[&str]) -> Self {
        Self(segments.iter().map(|s| (*s).to_string()).collect())
    }

    pub fn root() -> Self {
        Self(Vec::new())
    }

    pub fn child(&self, key: &str) -> Self {
        let mut segments = self.0.clone();
        segments.push(key.to_string());
        Self(segments)
    }

    fn split_last(&self) -> Option<(&[String], &String)> {
        self.0.split_last().map(|(last, parent)| (parent, last))
    }
}

impl fmt::Display for KeyPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("<root>");
        }
        f.write_str(&self.0.join("."))
    }
}

/// Compute a file's new content in memory.
pub trait LivePatch {
    fn apply(&self, path: &Path, pre: Option<&[u8]>) -> Result<Vec<u8>, LiveWriteError>;

    /// The entry point the engine actually calls: `None` means delete this file (for example,
    /// deleting `auth.json` when Codex switches to a third party). By default it always writes the
    /// result of [`apply`](LivePatch::apply).
    fn apply_file(
        &self,
        path: &Path,
        pre: Option<&[u8]>,
    ) -> Result<Option<Vec<u8>>, LiveWriteError> {
        self.apply(path, pre).map(Some)
    }
}

/// A file MultiClaude owns entirely (Codex's model catalog, the sign-in marker of a managed
/// account, and the `auth.json` that is written or deleted as a whole on switch): the existing
/// content is not used as a base; the post-write content is given directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WholeFile {
    Write(Vec<u8>),
    Delete,
}

/// A whole-file write premised on the content read at planning time: if another program changed
/// the file before publishing (for example, Codex CLI just refreshed the login), refuse and do not
/// recompute from the new content, so that newer content is not overwritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guarded {
    /// Hash of the content at planning time; `None` means the file did not exist then.
    pub expected_pre: Option<String>,
    pub then: WholeFile,
}

impl LivePatch for Guarded {
    fn apply(&self, path: &Path, pre: Option<&[u8]>) -> Result<Vec<u8>, LiveWriteError> {
        Ok(self.apply_file(path, pre)?.unwrap_or_default())
    }

    fn apply_file(
        &self,
        path: &Path,
        pre: Option<&[u8]>,
    ) -> Result<Option<Vec<u8>>, LiveWriteError> {
        if crate::live::engine::digest(pre) != self.expected_pre {
            return Err(LiveWriteError::Conflict {
                path: path.to_path_buf(),
            });
        }
        self.then.apply_file(path, pre)
    }
}

impl LivePatch for WholeFile {
    fn apply(&self, path: &Path, pre: Option<&[u8]>) -> Result<Vec<u8>, LiveWriteError> {
        Ok(self.apply_file(path, pre)?.unwrap_or_default())
    }

    fn apply_file(
        &self,
        _path: &Path,
        _pre: Option<&[u8]>,
    ) -> Result<Option<Vec<u8>>, LiveWriteError> {
        Ok(match self {
            Self::Write(bytes) => Some(bytes.clone()),
            Self::Delete => None,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LiveWriteError {
    /// The file cannot be parsed. Line and column numbers start at 1.
    #[error("无法解析 {path}（第 {line} 行第 {column} 列）: {message}")]
    Parse {
        path: PathBuf,
        line: usize,
        column: usize,
        message: String,
    },
    /// It parses, but the position to be changed does not have the expected shape, e.g. `env` is a
    /// string instead of an object.
    #[error("{path} 里的 {key_path} 不是{expected}，为避免覆盖你的配置，没有写入")]
    Shape {
        path: PathBuf,
        key_path: KeyPath,
        expected: &'static str,
    },
    #[error("IO 错误: {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// Several consecutive re-reads all found the file changing, so give up writing.
    #[error("{path} 在写入过程中一直被其他程序修改，没有写入")]
    Conflict { path: PathBuf },
    /// After the editor was opened, these keys were changed in the file by another program,
    /// conflicting with the changes made in the editor.
    #[error("{path} 里的 {keys:?} 在编辑期间被其他程序修改过")]
    EditConflict { path: PathBuf, keys: Vec<String> },
    /// The route the client actually takes after the write is not the target provider: the
    /// currently active profile overrides route selection.
    #[error("Codex 当前生效的 profile \"{profile}\" 覆盖了 {key}")]
    Route { profile: String, key: String },
}

/// Error code for edit conflicts. The command returns a JSON string, which the frontend uses to
/// let the user choose which side to keep.
pub const EDIT_CONFLICT_CODE: &str = "LIVE_EDIT_CONFLICT";

impl From<LiveWriteError> for crate::error::AppError {
    fn from(err: LiveWriteError) -> Self {
        use crate::error::AppError;
        match err {
            LiveWriteError::Parse {
                path,
                line,
                column,
                message,
            } => AppError::localized(
                "live.parse_error",
                format!(
                    "无法解析 {}（第 {line} 行第 {column} 列）：{message}。为避免覆盖你的配置，本次没有写入任何文件",
                    path.display()
                ),
                format!(
                    "Cannot parse {} (line {line}, column {column}): {message}. Nothing was written, so your configuration is unchanged",
                    path.display()
                ),
            ),
            LiveWriteError::Shape {
                path,
                key_path,
                expected,
            } => AppError::localized(
                "live.shape_error",
                format!(
                    "{} 里的 {key_path} 不是{expected}。为避免覆盖你的配置，本次没有写入任何文件",
                    path.display()
                ),
                format!(
                    "{key_path} in {} is not {}. Nothing was written, so your configuration is unchanged",
                    path.display(),
                    expected_en(expected)
                ),
            ),
            LiveWriteError::Io { path, source } => AppError::io(&path, source),
            LiveWriteError::Conflict { path } => AppError::Conflict(format!(
                "{} 在写入过程中一直被其他程序修改",
                path.display()
            )),
            LiveWriteError::Route { profile, key } => AppError::localized(
                "provider.codex.config.profile_overrides_route",
                format!(
                    "Codex 当前生效的 profile \"{profile}\"（[profiles.{profile}]）设置了 {key}，切换后请求仍会按它发出，不会发往目标供应商。请删掉这个 profile 里的 {key}，或把顶层的 profile 改掉。本次没有写入任何文件"
                ),
                format!(
                    "The active Codex profile \"{profile}\" ([profiles.{profile}]) sets {key}, so requests would keep following it instead of the target provider. Remove {key} from that profile or change the top-level profile. Nothing was written"
                ),
            ),
            LiveWriteError::EditConflict { path, keys } => AppError::Message(
                serde_json::json!({
                    "code": EDIT_CONFLICT_CODE,
                    "path": path.display().to_string(),
                    "keys": keys,
                })
                .to_string(),
            ),
        }
    }
}

fn expected_en(expected: &str) -> &'static str {
    match expected {
        "对象" => "an object",
        "表" => "a table",
        "数组" => "an array",
        _ => "the expected type",
    }
}

/// Byte offset -> (line, column), both starting at 1.
pub(crate) fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before.rfind('\n').map_or(before.chars().count(), |nl| {
        before[nl + 1..].chars().count()
    }) + 1;
    (line, column)
}

pub(crate) fn decode_utf8<'a>(path: &Path, bytes: &'a [u8]) -> Result<&'a str, LiveWriteError> {
    std::str::from_utf8(bytes).map_err(|err| {
        let (line, column) = line_column(
            // The part before valid_up_to is guaranteed to be valid UTF-8.
            std::str::from_utf8(&bytes[..err.valid_up_to()]).unwrap_or_default(),
            err.valid_up_to(),
        );
        LiveWriteError::Parse {
            path: path.to_path_buf(),
            line,
            column,
            message: "不是 UTF-8 文本".to_string(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_column_counts_from_one() {
        let text = "ab\ncde\nf";
        assert_eq!(line_column(text, 0), (1, 1));
        assert_eq!(line_column(text, 4), (2, 2));
        assert_eq!(line_column(text, text.len()), (3, 2));
    }
}

//! Skills service layer
//!
//! v3.10.0+ unified management architecture:
//! - SSOT (single source of truth): `~/.multiclaude/skills/`
//! - Downloaded into the SSOT on install, and synced to each app's directory as needed
//! - The database stores install records and enabled states

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::time::timeout;

use crate::app_config::{AppType, InstalledSkill, SkillApps, UnmanagedSkill};
use crate::config::get_app_config_dir;
use crate::database::Database;
use crate::error::format_skill_error;

// ========== Skills state coordination ==========

/// Coordinates the database `skills` state with the filesystem SSOT.
///
/// Lock order is: global sync operation lock -> this lock -> database mutex.
/// Async install/update paths acquire the write guard only after downloads have
/// completed, so no non-Send std guard is held across an `.await`.
fn skill_state_lock() -> &'static RwLock<()> {
    static LOCK: OnceLock<RwLock<()>> = OnceLock::new();
    LOCK.get_or_init(|| RwLock::new(()))
}

pub(crate) fn skill_state_read_guard() -> RwLockReadGuard<'static, ()> {
    skill_state_lock().read().unwrap_or_else(|poisoned| {
        log::warn!("Skills state read lock was poisoned; recovering the protected state");
        poisoned.into_inner()
    })
}

pub(crate) fn skill_state_write_guard() -> RwLockWriteGuard<'static, ()> {
    skill_state_lock().write().unwrap_or_else(|poisoned| {
        log::warn!("Skills state write lock was poisoned; recovering the protected state");
        poisoned.into_inner()
    })
}

// ========== Data structures ==========

/// Skill sync method
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SyncMethod {
    /// Automatic choice: prefer symlink, fall back to copy on failure
    #[default]
    Auto,
    /// Symbolic link (recommended, saves disk space)
    Symlink,
    /// File copy (compatibility mode)
    Copy,
}

/// Skill storage location (choice of SSOT directory)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SkillStorageLocation {
    /// MultiClaude managed directory (~/.multiclaude/skills/)
    #[default]
    CcSwitch,
    /// Agent Skills unified standard directory (~/.agents/skills/)
    Unified,
}

/// Discoverable skill (from a repository)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoverableSkill {
    /// Unique identifier: "owner/name:directory"
    pub key: String,
    /// Display name (parsed from SKILL.md)
    pub name: String,
    /// Skill description
    pub description: String,
    /// Directory name (the last segment of the install path)
    pub directory: String,
    /// GitHub README URL
    #[serde(rename = "readmeUrl")]
    pub readme_url: Option<String>,
    /// Repository owner
    #[serde(rename = "repoOwner")]
    pub repo_owner: String,
    /// Repository name
    #[serde(rename = "repoName")]
    pub repo_name: String,
    /// Branch name
    #[serde(rename = "repoBranch")]
    pub repo_branch: String,
}

/// Skill object (compatible with the old API, uses DiscoverableSkill internally)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    /// Unique identifier: "owner/name:directory" or "local:directory"
    pub key: String,
    /// Display name (parsed from SKILL.md)
    pub name: String,
    /// Skill description
    pub description: String,
    /// Directory name (the last segment of the install path)
    pub directory: String,
    /// GitHub README URL
    #[serde(rename = "readmeUrl")]
    pub readme_url: Option<String>,
    /// Whether it is installed
    pub installed: bool,
    /// Repository owner
    #[serde(rename = "repoOwner")]
    pub repo_owner: Option<String>,
    /// Repository name
    #[serde(rename = "repoName")]
    pub repo_name: Option<String>,
    /// Branch name
    #[serde(rename = "repoBranch")]
    pub repo_branch: Option<String>,
}

/// Repository configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRepo {
    /// GitHub user/organization name
    pub owner: String,
    /// Repository name
    pub name: String,
    /// Branch (default "main")
    pub branch: String,
    /// Whether it is enabled
    pub enabled: bool,
}

/// Skill install state (legacy compatibility)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillState {
    /// Whether it is installed
    pub installed: bool,
    /// Install time
    #[serde(rename = "installedAt")]
    pub installed_at: DateTime<Utc>,
}

/// Persistent storage structure (repository configuration)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillStore {
    /// directory -> install state (legacy compatibility, not used by the new version)
    pub skills: HashMap<String, SkillState>,
    /// Repository list
    pub repos: Vec<SkillRepo>,
}

impl Default for SkillStore {
    fn default() -> Self {
        SkillStore {
            skills: HashMap::new(),
            repos: vec![
                SkillRepo {
                    owner: "anthropics".to_string(),
                    name: "skills".to_string(),
                    branch: "main".to_string(),
                    enabled: true,
                },
                SkillRepo {
                    owner: "ComposioHQ".to_string(),
                    name: "awesome-claude-skills".to_string(),
                    branch: "master".to_string(),
                    enabled: true,
                },
                SkillRepo {
                    owner: "cexll".to_string(),
                    name: "myclaude".to_string(),
                    branch: "master".to_string(),
                    enabled: true,
                },
                SkillRepo {
                    owner: "JimLiu".to_string(),
                    name: "baoyu-skills".to_string(),
                    branch: "main".to_string(),
                    enabled: true,
                },
            ],
        }
    }
}

/// Skill uninstall result
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUninstallResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preserved_pi_path: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pi_cleanup_incomplete: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Skill update check result
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateInfo {
    /// Skill ID
    pub id: String,
    /// Skill name
    pub name: String,
    /// Current local hash
    pub current_hash: Option<String>,
    /// Latest remote hash
    pub remote_hash: String,
}

/// A repository that could not be read (reported per repository during discovery and update
/// checks, no longer silently swallowed)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRepoFailure {
    pub owner: String,
    pub name: String,
    pub branch: String,
    /// The original error; download errors are the structured JSON of `format_skill_error`
    pub error: String,
}

/// Discovery result: the Skills that were read + the repositories that were not
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillDiscoveryResult {
    pub skills: Vec<DiscoverableSkill>,
    pub failures: Vec<SkillRepoFailure>,
}

/// Update check result: the Skills that can be updated + the repositories that were not read
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateCheckResult {
    pub updates: Vec<SkillUpdateInfo>,
    pub failures: Vec<SkillRepoFailure>,
}

/// A Skill in a ZIP that was skipped because its directory name is already taken (#3749)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZipSkippedSkill {
    /// The directory name this Skill in the ZIP would use
    pub directory: String,
    /// The installed Skill that occupies this directory name
    pub existing_id: String,
    pub existing_name: String,
}

/// Result of installing from a ZIP
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZipInstallResult {
    pub installed: Vec<InstalledSkill>,
    pub skipped: Vec<ZipSkippedSkill>,
}

/// A Skill that failed to sync during a resync
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSyncFailure {
    pub directory: String,
    pub error: String,
}

/// The result for a single app in 「立即重新同步」 (Resync now)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillAppSyncOutcome {
    pub app: String,
    pub ok: bool,
    /// The whole app was not synced (e.g. its app directory cannot be read)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The app was synced, but these Skills in it failed
    pub failed_skills: Vec<SkillSyncFailure>,
}

/// Result of migrating the Skill storage location
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationResult {
    pub migrated_count: usize,
    pub skipped_count: usize,
    pub errors: Vec<String>,
}

#[derive(Debug)]
enum PiSkillDeployment {
    Symlink { expected_target: PathBuf },
    Copy { expected_hash: String },
}

// ========== skills.sh API types ==========

/// Raw skills.sh API response
///
/// Note: the API naming is inconsistent (searchType is camelCase, duration_ms is snake_case), so
/// rename_all cannot be used and each field must be specified individually.
#[derive(Debug, Clone, Deserialize)]
struct SkillsShApiResponse {
    pub query: String,
    #[serde(rename = "searchType")]
    #[allow(dead_code)]
    pub search_type: String,
    pub skills: Vec<SkillsShApiSkill>,
    pub count: usize,
    #[allow(dead_code)]
    pub duration_ms: u64,
}

/// Raw skill entry from the skills.sh API
#[derive(Debug, Clone, Deserialize)]
struct SkillsShApiSkill {
    pub id: String,
    #[serde(rename = "skillId")]
    pub skill_id: String,
    pub name: String,
    pub installs: u64,
    pub source: String,
}

/// skills.sh search result (returned to the frontend)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsShSearchResult {
    pub skills: Vec<SkillsShDiscoverableSkill>,
    pub total_count: usize,
    pub query: String,
}

/// Installable skill from skills.sh (returned to the frontend)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsShDiscoverableSkill {
    pub key: String,
    pub name: String,
    pub directory: String,
    pub repo_owner: String,
    pub repo_name: String,
    pub repo_branch: String,
    pub installs: u64,
    pub readme_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillBackupEntry {
    pub backup_id: String,
    pub backup_path: String,
    pub created_at: i64,
    pub skill: InstalledSkill,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkillBackupMetadata {
    skill: InstalledSkill,
    backup_created_at: i64,
    source_path: String,
}

const SKILL_BACKUP_RETAIN_COUNT: usize = 20;

/// Extraction limits for repository archives: entry count and total bytes after decompression.
///
/// The archive bytes are entirely controlled by a third party (repositories can be added via
/// deeplink, and branch can redirect the download to a release asset uploaded by the attacker), so
/// without limits a zip bomb of a few MB could fill the disk. The values match the magnitude of
/// the same protection in `webdav_sync/archive.rs`.
///
/// The entry count is only a fast failure before decompression: what really bounds disk and inode
/// consumption is the byte budget, where every file and directory is charged at least one disk
/// block. The limit used to be 10_000, but what is downloaded is the whole repository archive
/// rather than a single skill directory, and real skill repositories (such as hugohe3/ppt-master,
/// 13k+ entries) were wrongly rejected (#7475); 30_000 leaves room for such repositories while
/// still being far below the number of entries the byte budget can materialize.
const MAX_ARCHIVE_ENTRIES: usize = 30_000;
const MAX_ARCHIVE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// A symlink target is just a path, and a few dozen bytes are enough; 4 KiB is a generous limit.
/// This limit is mandatory: `make_reader` in zip 2.4.2 does not truncate reading at the declared
/// uncompressed_size, so an entry flagged as a symlink whose deflate stream expands to several GB
/// would be read into memory in full by `read_to_string`.
const MAX_SYMLINK_TARGET_BYTES: u64 = 4 * 1024;
/// Materializing a directory is charged as one directory block. An empty directory writes no
/// content bytes but still consumes an inode and a disk block, and not charging for it would allow
/// an unlimited number of directories to be created.
const DIRECTORY_BUDGET_COST: u64 = 4096;
/// The same goes for files: empty files and small files of less than a block still occupy an inode
/// and a disk block. When charging only by content bytes, an archive made entirely of empty files
/// could keep the budget reading at 0, leaving the entry limit as the only line of defense.
const FILE_ENTRY_BUDGET_COST: u64 = DIRECTORY_BUDGET_COST;
/// Limit on the compressed body. The decompression budget only takes effect after the ZipArchive
/// has been built, and by then the whole response body is already in memory, so the download step
/// needs its own limit. Skill repositories are Markdown, and a 128 MiB archive is already far
/// beyond the normal size.
const MAX_ARCHIVE_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;

/// Skill metadata (parsed from SKILL.md)
#[derive(Debug, Clone, Deserialize)]
pub struct SkillMetadata {
    pub name: Option<String>,
    pub description: Option<String>,
}

/// The selection of apps to enable, explicitly submitted by the frontend when importing existing
/// Skills
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSkillSelection {
    pub directory: String,
    #[serde(default)]
    pub apps: SkillApps,
}

#[derive(Debug, Clone, Deserialize)]
struct LegacySkillMigrationRow {
    directory: String,
    app_type: String,
}

// ========== Parsing of the ~/.agents/ lock file ==========

/// Structure of the `~/.agents/.skill-lock.json` file
#[derive(Deserialize)]
struct AgentsLockFile {
    skills: HashMap<String, AgentsLockSkill>,
}

/// Information about a single skill in the lock file
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentsLockSkill {
    source: Option<String>,
    source_type: Option<String>,
    source_url: Option<String>,
    skill_path: Option<String>,
    branch: Option<String>,
    source_branch: Option<String>,
}

#[derive(Debug, Clone)]
struct LockRepoInfo {
    owner: String,
    repo: String,
    skill_path: Option<String>,
    branch: Option<String>,
}

fn normalize_optional_branch(branch: Option<String>) -> Option<String> {
    branch.and_then(|b| {
        let trimmed = b.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn parse_branch_from_source_url(source_url: Option<&str>) -> Option<String> {
    let source_url = source_url?;
    let source_url = source_url.trim();
    if source_url.is_empty() {
        return None;
    }

    // Supports https://github.com/owner/repo/tree/<branch>/...
    if let Some((_, after_tree)) = source_url.split_once("/tree/") {
        let branch = after_tree
            .split('/')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        return Some(branch.to_string());
    }

    // Supports URL fragment: ...git#branch
    if let Some((_, fragment)) = source_url.split_once('#') {
        let branch = fragment
            .split('&')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        return Some(branch.to_string());
    }

    // Supports query: ...?branch=xxx / ?ref=xxx
    if let Some((_, query)) = source_url.split_once('?') {
        for pair in query.split('&') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            if matches!(key, "branch" | "ref") {
                let branch = value.trim();
                if !branch.is_empty() {
                    return Some(branch.to_string());
                }
            }
        }
    }

    None
}

/// Get the `~/.agents/skills/` directory (returned when it exists)
fn get_agents_skills_dir() -> Option<PathBuf> {
    let dir = crate::config::get_home_dir().join(".agents").join("skills");
    dir.exists().then_some(dir)
}

/// Parse `~/.agents/.skill-lock.json` and return skill_name -> repository information
fn parse_agents_lock() -> HashMap<String, LockRepoInfo> {
    let path = crate::config::get_home_dir()
        .join(".agents")
        .join(".skill-lock.json");
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                log::debug!("未找到 agents lock 文件: {}", path.display());
            } else {
                log::warn!("读取 agents lock 文件失败 ({}): {}", path.display(), e);
            }
            return HashMap::new();
        }
    };
    let lock: AgentsLockFile = match serde_json::from_str(&content) {
        Ok(l) => l,
        Err(e) => {
            log::warn!("解析 agents lock 文件失败 ({}): {}", path.display(), e);
            return HashMap::new();
        }
    };
    let parsed: HashMap<String, LockRepoInfo> = lock
        .skills
        .into_iter()
        .filter_map(|(name, skill)| {
            let source = skill.source?;
            if skill.source_type.as_deref() != Some("github") {
                return None;
            }
            let (owner, repo) = source.split_once('/')?;
            let branch = normalize_optional_branch(skill.branch)
                .or_else(|| normalize_optional_branch(skill.source_branch))
                .or_else(|| parse_branch_from_source_url(skill.source_url.as_deref()));
            Some((
                name,
                LockRepoInfo {
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    skill_path: skill.skill_path,
                    branch,
                },
            ))
        })
        .collect();
    log::info!(
        "agents lock 文件解析完成，共识别 {} 个 github skill",
        parsed.len()
    );
    parsed
}

// ========== SkillService ==========

pub struct SkillService {
    #[cfg(test)]
    repo_fixture: Option<PathBuf>,
}

impl Default for SkillService {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillService {
    pub fn new() -> Self {
        Self {
            #[cfg(test)]
            repo_fixture: None,
        }
    }

    /// Build the Skill documentation URL (pointing to the SKILL.md file in the repository)
    ///
    /// Returns None when the coordinates are invalid: this value is stored in `readme_url`, which
    /// the frontend's 「查看文档」 (View docs) opens directly with `openExternal`, and a malicious
    /// branch could point it at an arbitrary path on github.com.
    fn build_skill_doc_url(
        owner: &str,
        repo: &str,
        branch: &str,
        doc_path: &str,
    ) -> Option<String> {
        if Self::validate_repo_ref(owner, repo, branch).is_err() {
            log::warn!("跳过非法仓库坐标的文档链接: {owner}/{repo}@{branch}");
            return None;
        }
        Some(format!(
            "https://github.com/{owner}/{repo}/blob/{branch}/{doc_path}"
        ))
    }

    /// Extract the in-repository documentation path from an old readme_url, accepting both the
    /// `blob` and `tree` formats
    fn extract_doc_path_from_url(url: &str) -> Option<String> {
        let marker = if url.contains("/blob/") {
            "/blob/"
        } else if url.contains("/tree/") {
            "/tree/"
        } else {
            return None;
        };

        let (_, tail) = url.split_once(marker)?;
        let (_, path) = tail.split_once('/')?;
        if path.is_empty() {
            return None;
        }
        Some(path.to_string())
    }

    // ========== Path management ==========

    /// Get the SSOT directory (returns ~/.multiclaude/skills/ or ~/.agents/skills/ depending on
    /// the settings)
    pub fn get_ssot_dir() -> Result<PathBuf> {
        let location = crate::settings::get_skill_storage_location();
        let dir = match location {
            SkillStorageLocation::CcSwitch => get_app_config_dir().join("skills"),
            SkillStorageLocation::Unified => {
                crate::config::get_home_dir().join(".agents").join("skills")
            }
        };
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Get the Skill uninstall backup directory (~/.multiclaude/skill-backups/)
    fn get_backup_dir() -> Result<PathBuf> {
        let dir = get_app_config_dir().join("skill-backups");
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Get an app's skills directory
    pub fn get_app_skills_dir(app: &AppType) -> Result<PathBuf> {
        // Directory override: prefer the override directory the user configured in settings.json
        match app {
            AppType::Claude => {
                if let Some(custom) = crate::settings::get_claude_override_dir() {
                    return Ok(custom.join("skills"));
                }
            }
            AppType::ClaudeDesktop | AppType::Mcode | AppType::ClaudeScience => {}
            AppType::Codex => {
                if let Some(custom) = crate::settings::get_codex_override_dir() {
                    return Ok(custom.join("skills"));
                }
            }
            AppType::Gemini => {
                if let Some(custom) = crate::settings::get_gemini_override_dir() {
                    return Ok(custom.join("skills"));
                }
            }
            AppType::GrokBuild => {
                if let Some(custom) = crate::settings::get_grok_override_dir() {
                    return Ok(custom.join("skills"));
                }
            }
            AppType::OpenCode => {
                if let Some(custom) = crate::settings::get_opencode_override_dir() {
                    return Ok(custom.join("skills"));
                }
            }
            AppType::OpenClaw => {
                if let Some(custom) = crate::settings::get_openclaw_override_dir() {
                    return Ok(custom.join("skills"));
                }
            }
            AppType::Hermes => {
                if let Some(custom) = crate::settings::get_hermes_override_dir() {
                    return Ok(custom.join("skills"));
                }
            }
            AppType::Pi => {
                return Ok(crate::pi_config::get_pi_agent_dir()?.join("skills"));
            }
        }

        // Default path: fall back to the standard location under the user's home directory. It
        // must go through get_home_dir() (which can be overridden by CC_SWITCH_TEST_HOME): on
        // Windows dirs::home_dir() uses the Known Folder API, so tests cannot isolate the real
        // user directory.
        let home = crate::config::get_home_dir();

        Ok(match app {
            AppType::Mcode => crate::mcode_config::data_dir().join("skills"),
            AppType::ClaudeScience => home.join(".claude-science").join("skills"),
            AppType::Claude => home.join(".claude").join("skills"),
            AppType::ClaudeDesktop => home.join(".claude-desktop").join("skills"),
            AppType::Codex => home.join(".codex").join("skills"),
            AppType::Gemini => home.join(".gemini").join("skills"),
            AppType::GrokBuild => home.join(".grok").join("skills"),
            AppType::OpenCode => home.join(".config").join("opencode").join("skills"),
            AppType::OpenClaw => home.join(".openclaw").join("skills"),
            AppType::Hermes => crate::hermes_config::get_hermes_dir().join("skills"),
            AppType::Pi => crate::pi_config::get_pi_agent_dir()?.join("skills"),
        })
    }

    fn paths_alias(left: &Path, right: &Path) -> bool {
        if left == right {
            return true;
        }

        matches!(
            (left.canonicalize(), right.canonicalize()),
            (Ok(left), Ok(right)) if left == right
        )
    }

    fn paths_overlap(left: &Path, right: &Path) -> bool {
        let overlaps = |left: &Path, right: &Path| {
            left == right || left.starts_with(right) || right.starts_with(left)
        };
        if overlaps(left, right) {
            return true;
        }

        if let (Ok(left), Ok(right)) = (left.canonicalize(), right.canonicalize()) {
            if overlaps(&left, &right) {
                return true;
            }
        }

        // canonicalize() follows the final component and therefore fails for a
        // dangling symlink. Resolve the parents separately so two applications
        // cannot delete the same directory entry through aliased roots.
        let canonical_entry =
            |path: &Path| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?));
        matches!(
            (canonical_entry(left), canonical_entry(right)),
            (Some(left), Some(right)) if overlaps(&left, &right)
        )
    }

    fn ensure_distinct_skill_roots(ssot_dir: &Path, app_dir: &Path, app: &AppType) -> Result<()> {
        if Self::paths_alias(ssot_dir, app_dir) {
            return Err(anyhow!(
                "Skill 存储目录不能与 {app:?} 的 Skills 目录相同: {}",
                ssot_dir.display()
            ));
        }
        Ok(())
    }

    fn get_distinct_app_skills_dir(ssot_dir: &Path, app: &AppType) -> Result<PathBuf> {
        let app_dir = Self::get_app_skills_dir(app)?;
        Self::ensure_distinct_skill_roots(ssot_dir, &app_dir, app)?;
        Ok(app_dir)
    }

    fn validate_skill_storage_destination(ssot_dir: &Path) -> Result<()> {
        for app in AppType::all() {
            if matches!(app, AppType::ClaudeDesktop) {
                continue;
            }
            let app_dir = Self::get_app_skills_dir(&app)?;
            Self::ensure_distinct_skill_roots(ssot_dir, &app_dir, &app)?;
        }
        Ok(())
    }

    // ========== Unified management methods ==========

    /// Get all installed Skills
    pub fn get_all_installed(db: &Arc<Database>) -> Result<Vec<InstalledSkill>> {
        let mut skills = db.get_all_installed_skills()?;
        for skill in skills.values_mut() {
            skill.apps.pi = Self::skill_exists_in_app(&skill.directory, &AppType::Pi);
        }
        Ok(skills.into_values().collect())
    }

    /// Reuse an existing installation or reject a directory owned by another repo.
    /// The caller must hold [`skill_state_write_guard`] because this can update the
    /// database and materialized app directory.
    fn reuse_existing_install(
        db: &Arc<Database>,
        skill: &DiscoverableSkill,
        install_name: &str,
        current_app: &AppType,
    ) -> Result<Option<InstalledSkill>> {
        let existing_skills = db.get_all_installed_skills()?;
        for existing in existing_skills.values() {
            if !existing.directory.eq_ignore_ascii_case(install_name) {
                continue;
            }

            let same_repo = existing.repo_owner.as_deref() == Some(&skill.repo_owner)
                && existing.repo_name.as_deref() == Some(&skill.repo_name);
            if same_repo {
                let mut updated = existing.clone();
                updated.apps.set_enabled_for(current_app, true);
                db.save_skill(&updated)?;
                Self::sync_to_app_dir(&updated.directory, current_app)?;
                log::info!(
                    "Skill {} 已存在，更新 {:?} 启用状态",
                    updated.name,
                    current_app
                );
                return Ok(Some(updated));
            }

            return Err(anyhow!(format_skill_error(
                "SKILL_DIRECTORY_CONFLICT",
                &[
                    ("directory", install_name),
                    (
                        "existing_repo",
                        &format!(
                            "{}/{}",
                            existing.repo_owner.as_deref().unwrap_or("unknown"),
                            existing.repo_name.as_deref().unwrap_or("unknown")
                        )
                    ),
                    (
                        "new_repo",
                        &format!("{}/{}", skill.repo_owner, skill.repo_name)
                    ),
                ],
                Some("uninstallFirst"),
            )));
        }

        Ok(None)
    }

    /// Install a Skill
    ///
    /// Flow:
    /// 1. Download into the SSOT directory
    /// 2. Save to the database
    /// 3. Sync to the enabled app directories
    pub async fn install(
        &self,
        db: &Arc<Database>,
        skill: &DiscoverableSkill,
        current_app: &AppType,
    ) -> Result<InstalledSkill> {
        let ssot_dir = Self::get_ssot_dir()?;

        // Multi-level directories (such as a/b/c) are allowed, but it must be a safe relative
        // path.
        let source_rel = Self::sanitize_skill_source_path(&skill.directory).ok_or_else(|| {
            anyhow!(format_skill_error(
                "INVALID_SKILL_DIRECTORY",
                &[("directory", &skill.directory)],
                Some("checkZipContent"),
            ))
        })?;
        // The install directory name always uses the last segment, to avoid creating multi-level
        // directories in the SSOT.
        let install_name = source_rel
            .file_name()
            .and_then(|name| Self::sanitize_install_name(&name.to_string_lossy()))
            .ok_or_else(|| {
                anyhow!(format_skill_error(
                    "INVALID_SKILL_DIRECTORY",
                    &[("directory", &skill.directory)],
                    Some("checkZipContent"),
                ))
            })?;

        // Fast path for an existing installation. The write guard makes the DB
        // row and app projection indivisible from a concurrent cloud snapshot.
        {
            let _state_guard = skill_state_write_guard();
            if let Some(existing) =
                Self::reuse_existing_install(db, skill, &install_name, current_app)?
            {
                return Ok(existing);
            }
        }

        let dest = ssot_dir.join(&install_name);

        let mut repo_branch = skill.repo_branch.clone();
        // Documentation path derived from the actually resolved source directory (only available
        // when this run really downloaded and resolved it)
        let mut resolved_doc_path: Option<String> = None;
        let mut downloaded_source: Option<(tempfile::TempDir, PathBuf)> = None;

        // Skip the download if it already exists
        if !dest.exists() {
            let repo = SkillRepo {
                owner: skill.repo_owner.clone(),
                name: skill.repo_name.clone(),
                branch: skill.repo_branch.clone(),
                enabled: true,
            };

            // Download the repository
            let (temp_guard, used_branch) = timeout(
                std::time::Duration::from_secs(60),
                self.download_repo(&repo),
            )
            .await
            .map_err(|_| {
                anyhow!(format_skill_error(
                    "DOWNLOAD_TIMEOUT",
                    &[
                        ("owner", &repo.owner),
                        ("name", &repo.name),
                        ("timeout", "60")
                    ],
                    Some("checkNetwork"),
                ))
            })??;
            let temp_dir = temp_guard.path();
            repo_branch = used_branch;

            // Copy into the SSOT
            let source =
                Self::resolve_skill_source_dir(temp_dir, &skill.directory).ok_or_else(|| {
                    let missing = temp_dir.join(&source_rel).display().to_string();
                    anyhow!(format_skill_error(
                        "SKILL_DIR_NOT_FOUND",
                        &[("path", &missing)],
                        Some("checkRepoUrl"),
                    ))
                })?;

            let canonical_temp = temp_dir
                .canonicalize()
                .unwrap_or_else(|_| temp_dir.to_path_buf());
            let canonical_source = source.canonicalize().map_err(|_| {
                anyhow!(format_skill_error(
                    "SKILL_DIR_NOT_FOUND",
                    &[("path", &source.display().to_string())],
                    Some("checkRepoUrl"),
                ))
            })?;
            if !canonical_source.starts_with(&canonical_temp) || !canonical_source.is_dir() {
                return Err(anyhow!(format_skill_error(
                    "INVALID_SKILL_DIRECTORY",
                    &[("directory", &skill.directory)],
                    Some("checkZipContent"),
                )));
            }

            // Derive the documentation path from the actually resolved source directory: the
            // directory of skills.sh is only the skillId (the leaf directory name), and
            // concatenating it directly loses the path for nested directories, giving a 404 link
            // (#6111)
            resolved_doc_path = Self::doc_path_for_source(&canonical_temp, &canonical_source);

            downloaded_source = Some((temp_guard, canonical_source));

            // Use the branch that was actually downloaded successfully, to avoid readme_url /
            // repo_branch disagreeing with the real branch.
            if repo_branch != skill.repo_branch {
                log::info!(
                    "Skill {}/{} 分支自动回退: {} -> {}",
                    skill.repo_owner,
                    skill.repo_name,
                    skill.repo_branch,
                    repo_branch
                );
            }
        }

        let doc_path = Self::choose_doc_path(
            resolved_doc_path,
            skill.readme_url.as_deref(),
            &skill.directory,
        );

        let readme_url =
            Self::build_skill_doc_url(&skill.repo_owner, &skill.repo_name, &repo_branch, &doc_path);

        // Re-check after the network download: another install/uninstall may have
        // completed while the lock was intentionally released around `.await`.
        let _state_guard = skill_state_write_guard();
        if let Some(existing) = Self::reuse_existing_install(db, skill, &install_name, current_app)?
        {
            return Ok(existing);
        }

        if !dest.exists() {
            let source = downloaded_source
                .as_ref()
                .map(|(_, source)| source)
                .ok_or_else(|| anyhow!("Skill directory changed during install; please retry"))?;
            Self::preflight_install_destination(source, &install_name, current_app)?;
            Self::copy_dir_recursive(source, &dest)?;
        }

        // Create the InstalledSkill record
        // Compute the content hash
        let content_hash = Self::compute_dir_hash(&dest).map(Some).unwrap_or_else(|e| {
            log::warn!("Failed to compute content hash for {}: {e}", install_name);
            None
        });

        let installed_skill = InstalledSkill {
            id: skill.key.clone(),
            name: skill.name.clone(),
            description: if skill.description.is_empty() {
                None
            } else {
                Some(skill.description.clone())
            },
            directory: install_name.clone(),
            repo_owner: Some(skill.repo_owner.clone()),
            repo_name: Some(skill.repo_name.clone()),
            repo_branch: Some(repo_branch),
            readme_url,
            apps: SkillApps::only(current_app),
            installed_at: chrono::Utc::now().timestamp(),
            content_hash,
            updated_at: 0,
        };

        Self::persist_and_sync_new_skill(db, &installed_skill, current_app)?;

        log::info!(
            "Skill {} 安装成功，已启用 {:?}",
            installed_skill.name,
            current_app
        );

        Ok(installed_skill)
    }

    /// Uninstall a Skill
    ///
    /// Flow:
    /// 1. Delete from all app directories
    /// 2. Delete from the SSOT
    /// 3. Delete from the database
    pub fn uninstall(db: &Arc<Database>, id: &str) -> Result<SkillUninstallResult> {
        let _state_guard = skill_state_write_guard();

        // Get the skill information
        let skill = db
            .get_installed_skill(id)?
            .ok_or_else(|| anyhow!("Skill not found: {id}"))?;

        // The DB row may have been polluted by a sync import (the raw SQL of a remote snapshot is
        // loaded straight into the database, bypassing install-time validation), or may be an
        // existing dirty value left from before sanitize_install_name was introduced in v3.11.0
        // (the scan back then did not filter out directories starting with a dot, so
        // `.github/SKILL.md` was stored as `.github`).
        //
        // When the guard fails, **skip all file system operations but still delete the DB row**:
        // this is the only call of `db.delete_skill` in the whole project and it is not exposed
        // as a command, so returning Err right here would mean the user could never delete this
        // record from the UI again and would have to edit SQLite by hand. The security goal is
        // "do not touch dangerous paths", not "lock the user into a bad state".
        let (backup_path, preserved_pi_path, pi_cleanup_incomplete) =
            match Self::require_valid_directory(&skill.directory) {
                Ok(directory) => {
                    let ssot_dir = Self::get_ssot_dir()?;
                    let source = ssot_dir.join(&directory);
                    let mcode_destination = if skill.apps.mcode {
                        let destination =
                            Self::get_distinct_app_skills_dir(&ssot_dir, &AppType::Mcode)?
                                .join(&directory);
                        Self::inspect_pi_skill_destination(&source, &destination, &directory)
                            .context(
                                "MiniMax Code Skill could not be verified; uninstall cancelled",
                            )?;
                        Some(destination)
                    } else {
                        None
                    };
                    let mut preserved_pi_path: Option<PathBuf> = None;
                    let mut pi_cleanup_incomplete = false;
                    let mut pi_removal_path = None;

                    match Self::get_app_skills_dir(&AppType::Pi) {
                        Ok(pi_dir) => {
                            let destination = pi_dir.join(&directory);
                            if Self::paths_alias(&ssot_dir, &pi_dir) {
                                // When Pi uses the SSOT directly there is no second copy;
                                // deleting the SSOT later completes the cleanup.
                                log::debug!("Skill {id} 的 Pi Skills 目录与 SSOT 相同");
                            } else {
                                // Keep the target path even if it does not exist at the moment;
                                // another process may sync this Skill during the backup, so it
                                // must be checked again before deleting the SSOT.
                                pi_removal_path = Some(destination.clone());
                                if destination.exists() || Self::is_symlink(&destination) {
                                    if let Err(err) = Self::inspect_pi_skill_destination(
                                        &source,
                                        &destination,
                                        &directory,
                                    ) {
                                        log::warn!(
                                            "Skill {id} 卸载时跳过 Pi 清理，保留 {}: {err}",
                                            destination.display()
                                        );
                                        preserved_pi_path = Some(destination);
                                        pi_removal_path = None;
                                        pi_cleanup_incomplete = true;
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            log::warn!(
                                "Skill {id} 卸载时无法解析 Pi Skills 目录，跳过 Pi 清理: {err}"
                            );
                            pi_cleanup_incomplete = true;
                        }
                    }

                    let backup_path = Self::create_uninstall_backup_excluding(
                        &skill,
                        preserved_pi_path.as_deref(),
                    )?
                    .map(|path| path.to_string_lossy().to_string());

                    if let Some(destination) = mcode_destination {
                        Self::remove_verified_pi_destination(&source, &destination, &directory)
                            .context(
                                "MiniMax Code Skill could not be removed; uninstall cancelled",
                            )?;
                    }

                    // The Pi directory may contain a Skill of the same name that the user
                    // maintains themselves. Before deleting the SSOT, remove only copies that can
                    // be verified as deployed by MultiClaude; keep other paths and return a
                    // warning.
                    if let Some(destination) = pi_removal_path {
                        let removal =
                            Self::remove_verified_pi_destination(&source, &destination, &directory);
                        if let Err(err) = removal {
                            log::warn!("Skill {id} 卸载时 Pi 清理失败，将继续卸载: {err}");
                            pi_cleanup_incomplete = true;
                            if destination.exists() || Self::is_symlink(&destination) {
                                preserved_pi_path = Some(destination);
                            }
                        }
                    }

                    // Other apps keep the existing per-item fault-tolerant behavior.
                    for app in AppType::all() {
                        if matches!(app, AppType::Pi | AppType::Mcode) {
                            continue;
                        }
                        let _ = Self::remove_from_app_preserving(
                            &directory,
                            &app,
                            preserved_pi_path.as_deref(),
                        );
                    }

                    // Delete from the SSOT
                    let skill_path = ssot_dir.join(&directory);
                    let overlaps_preserved_pi = preserved_pi_path
                        .as_deref()
                        .is_some_and(|path| Self::paths_overlap(&skill_path, path));
                    if overlaps_preserved_pi {
                        log::warn!("Skill {id} 的 SSOT 路径与保留的 Pi 副本重叠，跳过文件删除");
                    } else if skill_path.exists() {
                        fs::remove_dir_all(&skill_path)?;
                    }
                    (backup_path, preserved_pi_path, pi_cleanup_incomplete)
                }
                Err(err) => {
                    log::warn!(
                    "Skill {id} 的 directory 非法（{:?}），跳过文件清理，仅删除数据库记录: {err}",
                    skill.directory
                );
                    (None, None, true)
                }
            };

        // Delete from the database
        db.delete_skill(id)?;

        log::info!(
            "Skill {} 卸载成功{}",
            skill.name,
            backup_path
                .as_deref()
                .map(|path| format!(", backup: {path}"))
                .unwrap_or_default()
        );

        Ok(SkillUninstallResult {
            backup_path,
            preserved_pi_path: preserved_pi_path.map(|path| path.to_string_lossy().to_string()),
            pi_cleanup_incomplete,
        })
    }

    // ========== Update detection ==========

    /// Compute the SHA-256 hash of a directory's content
    ///
    /// Recursively walks all non-hidden files under the directory, sorted by relative path in
    /// lexicographic order, and feeds "relative path\0content\0" file by file into a single
    /// hasher.
    pub fn compute_dir_hash(dir: &Path) -> Result<String> {
        use sha2::{Digest, Sha256};

        let mut files: Vec<PathBuf> = Vec::new();
        Self::collect_files_for_hash(dir, dir, &mut files)?;
        files.sort();

        let mut hasher = Sha256::new();
        for file_path in &files {
            let relative = file_path.strip_prefix(dir).unwrap_or(file_path);
            let rel_str = relative.to_string_lossy().replace('\\', "/");
            hasher.update(rel_str.as_bytes());
            hasher.update(b"\0");
            let content = fs::read(file_path)
                .with_context(|| format!("读取文件失败: {}", file_path.display()))?;
            hasher.update(&content);
            hasher.update(b"\0");
        }

        Ok(format!("{:x}", hasher.finalize()))
    }

    /// Recursively collect all non-hidden files under the directory
    #[allow(clippy::only_used_in_recursion)]
    fn collect_files_for_hash(base: &Path, current: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
        let entries = fs::read_dir(current)
            .with_context(|| format!("读取目录失败: {}", current.display()))?;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                Self::collect_files_for_hash(base, &path, files)?;
            } else {
                files.push(path);
            }
        }
        Ok(())
    }

    /// Destructive operations of a Pi copy deployment need to compare the complete directory tree
    /// and cannot reuse the update detection hash: hidden files, empty directories or a change of
    /// file type all mean the user has modified the native directory.
    fn compute_pi_deployment_hash(dir: &Path) -> Result<String> {
        use sha2::{Digest, Sha256};

        let mut entries = Vec::new();
        Self::collect_tree_entries(dir, &mut entries)?;
        entries.sort();

        let mut hasher = Sha256::new();
        for path in entries {
            let relative = path.strip_prefix(dir).unwrap_or(&path);
            hasher.update(relative.to_string_lossy().replace('\\', "/").as_bytes());
            hasher.update(b"\0");

            let metadata = fs::symlink_metadata(&path)?;
            let file_type = metadata.file_type();
            if file_type.is_symlink() {
                hasher.update(b"link\0");
                hasher.update(fs::read_link(&path)?.to_string_lossy().as_bytes());
            } else if file_type.is_dir() {
                hasher.update(b"dir\0");
            } else if file_type.is_file() {
                hasher.update(b"file\0");
                hasher.update(fs::read(&path)?);
            } else {
                hasher.update(b"other\0");
            }
            hasher.update(b"\0");
        }

        Ok(format!("{:x}", hasher.finalize()))
    }

    fn collect_tree_entries(current: &Path, entries: &mut Vec<PathBuf>) -> Result<()> {
        for entry in
            fs::read_dir(current).with_context(|| format!("读取目录失败: {}", current.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            entries.push(path.clone());
            if file_type.is_dir() {
                Self::collect_tree_entries(&path, entries)?;
            }
        }
        Ok(())
    }

    /// Determine the local hash that check_updates should use.
    ///
    /// The order is critical: first confirm that the SSOT directory exists, then trust the
    /// content_hash cached in the database. After restoring a database backup on a new machine,
    /// the Skill files do not move with the database; the cached hash is still there while the
    /// directory is missing. Taking the cache first would wrongly report such a Skill as 「无更新」 (no
    /// updates), permanently hiding the missing state. Directory missing → return None, which
    /// necessarily differs from the remote hash, so the Skill goes into the update list;
    /// update_skill already tolerates a missing directory (delete only if it exists, then copy the
    /// whole thing), so clicking update rebuilds it.
    ///
    /// Returns `(hash, freshly_computed)`; freshly_computed means the hash was computed on the
    /// spot, and the caller should backfill the database cache.
    fn local_hash_for_update_check(
        ssot_dir: &Path,
        raw_directory: &str,
        cached_hash: Option<&str>,
    ) -> Option<(String, bool)> {
        // A dirty directory would make compute_dir_hash recursively walk an arbitrary directory,
        // and the hash result leaks a little information through the 「有无更新」 (update available or
        // not) state in the UI; when a path cannot be built safely, it also must not report 「可更新」
        // (update available): update_skill would fail hard on the same validation, so only the
        // cache can be reused.
        let directory = match Self::require_valid_directory(raw_directory) {
            Ok(d) => d,
            Err(err) => {
                log::warn!("Skill directory 非法，跳过本地目录检查: {err}");
                return cached_hash.map(|h| (h.to_string(), false));
            }
        };

        let local_dir = ssot_dir.join(&directory);
        if !local_dir.exists() {
            return None;
        }

        if let Some(h) = cached_hash {
            return Some((h.to_string(), false));
        }

        match Self::compute_dir_hash(&local_dir) {
            Ok(h) => Some((h, true)),
            Err(_) => None,
        }
    }

    /// Check all installed Skills for updates
    ///
    /// Only Skills with a repo_owner are checked (local Skills are skipped), and downloads are
    /// grouped by repository to avoid downloading the same repository more than once.
    pub async fn check_updates(&self, db: &Arc<Database>) -> Result<Vec<SkillUpdateInfo>> {
        Ok(self.check_updates_report(db).await?.updates)
    }

    /// Check for updates, and report per repository the repositories that could not be read
    /// (download failure / timeout / scan failure).
    pub async fn check_updates_report(&self, db: &Arc<Database>) -> Result<SkillUpdateCheckResult> {
        let skills = db.get_all_installed_skills()?;
        let mut updates = Vec::new();
        let mut failures = Vec::new();

        // Group by (owner, name, branch)
        let mut repo_groups: HashMap<(String, String, String), Vec<InstalledSkill>> =
            HashMap::new();

        for skill in skills.into_values() {
            let (owner, name, branch) =
                match (&skill.repo_owner, &skill.repo_name, &skill.repo_branch) {
                    (Some(o), Some(n), Some(b)) => (o.clone(), n.clone(), b.clone()),
                    (Some(o), Some(n), None) => (o.clone(), n.clone(), "main".to_string()),
                    _ => continue,
                };
            repo_groups
                .entry((owner, name, branch))
                .or_default()
                .push(skill);
        }

        let ssot_dir = Self::get_ssot_dir()?;

        for ((owner, name, branch), group_skills) in &repo_groups {
            let repo = SkillRepo {
                owner: owner.clone(),
                name: name.clone(),
                branch: branch.clone(),
                enabled: true,
            };

            // Download the repository ZIP
            let (temp_guard, _used_branch) = match timeout(
                std::time::Duration::from_secs(60),
                self.download_repo(&repo),
            )
            .await
            {
                Ok(Ok(result)) => result,
                Ok(Err(e)) => {
                    log::warn!("检查更新时下载 {}/{} 失败: {e}", owner, name);
                    failures.push(Self::repo_failure(&repo, e.to_string()));
                    continue;
                }
                Err(_) => {
                    log::warn!("检查更新时下载 {}/{} 超时", owner, name);
                    failures.push(Self::repo_failure(
                        &repo,
                        Self::download_timeout_error(&repo),
                    ));
                    continue;
                }
            };
            let temp_dir = temp_guard.path();

            // Scan all Skill directories in the repository
            let mut remote_skills: Vec<DiscoverableSkill> = Vec::new();
            if let Err(e) = self.scan_dir_recursive(temp_dir, temp_dir, &repo, &mut remote_skills) {
                // The scan failed partway: compare what was already scanned as usual, but report
                // truthfully that this repository may be incomplete
                log::warn!("检查更新时扫描 {}/{} 失败: {e}", owner, name);
                failures.push(Self::repo_failure(&repo, e.to_string()));
            }

            // Remote I/O is complete. Stabilize the local DB + SSOT while hashes
            // are read and any missing hash metadata is backfilled.
            let _state_guard = skill_state_read_guard();

            for skill in group_skills {
                let remote_match = Self::find_remote_skill_for_install(
                    &remote_skills,
                    &skill.directory,
                    skill.readme_url.as_deref(),
                );
                let remote_skill_dir = match remote_match {
                    Some(rs) => match Self::resolve_skill_source_dir(temp_dir, &rs.directory) {
                        Some(path) => path,
                        None => continue,
                    },
                    None => continue,
                };

                let remote_hash = match Self::compute_dir_hash(&remote_skill_dir) {
                    Ok(h) => h,
                    Err(e) => {
                        log::warn!("计算远程哈希失败 {}: {e}", skill.id);
                        continue;
                    }
                };

                let local_hash = match Self::local_hash_for_update_check(
                    &ssot_dir,
                    &skill.directory,
                    skill.content_hash.as_deref(),
                ) {
                    Some((h, freshly_computed)) => {
                        if freshly_computed {
                            let _ = db.update_skill_hash(&skill.id, &h, 0);
                        }
                        Some(h)
                    }
                    None => None,
                };

                if local_hash.as_deref() != Some(&remote_hash) {
                    updates.push(SkillUpdateInfo {
                        id: skill.id.clone(),
                        name: skill.name.clone(),
                        current_hash: local_hash,
                        remote_hash,
                    });
                }
            }
        }

        // Grouping uses a HashMap, sort so that the result is stable
        failures.sort_by(|a: &SkillRepoFailure, b| (&a.owner, &a.name).cmp(&(&b.owner, &b.name)));
        Ok(SkillUpdateCheckResult { updates, failures })
    }

    fn repo_failure(repo: &SkillRepo, error: String) -> SkillRepoFailure {
        SkillRepoFailure {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
            branch: repo.branch.clone(),
            error,
        }
    }

    fn download_timeout_error(repo: &SkillRepo) -> String {
        format_skill_error(
            "DOWNLOAD_TIMEOUT",
            &[
                ("owner", &repo.owner),
                ("name", &repo.name),
                ("timeout", "60"),
            ],
            Some("checkNetwork"),
        )
    }

    /// Persist the updated Skill metadata and re-read the authoritative app enabled states from
    /// the database.
    ///
    /// The update process includes a network download, during which the user may toggle enabled
    /// states or uninstall the Skill. The DAO that only updates an existing record must be used
    /// here, to avoid an old snapshot overwriting `enabled_*` and to avoid re-inserting an
    /// uninstalled record.
    fn persist_updated_skill_metadata(
        db: &Arc<Database>,
        updated_skill: &InstalledSkill,
    ) -> Result<InstalledSkill> {
        if !db.update_skill_metadata(updated_skill)? {
            return Err(anyhow!("Skill no longer installed: {}", updated_skill.id));
        }

        db.get_installed_skill(&updated_skill.id)?
            .ok_or_else(|| anyhow!("Skill no longer installed: {}", updated_skill.id))
    }

    /// Update a single Skill (download again and replace the local files)
    pub async fn update_skill(&self, db: &Arc<Database>, skill_id: &str) -> Result<InstalledSkill> {
        let mut skill = db
            .get_installed_skill(skill_id)?
            .ok_or_else(|| anyhow!("Skill not found: {skill_id}"))?;
        skill.apps.pi = Self::skill_exists_in_app(&skill.directory, &AppType::Pi);

        // The three dangerous operations that follow in this function all build paths from
        // directory: the backup source (copies an arbitrary directory into the backup area and
        // lists it in the UI), remove_dir_all (deletes an arbitrary directory), and
        // copy_dir_recursive (writes remote repository content to an arbitrary path). The
        // validation must come before all three.
        Self::require_valid_directory(&skill.directory)?;

        let (owner, name, branch) = match (&skill.repo_owner, &skill.repo_name) {
            (Some(o), Some(n)) => (
                o.clone(),
                n.clone(),
                skill
                    .repo_branch
                    .clone()
                    .unwrap_or_else(|| "main".to_string()),
            ),
            _ => return Err(anyhow!("Cannot update local skill: {skill_id}")),
        };

        let repo = SkillRepo {
            owner: owner.clone(),
            name: name.clone(),
            branch: branch.clone(),
            enabled: true,
        };

        let ssot_dir = Self::get_ssot_dir()?;
        if skill.apps.pi {
            Self::get_distinct_app_skills_dir(&ssot_dir, &AppType::Pi)?;
        }

        // Download the repository
        let (temp_guard, used_branch) = timeout(
            std::time::Duration::from_secs(60),
            self.download_repo(&repo),
        )
        .await
        .map_err(|_| {
            anyhow!(format_skill_error(
                "DOWNLOAD_TIMEOUT",
                &[("owner", &owner), ("name", &name), ("timeout", "60")],
                Some("checkNetwork"),
            ))
        })??;
        let temp_dir = temp_guard.path();

        // Find the Skill source directory in the extracted repository
        let mut remote_skills: Vec<DiscoverableSkill> = Vec::new();
        let _ = self.scan_dir_recursive(temp_dir, temp_dir, &repo, &mut remote_skills);

        let remote_match = Self::find_remote_skill_for_install(
            &remote_skills,
            &skill.directory,
            skill.readme_url.as_deref(),
        )
        .ok_or_else(|| {
            anyhow!(format_skill_error(
                "SKILL_DIR_NOT_FOUND",
                &[("path", &skill.directory)],
                Some("checkRepoUrl"),
            ))
        })?;

        let source =
            Self::resolve_skill_source_dir(temp_dir, &remote_match.directory).ok_or_else(|| {
                let missing = temp_dir.join(&remote_match.directory).display().to_string();
                anyhow!(format_skill_error(
                    "SKILL_DIR_NOT_FOUND",
                    &[("path", &missing)],
                    Some("checkRepoUrl"),
                ))
            })?;

        let canonical_temp = temp_dir
            .canonicalize()
            .unwrap_or_else(|_| temp_dir.to_path_buf());
        let resolved_doc_path = source
            .canonicalize()
            .ok()
            .and_then(|source| Self::doc_path_for_source(&canonical_temp, &source));

        // Downloads do not mutate local state, so acquire only now and hold the
        // guard through the SSOT replacement, DB metadata update, and app sync.
        let _state_guard = skill_state_write_guard();

        // The user may have uninstalled this Skill during the download and scan. It must be
        // confirmed again that the record still exists before any backup, deletion or copy;
        // otherwise, even though the final metadata UPDATE would notice the missing row, the
        // already uninstalled SSOT directory would first be recreated here.
        let mut current_skill = db
            .get_installed_skill(&skill.id)?
            .ok_or_else(|| anyhow!("Skill no longer installed: {}", skill.id))?;
        if current_skill.directory != skill.directory
            || current_skill.repo_owner != skill.repo_owner
            || current_skill.repo_name != skill.repo_name
            || current_skill.repo_branch != skill.repo_branch
            || current_skill.installed_at != skill.installed_at
        {
            return Err(anyhow!("Skill changed during update: {}", skill.id));
        }
        Self::require_valid_directory(&current_skill.directory)?;
        current_skill.apps.pi = Self::skill_exists_in_app(&current_skill.directory, &AppType::Pi);
        let skill = current_skill;

        let dest = ssot_dir.join(&skill.directory);
        let mut deployments = Vec::new();
        for app in [AppType::Pi, AppType::Mcode] {
            if skill.apps.is_enabled_for(&app) {
                let destination =
                    Self::get_distinct_app_skills_dir(&ssot_dir, &app)?.join(&skill.directory);
                if let Some(deployment) =
                    Self::inspect_pi_skill_destination(&dest, &destination, &skill.directory)?
                {
                    deployments.push((destination, deployment));
                }
            }
        }

        // Back up the old files
        let _ = Self::create_uninstall_backup(&skill);

        if !skill.apps.mcode {
            if dest.exists() {
                fs::remove_dir_all(&dest)?;
            }
            Self::copy_dir_recursive(&source, &dest)?;
        }

        // Compute the new hash + parse the new metadata
        let metadata_source = if skill.apps.mcode { &source } else { &dest };
        let new_hash = Self::compute_dir_hash(metadata_source).ok();
        let skill_md = metadata_source.join("SKILL.md");
        let (new_name, new_description) = Self::read_skill_name_desc(&skill_md, &skill.directory);

        // Update readme_url
        let doc_path = Self::choose_doc_path(
            resolved_doc_path,
            skill.readme_url.as_deref(),
            &skill.directory,
        );
        let readme_url = Self::build_skill_doc_url(&owner, &name, &used_branch, &doc_path);

        let updated_metadata = InstalledSkill {
            id: skill.id.clone(),
            name: new_name,
            description: new_description,
            directory: skill.directory.clone(),
            repo_owner: skill.repo_owner.clone(),
            repo_name: skill.repo_name.clone(),
            repo_branch: Some(used_branch),
            readme_url,
            apps: skill.apps.clone(),
            installed_at: skill.installed_at,
            content_hash: new_hash,
            updated_at: chrono::Utc::now().timestamp(),
        };

        let mut updated_skill = if skill.apps.mcode {
            Self::update_mcode_skill_files(&source, &dest, &skill.directory, &deployments, || {
                if !db.update_skill_metadata(&updated_metadata)? {
                    return Err(anyhow!("Skill no longer installed: {}", skill.id));
                }
                Ok(updated_metadata)
            })?
        } else {
            for (destination, deployment) in deployments {
                Self::refresh_pi_skill_destination(
                    &dest,
                    &destination,
                    &updated_metadata.directory,
                    &deployment,
                )?;
            }
            Self::persist_updated_skill_metadata(db, &updated_metadata)?
        };
        updated_skill.apps.pi = Self::skill_exists_in_app(&updated_skill.directory, &AppType::Pi);

        // Sync to all enabled app directories
        for app in updated_skill.apps.enabled_apps() {
            if matches!(app, AppType::Pi | AppType::Mcode) {
                continue;
            }
            if let Err(e) = Self::sync_to_app_dir(&updated_skill.directory, &app) {
                log::warn!("同步更新后的 skill 到 {:?} 失败: {e}", app);
            }
        }

        log::info!("Skill {} 更新成功", updated_skill.name);
        Ok(updated_skill)
    }

    // Keep the old SSOT and native copies until metadata is committed. In particular,
    // a failed native write must not make the old copy appear to be a user edit.
    fn update_mcode_skill_files<T>(
        source: &Path,
        ssot: &Path,
        directory: &str,
        deployments: &[(PathBuf, PiSkillDeployment)],
        commit: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        Self::validate_sync_source_dir(source, directory)?;
        let native = Self::get_app_skills_dir(&AppType::Mcode)?.join(directory);
        let mut targets = vec![(ssot.to_path_buf(), false)];
        for (destination, deployment) in deployments {
            Self::ensure_pi_skill_destination_matches(ssot, destination, directory)?;
            targets.push((
                destination.clone(),
                matches!(deployment, PiSkillDeployment::Symlink { .. }),
            ));
        }
        if !native.exists() && !Self::is_symlink(&native) {
            targets.push((native, Self::get_sync_method() != SyncMethod::Copy));
        }

        let mut staged = Vec::new();
        for (destination, symlink) in targets {
            let parent = destination
                .parent()
                .context("Skill destination has no parent")?;
            fs::create_dir_all(parent)?;
            let staging = tempfile::Builder::new()
                .prefix(".mcode-skill-update-")
                .tempdir_in(parent)?;
            let replacement = staging.path().join("new");
            if symlink {
                if let Err(error) = Self::create_symlink(ssot, &replacement) {
                    if Self::get_sync_method() == SyncMethod::Symlink
                        || Self::is_symlink(&destination)
                    {
                        return Err(error);
                    }
                    Self::copy_dir_recursive(source, &replacement)?;
                }
            } else {
                Self::copy_dir_recursive(source, &replacement)?;
            }
            staged.push((destination, staging));
        }

        let mut changed = 0;
        let result = (|| {
            for (destination, staging) in &staged {
                if destination.exists() || Self::is_symlink(destination) {
                    fs::rename(destination, staging.path().join("old"))?;
                }
                changed += 1;
                fs::rename(staging.path().join("new"), destination)?;
            }
            commit()
        })();
        if let Err(error) = result {
            let mut rollback_errors = Vec::new();
            for (destination, staging) in staged[..changed].iter().rev() {
                let restore = || -> Result<()> {
                    Self::remove_path(destination)?;
                    let old = staging.path().join("old");
                    if old.exists() || Self::is_symlink(&old) {
                        fs::rename(old, destination)?;
                    }
                    Ok(())
                };
                if let Err(restore_error) = restore() {
                    rollback_errors.push(format!("{}: {restore_error}", destination.display()));
                }
            }
            if !rollback_errors.is_empty() {
                let backups: Vec<_> = staged.into_iter().map(|(_, stage)| stage.keep()).collect();
                return Err(anyhow!(
                    "{error}; MiniMax Code Skill rollback failed: {}; backups: {backups:?}",
                    rollback_errors.join("; ")
                ));
            }
            return Err(error);
        }
        result
    }

    /// Compute the hash for installed Skills that lack a content_hash
    pub fn backfill_content_hashes(db: &Arc<Database>) -> Result<usize> {
        let _state_guard = skill_state_write_guard();
        let skills = db.get_all_installed_skills()?;
        let ssot_dir = Self::get_ssot_dir()?;
        let mut count = 0;

        for skill in skills.values() {
            if skill.content_hash.is_some() {
                continue;
            }
            let Ok(directory) = Self::require_valid_directory(&skill.directory) else {
                log::warn!("跳过非法 directory 的哈希回填: {:?}", skill.directory);
                continue;
            };
            let skill_dir = ssot_dir.join(&directory);
            if !skill_dir.exists() {
                continue;
            }
            match Self::compute_dir_hash(&skill_dir) {
                Ok(hash) => {
                    let _ = db.update_skill_hash(&skill.id, &hash, 0);
                    count += 1;
                }
                Err(e) => {
                    log::warn!("补算哈希失败 {}: {e}", skill.id);
                }
            }
        }

        if count > 0 {
            log::info!("已为 {count} 个 Skill 补算内容哈希");
        }
        Ok(count)
    }

    /// Migrate the Skill storage location (move files between the two SSOT directories)
    ///
    /// Safety strategy: move the files first, change the setting afterwards. If it crashes midway,
    /// the setting still points to the old directory.
    pub fn migrate_storage(
        db: &Arc<Database>,
        target: SkillStorageLocation,
    ) -> Result<MigrationResult> {
        let _state_guard = skill_state_write_guard();
        let current = crate::settings::get_skill_storage_location();
        if current == target {
            return Ok(MigrationResult {
                migrated_count: 0,
                skipped_count: 0,
                errors: vec![],
            });
        }

        // 1. Resolve the old and new directories (without changing the setting)
        let old_dir = Self::get_ssot_dir()?;
        let new_dir = match target {
            SkillStorageLocation::CcSwitch => get_app_config_dir().join("skills"),
            SkillStorageLocation::Unified => {
                crate::config::get_home_dir().join(".agents").join("skills")
            }
        };
        fs::create_dir_all(&new_dir)?;
        Self::validate_skill_storage_destination(&new_dir)?;

        // 2. Move the skill directories one by one
        let skills = db.get_all_installed_skills()?;
        let pi_dir = Self::get_app_skills_dir(&AppType::Pi)?;
        let pi_uses_old_ssot = Self::paths_alias(&old_dir, &pi_dir);
        let mut pi_deployments = Vec::new();
        let mut mcode_deployments = Vec::new();
        let mut pi_native_sources = Vec::new();
        let mut result = MigrationResult {
            migrated_count: 0,
            skipped_count: 0,
            errors: vec![],
        };

        for skill in skills.values() {
            // Below are rename and remove_dir_all, and a dirty directory could move away or
            // delete an arbitrary directory. Soft failure: this function already has an errors
            // collection channel, so record one entry and continue with the other skills without
            // aborting the whole run, since the user is only switching the storage location.
            let directory = match Self::require_valid_directory(&skill.directory) {
                Ok(directory) => directory,
                Err(err) => {
                    result
                        .errors
                        .push(format!("{}: {err}", skill.directory.escape_debug()));
                    continue;
                }
            };
            let src = old_dir.join(&directory);
            let dst = new_dir.join(&directory);

            if !src.exists() {
                result.skipped_count += 1;
                continue;
            }
            if dst.exists() {
                result.skipped_count += 1;
                continue;
            }

            // Before moving the SSOT, confirm that the Pi target is really managed by the old
            // source. External directories of the same name take no part in the migration and are
            // not overwritten; confirmed links or copies carry the old value into the protected
            // replacement.
            let pi_deployment = if pi_uses_old_ssot {
                None
            } else {
                let pi_destination = pi_dir.join(&directory);
                Self::inspect_pi_skill_destination(&src, &pi_destination, &directory)
                    .ok()
                    .flatten()
            };
            if skill.apps.mcode {
                let destination = Self::get_app_skills_dir(&AppType::Mcode)?.join(&directory);
                if let Some(deployment) =
                    Self::inspect_pi_skill_destination(&src, &destination, &directory)
                        .ok()
                        .flatten()
                {
                    mcode_deployments.push((directory.clone(), destination, deployment));
                }
            }

            // Prefer rename (an atomic operation on the same file system), fall back to
            // copy+delete
            match fs::rename(&src, &dst) {
                Ok(()) => {
                    result.migrated_count += 1;
                    if pi_uses_old_ssot {
                        pi_native_sources.push(directory);
                    } else if let Some(deployment) = pi_deployment {
                        pi_deployments.push((directory, deployment));
                    }
                }
                Err(_) => match Self::copy_dir_recursive(&src, &dst) {
                    Ok(()) => {
                        let _ = fs::remove_dir_all(&src);
                        result.migrated_count += 1;
                        if pi_uses_old_ssot {
                            pi_native_sources.push(directory);
                        } else if let Some(deployment) = pi_deployment {
                            pi_deployments.push((directory, deployment));
                        }
                    }
                    Err(e) => {
                        result.errors.push(format!("{}: {e}", skill.directory));
                    }
                },
            }
        }

        // 3. Persist the setting only after the files have been moved
        crate::settings::set_skill_storage_location(target)?;

        for (directory, destination, deployment) in mcode_deployments {
            let source = new_dir.join(&directory);
            if let Err(err) =
                Self::refresh_pi_skill_destination(&source, &destination, &directory, &deployment)
            {
                result.errors.push(format!("{directory}: {err}"));
            }
        }

        // 4. Refresh the symlinks in all app directories (pointing to the new SSOT)
        for app in AppType::all() {
            let _ = Self::sync_to_app_unlocked(db, &app);
        }
        for (directory, deployment) in pi_deployments {
            let source = new_dir.join(&directory);
            let destination = pi_dir.join(&directory);
            if let Err(err) =
                Self::refresh_pi_skill_destination(&source, &destination, &directory, &deployment)
            {
                result.errors.push(format!("{directory}: {err}"));
            }
        }
        for directory in pi_native_sources {
            if let Err(err) = Self::sync_to_app_dir(&directory, &AppType::Pi) {
                result.errors.push(format!("{directory}: {err}"));
            }
        }

        log::info!(
            "Skill 存储迁移完成: {} 迁移, {} 跳过, {} 错误",
            result.migrated_count,
            result.skipped_count,
            result.errors.len()
        );

        Ok(result)
    }

    pub fn list_backups() -> Result<Vec<SkillBackupEntry>> {
        let backup_dir = Self::get_backup_dir()?;
        let mut entries = Vec::new();

        for entry in fs::read_dir(&backup_dir)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    log::warn!("读取 Skill 备份目录项失败: {err}");
                    continue;
                }
            };
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }

            match Self::read_backup_metadata(&path) {
                Ok(metadata) => entries.push(SkillBackupEntry {
                    backup_id: entry.file_name().to_string_lossy().to_string(),
                    backup_path: path.to_string_lossy().to_string(),
                    created_at: metadata.backup_created_at,
                    skill: metadata.skill,
                }),
                Err(err) => {
                    log::warn!("解析 Skill 备份失败 {}: {err:#}", path.display());
                }
            }
        }

        entries.sort_by_key(|entry| std::cmp::Reverse(entry.created_at));
        Ok(entries)
    }

    pub fn delete_backup(backup_id: &str) -> Result<()> {
        let backup_path = Self::backup_path_for_id(backup_id)?;
        let metadata = fs::symlink_metadata(&backup_path)
            .with_context(|| format!("failed to access {}", backup_path.display()))?;

        if !metadata.is_dir() {
            return Err(anyhow!(
                "Skill backup is not a directory: {}",
                backup_path.display()
            ));
        }

        fs::remove_dir_all(&backup_path)
            .with_context(|| format!("failed to delete {}", backup_path.display()))?;

        log::info!("Skill 备份已删除: {}", backup_path.display());
        Ok(())
    }

    pub fn restore_from_backup(
        db: &Arc<Database>,
        backup_id: &str,
        current_app: &AppType,
    ) -> Result<InstalledSkill> {
        let _state_guard = skill_state_write_guard();
        let backup_path = Self::backup_path_for_id(backup_id)?;
        let metadata = Self::read_backup_metadata(&backup_path)?;
        let backup_skill_dir = backup_path.join("skill");
        if !backup_skill_dir.join("SKILL.md").exists() {
            return Err(anyhow!(
                "Skill backup is invalid or missing SKILL.md: {}",
                backup_path.display()
            ));
        }

        let existing_skills = db.get_all_installed_skills()?;
        if existing_skills.contains_key(&metadata.skill.id)
            || existing_skills.values().any(|skill| {
                skill
                    .directory
                    .eq_ignore_ascii_case(&metadata.skill.directory)
            })
        {
            return Err(anyhow!(
                "Skill already exists, please uninstall the current one first: {}",
                metadata.skill.directory
            ));
        }

        // meta.json is file content (it may come from manual placement or an untrusted backup),
        // and directory was previously joined directly without any validation: it could traverse
        // out of the SSOT directory and write anywhere. It must be validated first.
        let directory = Self::require_valid_directory(&metadata.skill.directory)?;

        let ssot_dir = Self::get_ssot_dir()?;
        let restore_path = ssot_dir.join(&directory);
        if restore_path.exists() || Self::is_symlink(&restore_path) {
            return Err(anyhow!(
                "Restore target already exists: {}",
                restore_path.display()
            ));
        }

        let mut restored_skill = metadata.skill;
        restored_skill.directory = directory;
        restored_skill.installed_at = Utc::now().timestamp();
        restored_skill.apps = SkillApps::only(current_app);
        restored_skill.updated_at = 0;

        Self::copy_dir_recursive(&backup_skill_dir, &restore_path)?;

        // Recompute the content hash
        restored_skill.content_hash = Self::compute_dir_hash(&restore_path).ok();

        if let Err(err) = db.save_skill(&restored_skill) {
            let _ = fs::remove_dir_all(&restore_path);
            return Err(err.into());
        }

        if !restored_skill.apps.is_empty() {
            if let Err(err) = Self::sync_to_app_dir(&restored_skill.directory, current_app) {
                let _ = db.delete_skill(&restored_skill.id);
                let _ = fs::remove_dir_all(&restore_path);
                return Err(err);
            }
        }

        log::info!(
            "Skill {} 已从备份恢复到 {}",
            restored_skill.name,
            restore_path.display()
        );

        Ok(restored_skill)
    }

    /// Toggle an app's enabled state
    ///
    /// Enable: copy into the app directory
    /// Disable: delete from the app directory
    pub fn toggle_app(db: &Arc<Database>, id: &str, app: &AppType, enabled: bool) -> Result<()> {
        let _state_guard = skill_state_write_guard();
        // Get the current skill
        let mut skill = db
            .get_installed_skill(id)?
            .ok_or_else(|| anyhow!("Skill not found: {id}"))?;

        // Update the state
        skill.apps.set_enabled_for(app, enabled);

        // Sync the files
        if enabled {
            Self::sync_to_app_dir(&skill.directory, app)?;
        } else {
            Self::remove_from_app(&skill.directory, app)?;
        }

        // Pi follows its native exists=active rule; other apps keep their
        // established persisted desired-state flags.
        if !matches!(app, AppType::Pi) {
            db.update_skill_apps(id, &skill.apps)?;
        }

        log::info!("Skill {} 的 {:?} 状态已更新为 {}", skill.name, app, enabled);

        Ok(())
    }

    /// Scan for unmanaged Skills
    ///
    /// Scans each app's directory to find Skills not managed by MultiClaude
    pub fn scan_unmanaged(db: &Arc<Database>) -> Result<Vec<UnmanagedSkill>> {
        let _state_guard = skill_state_read_guard();
        let managed_skills = db.get_all_installed_skills()?;
        let managed_dirs: HashSet<String> = managed_skills
            .values()
            .map(|s| s.directory.clone())
            .collect();

        // Collect all directories to scan and their source labels
        let mut scan_sources: Vec<(PathBuf, String)> = Vec::new();
        for app in AppType::all() {
            if let Ok(d) = Self::get_app_skills_dir(&app) {
                scan_sources.push((d, app.as_str().to_string()));
            }
        }
        if let Some(agents_dir) = get_agents_skills_dir() {
            scan_sources.push((agents_dir, "agents".to_string()));
        }
        if let Ok(ssot_dir) = Self::get_ssot_dir() {
            scan_sources.push((ssot_dir, "cc-switch".to_string()));
        }

        let mut unmanaged: HashMap<String, UnmanagedSkill> = HashMap::new();

        for (scan_dir, label) in &scan_sources {
            let entries = match fs::read_dir(scan_dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let dir_name = entry.file_name().to_string_lossy().to_string();
                if dir_name.starts_with('.') || managed_dirs.contains(&dir_name) {
                    continue;
                }

                let skill_md = path.join("SKILL.md");
                if !skill_md.exists() {
                    continue;
                }
                let (name, description) = Self::read_skill_name_desc(&skill_md, &dir_name);

                unmanaged
                    .entry(dir_name.clone())
                    .and_modify(|s| s.found_in.push(label.clone()))
                    .or_insert(UnmanagedSkill {
                        directory: dir_name,
                        name,
                        description,
                        found_in: vec![label.clone()],
                        path: path.display().to_string(),
                    });
            }
        }

        Ok(unmanaged.into_values().collect())
    }

    /// Import Skills from the app directories
    ///
    /// Import unmanaged Skills into MultiClaude's unified management
    pub fn import_from_apps(
        db: &Arc<Database>,
        imports: Vec<ImportSkillSelection>,
    ) -> Result<Vec<InstalledSkill>> {
        let _state_guard = skill_state_write_guard();
        let ssot_dir = Self::get_ssot_dir()?;
        let agents_lock = parse_agents_lock();
        let mut imported = Vec::new();
        let mut skipped_mcode = Vec::new();
        let mut not_enabled = Vec::new();

        // Save the repositories found in the lock file to skill_repos
        save_repos_from_lock(
            db,
            &agents_lock,
            imports.iter().map(|selection| selection.directory.as_str()),
        );

        // Collect all candidate directories to search
        let mut search_sources: Vec<(PathBuf, String)> = Vec::new();
        for app in AppType::all() {
            if let Ok(d) = Self::get_app_skills_dir(&app) {
                search_sources.push((d, app.as_str().to_string()));
            }
        }
        if let Some(agents_dir) = get_agents_skills_dir() {
            search_sources.push((agents_dir, "agents".to_string()));
        }
        search_sources.push((ssot_dir.clone(), "cc-switch".to_string()));

        for selection in imports {
            // selection.directory is passed in directly by frontend IPC and previously had no
            // validation anywhere along the way, yet it is used to probe for the source
            // directory, as the target of copy_dir_recursive, and is finally stored in the
            // database unchanged. Rejecting it at the entry point cuts off both the "dirty value
            // sink" and the "dirty value source".
            let dir_name = match Self::require_valid_directory(&selection.directory) {
                Ok(dir_name) => dir_name,
                Err(err) => {
                    log::warn!("跳过导入：{err}");
                    continue;
                }
            };
            // Search in all candidate directories
            let mut source_path: Option<PathBuf> = None;

            for (base, label) in &search_sources {
                let skill_path = base.join(&dir_name);
                if skill_path.exists() {
                    if source_path.is_none() {
                        source_path = Some(skill_path);
                    }
                    log::debug!("Skill '{dir_name}' found in source '{label}'");
                }
            }

            let source = match source_path {
                Some(p) => p,
                None => continue,
            };
            if !source.join("SKILL.md").exists() {
                log::warn!(
                    "Skip importing '{}' because source '{}' has no SKILL.md",
                    dir_name,
                    source.display()
                );
                continue;
            }

            // Copy into the SSOT
            let dest = ssot_dir.join(&dir_name);
            if !dest.exists() {
                Self::copy_dir_recursive(&source, &dest)?;
            }

            // Parse the metadata
            let skill_md = dest.join("SKILL.md");
            let (name, description) = Self::read_skill_name_desc(&skill_md, &dir_name);

            // Other apps save the user's selection; for Pi, exists=active must come directly from
            // the native directory.
            let mut apps = selection.apps;
            apps.pi = Self::skill_exists_in_app(&dir_name, &AppType::Pi);

            // An explicitly imported MCode link must point at the managed copy
            // so subsequent toggles and updates can verify its ownership.
            if apps.mcode {
                let projection = (|| -> Result<()> {
                    let native = Self::get_distinct_app_skills_dir(&ssot_dir, &AppType::Mcode)?
                        .join(&dir_name);
                    if Self::is_symlink(&native) && !Self::paths_alias(&native, &dest) {
                        if Self::compute_pi_deployment_hash(&native)?
                            != Self::compute_pi_deployment_hash(&dest)?
                        {
                            return Err(anyhow!(
                                "MCode Skill 与托管副本内容不同，拒绝替换链接: {dir_name}"
                            ));
                        }
                        if let Some(deployment) =
                            Self::inspect_pi_skill_destination(&native, &native, &dir_name)?
                        {
                            Self::refresh_pi_skill_destination(
                                &dest,
                                &native,
                                &dir_name,
                                &deployment,
                            )?;
                        }
                    } else {
                        Self::preflight_install_destination(&dest, &dir_name, &AppType::Mcode)?;
                    }
                    if !native.exists() {
                        Self::sync_to_app_dir(&dir_name, &AppType::Mcode)?;
                    }
                    Ok(())
                })();
                if let Err(error) = projection {
                    skipped_mcode.push(format!("{dir_name}: {error}"));
                    continue;
                }
            }

            // A ticked app does not have this Skill yet (it was discovered elsewhere): project it
            // there during import. Storing only the flag would make the UI show it as enabled
            // while the app cannot read it, until it is filled in at the next provider switch.
            // One already in the app directory is left as it is; if projection fails, the app is
            // not recorded as enabled, so that the flags in the database always equal the facts
            // on disk.
            for app in AppType::all() {
                if matches!(app, AppType::Pi | AppType::Mcode)
                    || !apps.is_enabled_for(&app)
                    || Self::skill_exists_in_app(&dir_name, &app)
                {
                    continue;
                }
                if let Err(error) = Self::sync_to_app_dir(&dir_name, &app) {
                    log::warn!("导入 Skill {dir_name} 时同步到 {app:?} 失败: {error:#}");
                    apps.set_enabled_for(&app, false);
                    not_enabled.push(format!("{dir_name} ({}): {error:#}", app.as_str()));
                }
            }

            // Extract the repository information from the lock file
            let (id, repo_owner, repo_name, repo_branch, readme_url) =
                build_repo_info_from_lock(&agents_lock, &dir_name);

            // Compute the content hash
            let ssot_skill_dir = ssot_dir.join(&dir_name);
            let content_hash = Self::compute_dir_hash(&ssot_skill_dir).ok();

            // Create the record
            let skill = InstalledSkill {
                id,
                name,
                description,
                directory: dir_name,
                repo_owner,
                repo_name,
                repo_branch,
                readme_url,
                apps,
                installed_at: chrono::Utc::now().timestamp(),
                content_hash,
                updated_at: 0,
            };

            // Save to the database
            db.save_skill(&skill)?;

            imported.push(skill);
        }

        log::info!("成功导入 {} 个 Skills", imported.len());

        let mut problems = Vec::new();
        if !skipped_mcode.is_empty() {
            problems.push(format!(
                "skipped MiniMax Code entries: {}",
                skipped_mcode.join("; ")
            ));
        }
        if !not_enabled.is_empty() {
            problems.push(format!("could not enable: {}", not_enabled.join("; ")));
        }

        if problems.is_empty() {
            Ok(imported)
        } else {
            Err(anyhow!(
                "Imported {} Skills; {}",
                imported.len(),
                problems.join("; ")
            ))
        }
    }

    // ========== File sync methods ==========

    /// Create a symbolic link (cross-platform)
    ///
    /// - Unix: uses std::os::unix::fs::symlink
    /// - Windows: uses std::os::windows::fs::symlink_dir
    #[cfg(unix)]
    fn create_symlink(src: &Path, dest: &Path) -> Result<()> {
        std::os::unix::fs::symlink(src, dest)
            .with_context(|| format!("创建符号链接失败: {} -> {}", src.display(), dest.display()))
    }

    #[cfg(windows)]
    fn create_symlink(src: &Path, dest: &Path) -> Result<()> {
        std::os::windows::fs::symlink_dir(src, dest)
            .with_context(|| format!("创建符号链接失败: {} -> {}", src.display(), dest.display()))
    }

    /// Check whether a path is a symbolic link
    fn is_symlink(path: &Path) -> bool {
        path.symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    }

    fn skill_exists_in_app(directory: &str, app: &AppType) -> bool {
        let Ok(directory) = Self::require_valid_directory(directory) else {
            return false;
        };
        let Ok(app_dir) = Self::get_app_skills_dir(app) else {
            return false;
        };
        app_dir.join(directory).is_dir()
    }

    fn preflight_install_destination(source: &Path, directory: &str, app: &AppType) -> Result<()> {
        let ssot_dir = Self::get_ssot_dir()?;
        let app_dir = Self::get_distinct_app_skills_dir(&ssot_dir, app)?;
        if !matches!(app, AppType::Pi | AppType::Mcode) {
            return Ok(());
        }
        let destination = app_dir.join(directory);
        if destination.exists() || Self::is_symlink(&destination) {
            Self::ensure_pi_skill_destination_matches(source, &destination, directory)?;
        }
        Ok(())
    }

    fn persist_and_sync_new_skill(
        db: &Arc<Database>,
        skill: &InstalledSkill,
        app: &AppType,
    ) -> Result<()> {
        let source = Self::get_ssot_dir()?.join(&skill.directory);
        Self::preflight_install_destination(&source, &skill.directory, app)?;
        db.save_skill(skill)?;
        if let Err(error) = Self::sync_to_app_dir(&skill.directory, app) {
            if let Err(rollback_error) = db.delete_skill(&skill.id) {
                log::error!(
                    "Failed to roll back Skill {} after sync error: {rollback_error}",
                    skill.id
                );
            }
            return Err(error);
        }
        Ok(())
    }

    fn ensure_pi_skill_destination_matches(
        source: &Path,
        destination: &Path,
        directory: &str,
    ) -> Result<()> {
        Self::inspect_pi_skill_destination(source, destination, directory).map(|_| ())
    }

    fn inspect_pi_skill_destination(
        source: &Path,
        destination: &Path,
        directory: &str,
    ) -> Result<Option<PiSkillDeployment>> {
        if !destination.exists() && !Self::is_symlink(destination) {
            return Ok(None);
        }

        if Self::is_symlink(destination) {
            let target = fs::read_link(destination)?;
            let resolved = if target.is_absolute() {
                target
            } else {
                destination
                    .parent()
                    .map(|parent| parent.join(&target))
                    .unwrap_or(target)
            };
            if matches!(
                (resolved.canonicalize(), source.canonicalize()),
                (Ok(resolved), Ok(source)) if resolved == source
            ) {
                return Ok(Some(PiSkillDeployment::Symlink {
                    expected_target: resolved,
                }));
            }
        } else if destination.is_dir() {
            if let (Ok(destination_hash), Ok(source_hash)) = (
                Self::compute_pi_deployment_hash(destination),
                Self::compute_pi_deployment_hash(source),
            ) {
                if destination_hash == source_hash {
                    return Ok(Some(PiSkillDeployment::Copy {
                        expected_hash: destination_hash,
                    }));
                }
            }
        }

        Err(anyhow!(
            "Pi 中已存在同名但内容不同的 Skill，拒绝覆盖或删除: {directory}"
        ))
    }

    fn remove_verified_pi_destination(
        source: &Path,
        destination: &Path,
        directory: &str,
    ) -> Result<()> {
        match Self::inspect_pi_skill_destination(source, destination, directory)? {
            Some(_) => Self::remove_path(destination),
            None => Ok(()),
        }
    }

    fn refresh_pi_skill_destination(
        source: &Path,
        destination: &Path,
        directory: &str,
        deployment: &PiSkillDeployment,
    ) -> Result<()> {
        Self::validate_sync_source_dir(source, directory)?;

        match deployment {
            PiSkillDeployment::Symlink { expected_target } => {
                if !Self::is_symlink(destination) {
                    return Err(anyhow!(
                        "Pi 中的 Skill 已在操作期间发生变化，拒绝覆盖: {directory}"
                    ));
                }
                let target = fs::read_link(destination)?;
                let resolved = if target.is_absolute() {
                    target
                } else {
                    destination
                        .parent()
                        .map(|parent| parent.join(&target))
                        .unwrap_or(target)
                };
                if &resolved != expected_target {
                    return Err(anyhow!(
                        "Pi 中的 Skill 已在操作期间发生变化，拒绝覆盖: {directory}"
                    ));
                }
                Self::remove_path(destination)?;
                Self::create_symlink(source, destination)?;
            }
            PiSkillDeployment::Copy { expected_hash } => {
                if Self::is_symlink(destination)
                    || !destination.is_dir()
                    || !matches!(
                        Self::compute_pi_deployment_hash(destination),
                        Ok(current_hash) if &current_hash == expected_hash
                    )
                {
                    return Err(anyhow!(
                        "Pi 中的 Skill 已在操作期间发生变化，拒绝覆盖: {directory}"
                    ));
                }
                Self::replace_dest_with_copy(source, destination, directory)?;
            }
        }

        Ok(())
    }

    /// Get the configured sync method
    fn get_sync_method() -> SyncMethod {
        crate::settings::get_skill_sync_method()
    }

    /// Sync a Skill to an app directory (using symlink or copy)
    ///
    /// Chooses the best sync method by configuration and platform:
    /// - Auto: try symlink first, fall back to copy on failure
    /// - Symlink: use symlink only
    /// - Copy: use file copy only
    pub fn sync_to_app_dir(directory: &str, app: &AppType) -> Result<()> {
        if matches!(app, AppType::ClaudeDesktop) {
            return Ok(());
        }

        // directory may come from a polluted DB row (e.g. a remote snapshot from a sync import),
        // so it must be validated before join.
        let directory = Self::require_valid_directory(directory)?;

        let ssot_dir = Self::get_ssot_dir()?;
        let source = ssot_dir.join(&directory);

        Self::validate_sync_source_dir(&source, &directory)?;

        let app_dir = Self::get_distinct_app_skills_dir(&ssot_dir, app)?;
        fs::create_dir_all(&app_dir)?;

        let dest = app_dir.join(&directory);

        if matches!(app, AppType::Pi | AppType::Mcode) && (dest.exists() || Self::is_symlink(&dest))
        {
            Self::ensure_pi_skill_destination_matches(&source, &dest, &directory)?;
        }

        let sync_method = Self::get_sync_method();
        // WSL targets reject directory symlinks outright (ERROR_ACCESS_DENIED),
        // so Auto skips the doomed symlink attempt and goes straight to copy.
        let sync_method =
            if matches!(sync_method, SyncMethod::Auto) && crate::config::is_wsl_path(&dest) {
                SyncMethod::Copy
            } else {
                sync_method
            };

        match sync_method {
            SyncMethod::Auto => {
                if dest.exists() && !Self::is_symlink(&dest) {
                    Self::replace_dest_with_copy(&source, &dest, &directory)?;
                    log::debug!("Skill {directory} 已通过复制同步到 {app:?}");
                    return Ok(());
                }

                if Self::is_symlink(&dest) {
                    Self::remove_path(&dest)?;
                }

                // Try symlink first
                match Self::create_symlink(&source, &dest) {
                    Ok(()) => {
                        log::debug!("Skill {directory} 已通过 symlink 同步到 {app:?}");
                        return Ok(());
                    }
                    Err(err) => {
                        log::warn!(
                            "Symlink 创建失败，将回退到文件复制: {} -> {}. 错误: {err:#}",
                            source.display(),
                            dest.display()
                        );
                    }
                }
                // Fall back to copy
                Self::replace_dest_with_copy(&source, &dest, &directory)?;
                log::debug!("Skill {directory} 已通过复制同步到 {app:?}");
            }
            SyncMethod::Symlink => {
                if dest.exists() || Self::is_symlink(&dest) {
                    Self::remove_path(&dest)?;
                }
                Self::create_symlink(&source, &dest)?;
                log::debug!("Skill {directory} 已通过 symlink 同步到 {app:?}");
            }
            SyncMethod::Copy => {
                Self::replace_dest_with_copy(&source, &dest, &directory)?;
                log::debug!("Skill {directory} 已通过复制同步到 {app:?}");
            }
        }

        Ok(())
    }

    /// Copy a Skill to an app directory (kept for backward compatibility)
    #[deprecated(note = "请使用 sync_to_app_dir() 代替")]
    pub fn copy_to_app(directory: &str, app: &AppType) -> Result<()> {
        Self::sync_to_app_dir(directory, app)
    }

    /// Delete a path (supports symlinks and real directories)
    fn remove_path(path: &Path) -> Result<()> {
        if Self::is_symlink(path) {
            // Symbolic link: delete only the link itself, without affecting the source files
            #[cfg(unix)]
            fs::remove_file(path)?;
            #[cfg(windows)]
            fs::remove_dir(path)?; // A directory symlink on Windows needs remove_dir
        } else if path.is_dir() {
            // Real directory: delete recursively
            fs::remove_dir_all(path)?;
        } else if path.exists() {
            // Regular file
            fs::remove_file(path)?;
        }
        Ok(())
    }

    fn validate_sync_source_dir(source: &Path, directory: &str) -> Result<()> {
        if !source.is_dir() {
            return Err(anyhow!("Skill 不存在于 SSOT: {directory}"));
        }

        let manifest = source.join("SKILL.md");
        if !manifest.is_file() {
            return Err(anyhow!(
                "Skill 源目录缺少 SKILL.md，拒绝同步以避免覆盖目标目录: {}",
                source.display()
            ));
        }

        Ok(())
    }

    fn replace_dest_with_copy(source: &Path, dest: &Path, directory: &str) -> Result<()> {
        Self::validate_sync_source_dir(source, directory)?;

        let parent = dest
            .parent()
            .ok_or_else(|| anyhow!("Invalid skill destination: {}", dest.display()))?;
        fs::create_dir_all(parent)?;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp_name = Self::sanitize_backup_segment(directory);
        let tmp = parent.join(format!(".{tmp_name}.tmp-{}-{nonce}", std::process::id()));

        if tmp.exists() || Self::is_symlink(&tmp) {
            Self::remove_path(&tmp)?;
        }

        let copy_result = Self::copy_dir_recursive(source, &tmp);
        if let Err(err) = copy_result {
            let _ = Self::remove_path(&tmp);
            return Err(err);
        }

        if dest.exists() || Self::is_symlink(dest) {
            Self::remove_path(dest)?;
        }

        fs::rename(&tmp, dest).with_context(|| {
            let _ = Self::remove_path(&tmp);
            format!(
                "替换 Skill 目录失败: {} -> {}",
                tmp.display(),
                dest.display()
            )
        })?;

        Ok(())
    }

    /// Check whether a path is a symbolic link pointing into the SSOT directory.
    fn is_symlink_to_ssot(path: &Path, ssot_dir: &Path) -> bool {
        if !Self::is_symlink(path) {
            return false;
        }

        let Ok(target) = fs::read_link(path) else {
            return false;
        };

        if target.is_absolute() && target.starts_with(ssot_dir) {
            return true;
        }

        let resolved = path
            .parent()
            .map(|parent| parent.join(&target))
            .unwrap_or(target.clone());

        let canonical_ssot = ssot_dir
            .canonicalize()
            .unwrap_or_else(|_| ssot_dir.to_path_buf());
        let canonical_target = resolved.canonicalize().unwrap_or(resolved);

        canonical_target.starts_with(&canonical_ssot)
    }

    /// Delete a Skill from an app directory (supports symlinks and real directories)
    pub fn remove_from_app(directory: &str, app: &AppType) -> Result<()> {
        Self::remove_from_app_preserving(directory, app, None)
    }

    fn remove_from_app_preserving(
        directory: &str,
        app: &AppType,
        preserved_path: Option<&Path>,
    ) -> Result<()> {
        if matches!(app, AppType::ClaudeDesktop) {
            return Ok(());
        }

        // directory may come from a polluted DB row (e.g. a remote snapshot from a sync import);
        // what runs here is a deletion, so it must be validated before join to prevent deleting
        // arbitrary directories.
        let directory = Self::require_valid_directory(directory)?;

        let ssot_dir = Self::get_ssot_dir()?;
        let app_dir = Self::get_distinct_app_skills_dir(&ssot_dir, app)?;
        let skill_path = app_dir.join(&directory);

        if preserved_path.is_some_and(|path| Self::paths_overlap(&skill_path, path)) {
            log::debug!("Skill {directory} 的 {app:?} 路径与保留的 Pi 副本相同，跳过删除");
            return Ok(());
        }

        if skill_path.exists() || Self::is_symlink(&skill_path) {
            if matches!(app, AppType::Pi | AppType::Mcode) {
                let source = ssot_dir.join(&directory);
                Self::ensure_pi_skill_destination_matches(&source, &skill_path, &directory)?;
            }
            Self::remove_path(&skill_path)?;
            log::debug!("Skill {directory} 已从 {app:?} 删除");
        }

        Ok(())
    }

    /// Sync all enabled Skills to the specified app
    pub fn sync_to_app(db: &Arc<Database>, app: &AppType) -> Result<()> {
        let _state_guard = skill_state_read_guard();
        Self::sync_to_app_unlocked(db, app).map(|_| ())
    }

    /// Apps whose Skills are not projected by `sync_to_app`: Claude Desktop and OpenClaw do not
    /// support Skills, and Pi has no database column and computes it from whether the directory
    /// exists. The skills directories of these apps are not managed by MultiClaude, and syncing
    /// must not touch a single byte of them; otherwise a real directory in OpenClaw's own
    /// `~/.openclaw/skills` with the same name as a managed Skill would be deleted as a
    /// "turned-off projection".
    fn is_sync_managed_app(app: &AppType) -> bool {
        !matches!(
            app,
            AppType::ClaudeDesktop | AppType::OpenClaw | AppType::Pi
        )
    }

    /// 「立即重新同步」 (Resync now): re-project Skills to each app directory according to the toggles in
    /// the database and the current sync method, and report the result per app (Claude Desktop,
    /// OpenClaw and Pi are not synced here and are not in the result).
    pub fn resync_all_apps(db: &Arc<Database>) -> Vec<SkillAppSyncOutcome> {
        let _state_guard = skill_state_read_guard();
        AppType::all()
            .filter(Self::is_sync_managed_app)
            .map(|app| {
                let (error, failed_skills) = match Self::sync_to_app_unlocked(db, &app) {
                    Ok(failed) => (None, failed),
                    Err(err) => {
                        log::warn!("重新同步 Skill 到 {app:?} 失败: {err:#}");
                        (Some(format!("{err:#}")), Vec::new())
                    }
                };
                SkillAppSyncOutcome {
                    app: app.as_str().to_string(),
                    ok: error.is_none() && failed_skills.is_empty(),
                    error,
                    failed_skills,
                }
            })
            .collect()
    }

    /// Caller must hold either the Skills state read or write guard.
    /// Returns the Skills that failed to sync and were skipped (returns Err when the whole app
    /// fails).
    fn sync_to_app_unlocked(db: &Arc<Database>, app: &AppType) -> Result<Vec<SkillSyncFailure>> {
        let mut failed = Vec::new();
        if !Self::is_sync_managed_app(app) {
            return Ok(failed);
        }

        let skills = db.get_all_installed_skills()?;
        let ssot_dir = Self::get_ssot_dir()?;
        let app_dir = Self::get_distinct_app_skills_dir(&ssot_dir, app)?;

        let indexed_skills: HashMap<String, &InstalledSkill> = skills
            .values()
            .map(|skill| (skill.directory.to_lowercase(), skill))
            .collect();

        // Unselected MCode directories may have been installed outside MultiClaude.
        // Explicit disable/uninstall handles removal of managed deployments.
        if app_dir.exists() && !matches!(app, AppType::Mcode) {
            for entry in fs::read_dir(&app_dir)? {
                let entry = entry?;
                let path = entry.path();
                let dir_name = entry.file_name().to_string_lossy().to_string();

                if dir_name.starts_with('.') {
                    continue;
                }

                if let Some(skill) = indexed_skills.get(&dir_name.to_lowercase()) {
                    if !skill.apps.is_enabled_for(app) {
                        Self::remove_path(&path)?;
                    }
                    continue;
                }

                if Self::is_symlink_to_ssot(&path, &ssot_dir) {
                    Self::remove_path(&path)?;
                }
            }
        }

        for skill in skills.values() {
            if skill.apps.is_enabled_for(app) {
                // Tolerate errors item by item instead of propagating with `?`: this function is
                // called when switching providers, and one dirty directory (an existing one
                // starting with a dot, or a row loaded by a sync import) must not break the skill
                // sync of the whole app.
                if let Err(err) = Self::sync_to_app_dir(&skill.directory, app) {
                    log::warn!(
                        "同步 skill {} 到 {app:?} 失败，跳过该条: {err}",
                        skill.directory
                    );
                    failed.push(SkillSyncFailure {
                        directory: skill.directory.clone(),
                        error: format!("{err:#}"),
                    });
                }
            }
        }

        Ok(failed)
    }

    // ========== Discovery (original logic kept) ==========

    /// List all discoverable skills (fetched from the repositories)
    pub async fn discover_available(
        &self,
        repos: Vec<SkillRepo>,
    ) -> Result<Vec<DiscoverableSkill>> {
        Ok(self.discover_available_report(repos).await?.skills)
    }

    /// Discover installable Skills, and report per repository the repositories that could not be
    /// read (disabled repositories are neither read nor reported).
    pub async fn discover_available_report(
        &self,
        repos: Vec<SkillRepo>,
    ) -> Result<SkillDiscoveryResult> {
        let mut skills = Vec::new();
        let mut failures = Vec::new();

        // Use only enabled repositories
        let enabled_repos: Vec<SkillRepo> = repos.into_iter().filter(|repo| repo.enabled).collect();

        let fetch_tasks = enabled_repos
            .iter()
            .map(|repo| self.fetch_repo_skills(repo));

        let results: Vec<Result<Vec<DiscoverableSkill>>> =
            futures::future::join_all(fetch_tasks).await;

        for (repo, result) in enabled_repos.into_iter().zip(results) {
            match result {
                Ok(repo_skills) => skills.extend(repo_skills),
                Err(e) => {
                    log::warn!("获取仓库 {}/{} 技能失败: {}", repo.owner, repo.name, e);
                    failures.push(Self::repo_failure(&repo, e.to_string()));
                }
            }
        }

        // Deduplicate and sort
        Self::deduplicate_discoverable_skills(&mut skills);
        skills.sort_by_key(|skill| skill.name.to_lowercase());

        Ok(SkillDiscoveryResult { skills, failures })
    }

    /// List all skills (compatible with the old API)
    pub async fn list_skills(
        &self,
        repos: Vec<SkillRepo>,
        db: &Arc<Database>,
    ) -> Result<Vec<Skill>> {
        // Get the discoverable skills
        let discoverable = self.discover_available(repos).await?;

        // Get the installed skills
        let installed = db.get_all_installed_skills()?;
        let installed_dirs: HashSet<String> =
            installed.values().map(|s| s.directory.clone()).collect();

        // Convert to the Skill format
        let mut skills: Vec<Skill> = discoverable
            .into_iter()
            .map(|d| {
                let install_name = Path::new(&d.directory)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| d.directory.clone());

                Skill {
                    key: d.key,
                    name: d.name,
                    description: d.description,
                    directory: d.directory,
                    readme_url: d.readme_url,
                    installed: installed_dirs.contains(&install_name),
                    repo_owner: Some(d.repo_owner),
                    repo_name: Some(d.repo_name),
                    repo_branch: Some(d.repo_branch),
                }
            })
            .collect();

        // Add skills that are installed locally but not in any repository
        for skill in installed.values() {
            let already_in_list = skills.iter().any(|s| {
                let s_install_name = Path::new(&s.directory)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| s.directory.clone());
                s_install_name == skill.directory
            });

            if !already_in_list {
                skills.push(Skill {
                    key: skill.id.clone(),
                    name: skill.name.clone(),
                    description: skill.description.clone().unwrap_or_default(),
                    directory: skill.directory.clone(),
                    readme_url: skill.readme_url.clone(),
                    installed: true,
                    repo_owner: skill.repo_owner.clone(),
                    repo_name: skill.repo_name.clone(),
                    repo_branch: skill.repo_branch.clone(),
                });
            }
        }

        skills.sort_by_key(|skill| skill.name.to_lowercase());

        Ok(skills)
    }

    /// Get the skill list from a repository
    async fn fetch_repo_skills(&self, repo: &SkillRepo) -> Result<Vec<DiscoverableSkill>> {
        let (temp_guard, resolved_branch) =
            timeout(std::time::Duration::from_secs(60), self.download_repo(repo))
                .await
                .map_err(|_| anyhow!(Self::download_timeout_error(repo)))??;

        let mut skills = Vec::new();
        let scan_dir = temp_guard.path();
        let mut resolved_repo = repo.clone();
        resolved_repo.branch = resolved_branch;
        self.scan_dir_recursive(scan_dir, scan_dir, &resolved_repo, &mut skills)?;

        Ok(skills)
    }

    /// Recursively scan the directory looking for SKILL.md
    fn scan_dir_recursive(
        &self,
        current_dir: &Path,
        base_dir: &Path,
        repo: &SkillRepo,
        skills: &mut Vec<DiscoverableSkill>,
    ) -> Result<()> {
        let skill_md = current_dir.join("SKILL.md");

        if skill_md.exists() {
            let directory = if current_dir == base_dir {
                repo.name.clone()
            } else {
                current_dir
                    .strip_prefix(base_dir)
                    .unwrap_or(current_dir)
                    .to_string_lossy()
                    .replace('\\', "/")
            };

            let doc_path = skill_md
                .strip_prefix(base_dir)
                .unwrap_or(skill_md.as_path())
                .to_string_lossy()
                .replace('\\', "/");

            if let Ok(skill) =
                self.build_skill_from_metadata(&skill_md, &directory, &doc_path, repo)
            {
                skills.push(skill);
            }

            return Ok(());
        }

        for entry in fs::read_dir(current_dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_dir() {
                self.scan_dir_recursive(&path, base_dir, repo, skills)?;
            }
        }

        Ok(())
    }

    /// Build a skill object from SKILL.md
    fn build_skill_from_metadata(
        &self,
        skill_md: &Path,
        directory: &str,
        doc_path: &str,
        repo: &SkillRepo,
    ) -> Result<DiscoverableSkill> {
        let meta = self.parse_skill_metadata(skill_md)?;

        Ok(DiscoverableSkill {
            key: format!("{}/{}:{}", repo.owner, repo.name, directory),
            name: meta.name.unwrap_or_else(|| directory.to_string()),
            description: meta.description.unwrap_or_default(),
            directory: directory.to_string(),
            readme_url: Self::build_skill_doc_url(&repo.owner, &repo.name, &repo.branch, doc_path),
            repo_owner: repo.owner.clone(),
            repo_name: repo.name.clone(),
            repo_branch: repo.branch.clone(),
        })
    }

    /// Parse the skill metadata
    fn parse_skill_metadata(&self, path: &Path) -> Result<SkillMetadata> {
        Self::parse_skill_metadata_static(path)
    }

    /// Static method: parse the skill metadata
    fn parse_skill_metadata_static(path: &Path) -> Result<SkillMetadata> {
        let content = fs::read_to_string(path)?;
        let content = content.trim_start_matches('\u{feff}');

        let parts: Vec<&str> = content.splitn(3, "---").collect();
        if parts.len() < 3 {
            return Ok(SkillMetadata {
                name: None,
                description: None,
            });
        }

        let front_matter = parts[1].trim();
        let meta: SkillMetadata = serde_yaml::from_str(front_matter).unwrap_or(SkillMetadata {
            name: None,
            description: None,
        });

        Ok(meta)
    }

    /// Read the name and description from SKILL.md, falling back to the directory name if it does
    /// not exist
    fn read_skill_name_desc(skill_md: &Path, fallback_name: &str) -> (String, Option<String>) {
        if skill_md.exists() {
            match Self::parse_skill_metadata_static(skill_md) {
                Ok(meta) => (
                    meta.name.unwrap_or_else(|| fallback_name.to_string()),
                    meta.description,
                ),
                Err(_) => (fallback_name.to_string(), None),
            }
        } else {
            (fallback_name.to_string(), None)
        }
    }

    /// Validate and normalize a skill source path (multi-level directories allowed), rejecting
    /// path traversal and absolute paths
    fn sanitize_skill_source_path(raw: &str) -> Option<PathBuf> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }

        let mut normalized = PathBuf::new();
        let mut has_component = false;

        for component in Path::new(trimmed).components() {
            match component {
                Component::Normal(name) => {
                    let segment = name.to_string_lossy().trim().to_string();
                    if segment.is_empty() || segment == "." || segment == ".." {
                        return None;
                    }
                    normalized.push(segment);
                    has_component = true;
                }
                Component::CurDir
                | Component::ParentDir
                | Component::RootDir
                | Component::Prefix(_) => {
                    return None;
                }
            }
        }

        has_component.then_some(normalized)
    }

    /// Validate and normalize the install directory name (the final on-disk directory name, a
    /// single segment only)
    fn sanitize_install_name(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }

        // Reject both separators explicitly instead of relying on the platform semantics of
        // components(): `\` is not a separator on Linux/macOS and would be let through as a valid
        // single-segment name, but the same value synced/restored to Windows becomes a nested
        // path.
        if trimmed.contains('/') || trimmed.contains('\\') {
            return None;
        }

        let path = Path::new(trimmed);
        let mut components = path.components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(name)), None) => {
                let normalized = name.to_string_lossy().trim().to_string();
                if normalized.is_empty()
                    || normalized == "."
                    || normalized == ".."
                    || normalized.starts_with('.')
                {
                    None
                } else {
                    Some(normalized)
                }
            }
            _ => None,
        }
    }

    /// Validate a directory field coming from external sources such as DB rows / backup meta.json.
    ///
    /// By construction the stored value should be a single-segment install name (see
    /// sanitize_install_name), but two entry points bypass install-time validation: remote
    /// snapshots from a sync import loaded straight into the database (raw SQL), and meta.json
    /// from manual placement / untrusted backups. Every place that joins it into a file system
    /// path (especially deletions such as remove_dir_all) must pass this check first to reject
    /// path traversal.
    ///
    /// It only validates and does not normalize: `sanitize_install_name` calls `trim()`, and if
    /// its return value replaced the original, a directory name on disk that really has spaces
    /// could never be joined again. So the normalized result is required to be
    /// character-for-character identical to the original, otherwise it is considered invalid.
    fn require_valid_directory(directory: &str) -> Result<String> {
        match Self::sanitize_install_name(directory) {
            Some(normalized) if normalized == directory => Ok(normalized),
            _ => Err(anyhow!(
                "Invalid skill directory (possible path traversal): {directory:?}"
            )),
        }
    }

    /// GitHub account name (user / org login).
    ///
    /// Only ASCII letters, digits and `-` are allowed. This is stricter than GitHub's own rules,
    /// but this field is concatenated into the download URL, and any `/`, `.`, `%` or `\` could
    /// rewrite where the request lands (see validate_repo_ref).
    fn is_valid_github_owner(owner: &str) -> bool {
        !owner.is_empty()
            && owner.len() <= 39
            && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    }

    /// GitHub repository name. `.` `-` `_` are allowed, but the whole name must not be `.` or
    /// `..`.
    fn is_valid_github_repo_name(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 100
            && name != "."
            && name != ".."
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    }

    /// git branch name.
    ///
    /// Branch names may legitimately contain `/` (`feature/x`), so the separator cannot be banned
    /// outright: allowlist segment by segment. Checking `!starts_with('.')` per segment is more
    /// robust than `contains("..")` on the whole: it also blocks variants such as `a/./b` and
    /// `a/.../b`. On top of the `git check-ref-format` rules, `#` and `%` are also banned: the
    /// former turns the rest of the URL into a fragment, and the latter can bypass the character
    /// check through percent encoding.
    fn is_valid_git_branch(branch: &str) -> bool {
        // The empty string and "HEAD" are both sentinels of `download_repo`, meaning "use the
        // repository's default branch": the branch candidate list skips both alike and tries main
        // / master instead, so they are **never concatenated into the URL** and have no attack
        // surface to validate. The empty string must be let through: existing `skill_repos` rows
        // may have an empty branch (the column default at table creation is 'main', but empty
        // strings are not forbidden), and the two `repo.branch || "main"` uses in the frontend
        // are written on exactly this premise. Treating it as invalid would make those
        // repositories report INVALID_REPO_REF on the first line of download_repo, and the skills
        // panel could not list them at all.
        if branch.is_empty() || branch.eq_ignore_ascii_case("HEAD") {
            return true;
        }
        if branch.len() > 255 {
            return false;
        }
        if branch.starts_with('/') || branch.ends_with('/') || branch.contains("//") {
            return false;
        }
        if branch.contains("@{") {
            return false;
        }
        // The range of `is_ascii_control()` is U+0000..=U+001F **plus** U+007F DELETE, so DEL
        // does not need to be named separately.
        if branch
            .chars()
            .any(|c| c.is_ascii_control() || " ~^:?*[\\#%".contains(c))
        {
            return false;
        }
        branch.split('/').all(|segment| {
            !segment.is_empty()
                && !segment.starts_with('.')
                && !segment.ends_with('.')
                && !segment.ends_with(".lock")
        })
    }

    /// Validate a set of repository coordinates, used everywhere they are concatenated into a
    /// github.com URL.
    ///
    /// Motivation: `download_repo` formats owner/name/branch directly into
    /// `https://github.com/{owner}/{name}/archive/refs/heads/{branch}.zip`, and URL parsing
    /// collapses dot segments: when branch is written as `../../../releases/download/v1/evil`, the
    /// request lands on a **release asset** of the repository, that is, arbitrary bytes an
    /// attacker can upload. Once the archive content is controllable, the extraction path
    /// validation is the only line of defense, so this layer must be sealed.
    pub(crate) fn validate_repo_ref(owner: &str, name: &str, branch: &str) -> Result<()> {
        if !Self::is_valid_github_owner(owner) || !Self::is_valid_github_repo_name(name) {
            return Err(anyhow!(format_skill_error(
                "INVALID_REPO_REF",
                &[("owner", owner), ("name", name)],
                Some("checkRepoUrl"),
            )));
        }
        if !Self::is_valid_git_branch(branch) {
            return Err(anyhow!(format_skill_error(
                "INVALID_REPO_REF",
                &[("owner", owner), ("name", name), ("branch", branch)],
                Some("checkRepoUrl"),
            )));
        }
        Ok(())
    }

    /// Exit assertion: after the URL is built, confirm once more that it really points to the
    /// expected github.com path.
    ///
    /// This is defense in depth: even if the character set validation above misses some variant in
    /// the future (percent encoding, new separator semantics, etc.), requests whose destination
    /// was rewritten are still stopped here.
    fn assert_github_archive_url(url: &str, owner: &str, name: &str) -> Result<()> {
        let parsed = url::Url::parse(url).map_err(|e| anyhow!("Invalid archive URL: {e}"))?;
        let expected_prefix = format!("/{owner}/{name}/archive/refs/heads/");
        if parsed.scheme() != "https"
            || parsed.host_str() != Some("github.com")
            || !parsed.path().starts_with(&expected_prefix)
        {
            return Err(anyhow!(format_skill_error(
                "INVALID_REPO_REF",
                &[("owner", owner), ("name", name)],
                Some("checkRepoUrl"),
            )));
        }
        Ok(())
    }

    /// Find a subdirectory in the directory tree whose name matches and which contains SKILL.md
    ///
    /// Used as the skills.sh install fallback: the API only returns the skillId (e.g.
    /// "find-skills"), but the actual files may be in a subdirectory of the repository (e.g.
    /// "skills/find-skills").
    fn find_skill_dir_by_name(root: &Path, target_name: &str) -> Option<PathBuf> {
        fn walk(dir: &Path, target: &str, depth: usize) -> Option<PathBuf> {
            if depth > 3 {
                return None;
            }
            let entries = fs::read_dir(dir).ok()?;
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with('.') {
                    continue;
                }
                if name_str.eq_ignore_ascii_case(target) && path.join("SKILL.md").exists() {
                    return Some(path);
                }
                if let Some(found) = walk(&path, target, depth + 1) {
                    return Some(found);
                }
            }
            None
        }
        walk(root, target_name, 0)
    }

    /// Locate an installed skill in the repository scan results: the saved source path comes
    /// first, then the directory name, and the metadata name only as a fallback when unique.
    fn find_remote_skill_for_install<'a>(
        remote_skills: &'a [DiscoverableSkill],
        install_name: &str,
        stored_readme_url: Option<&str>,
    ) -> Option<&'a DiscoverableSkill> {
        let stored_doc_path = stored_readme_url.and_then(Self::extract_doc_path_from_url);
        stored_doc_path
            .as_deref()
            .and_then(|doc_path| {
                remote_skills.iter().find(|skill| {
                    skill
                        .readme_url
                        .as_deref()
                        .and_then(Self::extract_doc_path_from_url)
                        .as_deref()
                        == Some(doc_path)
                })
            })
            .or_else(|| {
                remote_skills.iter().find(|skill| {
                    skill
                        .directory
                        .rsplit('/')
                        .next()
                        .unwrap_or(&skill.directory)
                        .eq_ignore_ascii_case(install_name)
                })
            })
            .or_else(|| {
                let mut matches = remote_skills
                    .iter()
                    .filter(|skill| skill.name.trim().eq_ignore_ascii_case(install_name));
                let found = matches.next()?;
                matches.next().is_none().then_some(found)
            })
    }

    /// Resolve the directory information of a discoverable skill again into the real source
    /// directory in the extracted tree.
    ///
    /// **Core principle: the returned directory always contains `SKILL.md`** (SKILL.md is the
    ///  anchor). Resolution order:
    /// 1. A direct relative path hit (such as `skills/foo`), verified to contain `SKILL.md`: an
    ///    explicit path comes first;
    /// 2. Search recursively by install name for a directory whose name matches **and** which
    ///    contains `SKILL.md`;
    /// 3. Look for a unique match by the metadata name in `SKILL.md`;
    /// 4. Fallback: the repository root itself contains `SKILL.md`.
    fn resolve_skill_source_dir(root: &Path, raw_directory: &str) -> Option<PathBuf> {
        let source_rel = Self::sanitize_skill_source_path(raw_directory)?;
        let install_name = source_rel
            .file_name()
            .map(|n| n.to_string_lossy().to_string())?;

        // 1. Direct relative path hit (an explicit path comes first): SKILL.md must be verified,
        //    otherwise an empty shell directory of the same name (such as the plugin package
        //    directory ast-grep/ at the root of ast-grep/agent-skill) would be mistaken for the
        //    source directory.
        let direct = root.join(&source_rel);
        if direct.is_dir() && direct.join("SKILL.md").is_file() {
            return Some(direct);
        }

        // 2. Search recursively by name (find_skill_dir_by_name already verifies SKILL.md)
        if let Some(found) = Self::find_skill_dir_by_name(root, &install_name) {
            log::info!(
                "Skill directory '{}' not found at direct path, using fallback: {}",
                install_name,
                found.display()
            );
            return Some(found);
        }

        // 3. The skillId of skills.sh may differ from the directory name; accept only a unique
        //    metadata match, to avoid skills of the same name being installed at random depending
        //    on the file system traversal order.
        if let Ok(skill_dirs) = Self::scan_skills_in_dir(root) {
            let mut metadata_matches = skill_dirs.into_iter().filter(|path| {
                Self::parse_skill_metadata_static(&path.join("SKILL.md"))
                    .ok()
                    .and_then(|metadata| metadata.name)
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(install_name.as_str()))
            });
            if let Some(found) = metadata_matches.next() {
                if metadata_matches.next().is_some() {
                    log::warn!(
                        "Multiple skill directories declare metadata name '{}'; refusing ambiguous install",
                        install_name
                    );
                    return None;
                }
                log::info!(
                    "Skill directory '{}' resolved from SKILL.md metadata: {}",
                    install_name,
                    found.display()
                );
                return Some(found);
            }
        }

        // 4. Fallback: the repository root itself is a skill
        if root.join("SKILL.md").is_file() {
            log::info!(
                "Skill directory '{}' not found, but SKILL.md exists at root, using repo root",
                install_name,
            );
            return Some(root.to_path_buf());
        }

        None
    }

    /// Derive the in-repository relative documentation path of SKILL.md (forward slashes) from the
    /// actually resolved source directory. Both arguments should be canonicalized paths (the
    /// install flow has already done the containment check).
    fn doc_path_for_source(repo_root: &Path, source: &Path) -> Option<String> {
        let rel = source.strip_prefix(repo_root).ok()?;
        let mut parts: Vec<String> = rel
            .components()
            .filter_map(|component| match component {
                std::path::Component::Normal(part) => Some(part.to_string_lossy().to_string()),
                _ => None,
            })
            .collect();
        parts.push("SKILL.md".to_string());
        Some(parts.join("/"))
    }

    /// Choose the in-repository documentation path used by readme_url: the actually resolved
    /// source directory comes first, then the path saved in the old readme_url, and only last
    /// concatenation from directory. The `directory` of skills.sh is only the skillId (the leaf
    /// directory name), and concatenating it directly loses the path for nested directories,
    /// giving a 404 documentation link (#6111), so the real source directory must have the highest
    /// priority.
    fn choose_doc_path(
        resolved_source_doc_path: Option<String>,
        readme_url: Option<&str>,
        directory: &str,
    ) -> String {
        if let Some(path) = resolved_source_doc_path {
            return path;
        }
        if let Some(path) = readme_url.and_then(Self::extract_doc_path_from_url) {
            if path.ends_with("/SKILL.md") || path == "SKILL.md" {
                return path;
            }
            return format!("{}/SKILL.md", path.trim_end_matches('/'));
        }
        format!("{}/SKILL.md", directory.trim_end_matches('/'))
    }

    /// Deduplicate the skill list (based on the full key, so skills of the same name from
    /// different repositories are shown separately)
    fn deduplicate_discoverable_skills(skills: &mut Vec<DiscoverableSkill>) {
        let mut seen = HashMap::new();
        skills.retain(|skill| {
            // Use the full key (owner/repo:directory) as the unique identifier
            // This way skills of the same name from different repositories are shown separately
            let unique_key = skill.key.to_lowercase();
            if let std::collections::hash_map::Entry::Vacant(e) = seen.entry(unique_key) {
                e.insert(true);
                true
            } else {
                false
            }
        });
    }

    /// Download the repository
    ///
    /// This is the **only convergence point** where repository coordinates enter a URL: the four
    /// paths `fetch_repo_skills`, `install`, `check_updates` and `update_skill` all go through it,
    /// while both the `skill_repos` and `skills` tables can be overwritten wholesale by remote
    /// snapshots from a sync import, which validation on insert cannot control. So the main line
    /// of defense goes here.
    async fn download_repo(&self, repo: &SkillRepo) -> Result<(tempfile::TempDir, String)> {
        Self::validate_repo_ref(&repo.owner, &repo.name, &repo.branch)?;

        // The guard is held throughout, and on success it is handed to the caller together with
        // the directory (see the notes on `extract_local_zip`). This used to call keep() right
        // away, so a failure at any step (download timeout, ARCHIVE_TOO_LARGE, extraction error)
        // left a half-extracted directory on disk permanently, and triggering it repeatedly could
        // keep filling the disk.
        let temp_dir = tempfile::tempdir()?;
        let temp_path = temp_dir.path().to_path_buf();

        // Exercise the real install/update flow without network access in unit tests.
        #[cfg(test)]
        if let Some(fixture) = &self.repo_fixture {
            Self::copy_dir_recursive(fixture, &temp_path)?;
            return Ok((temp_dir, repo.branch.clone()));
        }

        let mut branches = Vec::new();
        if !repo.branch.is_empty() && !repo.branch.eq_ignore_ascii_case("HEAD") {
            branches.push(repo.branch.as_str());
        }
        if !branches.contains(&"main") {
            branches.push("main");
        }
        if !branches.contains(&"master") {
            branches.push("master");
        }

        let mut last_error = None;
        for branch in branches {
            let url = format!(
                "https://github.com/{}/{}/archive/refs/heads/{}.zip",
                repo.owner, repo.name, branch
            );
            Self::assert_github_archive_url(&url, &repo.owner, &repo.name)?;

            match self.download_and_extract(&url, &temp_path).await {
                Ok(_) => return Ok((temp_dir, branch.to_string())),
                Err(e) => {
                    // Each branch recomputes its own budget, so the leftovers of the previous
                    // attempt must be removed after a failure; otherwise N candidate branches
                    // would pile up N times the amount written to disk in the same directory.
                    let _ = fs::remove_dir_all(&temp_path);
                    let _ = fs::create_dir_all(&temp_path);
                    last_error = Some(e);
                    continue;
                }
            }
        }

        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("所有分支下载失败")))
    }

    /// Download and extract the ZIP
    async fn download_and_extract(&self, url: &str, dest: &Path) -> Result<()> {
        let client = crate::proxy::http_client::get();
        let response = client.get(url).send().await?;
        if !response.status().is_success() {
            let status = response.status().as_u16().to_string();
            return Err(anyhow::anyhow!(format_skill_error(
                "DOWNLOAD_FAILED",
                &[("status", &status)],
                match status.as_str() {
                    "403" => Some("http403"),
                    "404" => Some("http404"),
                    "429" => Some("http429"),
                    _ => Some("checkNetwork"),
                },
            )));
        }

        // Read chunk by chunk and cap the compressed body size: `response.bytes()` would first
        // pull the whole attacker-controlled archive into memory, and only afterwards would
        // ZipArchive and the decompression budget get their turn, by which time the heap is
        // already exhausted. Content-Length alone cannot be trusted (it can lie or be missing),
        // so the count must be based on the bytes actually received.
        let mut response = response;
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len().saturating_add(chunk.len()) as u64 > MAX_ARCHIVE_DOWNLOAD_BYTES {
                let limit_mb = (MAX_ARCHIVE_DOWNLOAD_BYTES / 1024 / 1024).to_string();
                return Err(anyhow::anyhow!(format_skill_error(
                    "ARCHIVE_TOO_LARGE",
                    &[("limit_mb", &limit_mb)],
                    Some("checkZipContent"),
                )));
            }
            body.extend_from_slice(&chunk);
        }

        let cursor = std::io::Cursor::new(body);
        let archive = zip::ZipArchive::new(cursor)?;
        Self::extract_repo_archive(archive, dest)
    }

    /// Write a single archive entry within the budget, aborting once the accumulated total exceeds
    /// the limit.
    ///
    /// Accumulate chunk by chunk instead of reading the size declared in the archive header: that
    /// value is filled in by the archive's author, and a zip bomb lies.
    fn copy_entry_within_budget<R: std::io::Read, W: std::io::Write>(
        reader: &mut R,
        writer: &mut W,
        total_bytes: &mut u64,
    ) -> Result<()> {
        let mut buffer = [0u8; 16 * 1024];
        loop {
            let read = reader.read(&mut buffer)?;
            if read == 0 {
                return Ok(());
            }
            Self::charge_archive_budget(total_bytes, read as u64)?;
            writer.write_all(&buffer[..read])?;
        }
    }

    /// Write a single file entry to `dest` and charge it to the archive budget, rounding up to one
    /// block when it is smaller than a disk block.
    ///
    /// Both the extraction paths (remote archive, local ZIP) and symlink materialization write
    /// through here, which guarantees that the "a file costs at least one block" accounting is
    /// defined in only one place.
    fn write_file_within_budget<R: std::io::Read>(
        reader: &mut R,
        dest: &Path,
        total_bytes: &mut u64,
    ) -> Result<()> {
        let mut writer = fs::File::create(dest)?;
        let before = *total_bytes;
        Self::copy_entry_within_budget(reader, &mut writer, total_bytes)?;
        let written = total_bytes.saturating_sub(before);
        if written < FILE_ENTRY_BUDGET_COST {
            Self::charge_archive_budget(total_bytes, FILE_ENTRY_BUDGET_COST - written)?;
        }
        Ok(())
    }

    /// Read the target path declared by a symlink entry.
    ///
    /// This branch used to be the only decompression that did not go through the budget:
    /// `read_to_string` swallowed the entire decompressed stream into memory, and `make_reader` of
    /// zip 2.4.2 (read.rs:437-449) only layers a CRC check on top and does **not** truncate at the
    /// declared uncompressed_size. So an entry flagged as a symlink that expands to several GB
    /// after deflate is a memory bomb, with the budget reading 0 the whole time.
    ///
    /// Anything too long or not UTF-8 returns `None` so the caller skips it: a valid symlink
    /// target is a path, and neither of these shapes can be real data.
    fn read_symlink_target<R: std::io::Read>(
        reader: &mut R,
        total_bytes: &mut u64,
    ) -> Result<Option<String>> {
        let mut raw = Vec::new();
        // Read one extra byte, to distinguish "exactly at the limit" from "truncated"
        let mut limited = std::io::Read::take(reader, MAX_SYMLINK_TARGET_BYTES + 1);
        std::io::Read::read_to_end(&mut limited, &mut raw)?;
        if raw.len() as u64 > MAX_SYMLINK_TARGET_BYTES {
            return Ok(None);
        }
        Self::charge_archive_budget(total_bytes, raw.len() as u64)?;
        Ok(String::from_utf8(raw)
            .ok()
            .map(|target| target.trim().to_string()))
    }

    /// Create directories and charge by the **number of levels actually created**.
    ///
    /// `create_dir_all` creates all missing parent directories at once, so a single entry name
    /// `a/a/…/a/f.txt` can implicitly create several hundred levels of directories. Charging for
    /// directories only on the symlink materialization path is not enough: on the regular
    /// extraction path, fewer than 10_000 entries can still create millions of directories with
    /// almost no content bytes.
    fn create_dir_all_within_budget(path: &Path, total_bytes: &mut u64) -> Result<()> {
        let missing = path.ancestors().take_while(|p| !p.exists()).count() as u64;
        if missing > 0 {
            Self::charge_archive_budget(total_bytes, missing * DIRECTORY_BUDGET_COST)?;
        }
        fs::create_dir_all(path)?;
        Ok(())
    }

    /// The only charging point of the archive budget.
    ///
    /// It was factored out because "writing file content" is not the only resource an archive can
    /// consume: directories materialized from symlinks write not a single byte, yet each takes an
    /// inode and a directory block, and symlink resolution in the second pass can make the number
    /// of directories grow exponentially with depth. When charging only by content bytes, an
    /// archive made entirely of empty directories could keep the budget reading at 0.
    fn charge_archive_budget(total_bytes: &mut u64, amount: u64) -> Result<()> {
        if total_bytes.saturating_add(amount) > MAX_ARCHIVE_TOTAL_BYTES {
            let limit_mb = (MAX_ARCHIVE_TOTAL_BYTES / 1024 / 1024).to_string();
            return Err(anyhow::anyhow!(format_skill_error(
                "ARCHIVE_TOO_LARGE",
                &[("limit_mb", &limit_mb)],
                Some("checkZipContent"),
            )));
        }
        *total_bytes += amount;
        Ok(())
    }

    /// Extract a GitHub repository archive into `dest` (stripping the single root directory the
    /// archive carries).
    ///
    /// Separated from `download_and_extract` so that the zip-slip protection can be covered by
    /// unit tests without network access.
    fn extract_repo_archive<R: std::io::Read + std::io::Seek>(
        mut archive: zip::ZipArchive<R>,
        dest: &Path,
    ) -> Result<()> {
        let root_name = if !archive.is_empty() {
            let first_file = archive.by_index(0)?;
            let name = first_file.name();
            name.split('/').next().unwrap_or("").to_string()
        } else {
            return Err(anyhow::anyhow!(format_skill_error(
                "EMPTY_ARCHIVE",
                &[],
                Some("checkRepoUrl"),
            )));
        };

        // The archive bytes are entirely controlled by a third party (repositories can be added
        // via deeplink), so extraction must be capped, otherwise a zip bomb of a few MB could
        // fill the disk. webdav_sync/archive.rs has long had the same double limit, but this
        // download path never did.
        if archive.len() > MAX_ARCHIVE_ENTRIES {
            let count = archive.len().to_string();
            let limit = MAX_ARCHIVE_ENTRIES.to_string();
            return Err(anyhow::anyhow!(format_skill_error(
                "ARCHIVE_TOO_MANY_ENTRIES",
                &[("count", &count), ("limit", &limit)],
                Some("checkZipContent"),
            )));
        }
        let mut total_bytes: u64 = 0;

        // First pass: extract regular files and directories, and collect symlink entries
        let mut symlinks: Vec<(PathBuf, String)> = Vec::new();

        for i in 0..archive.len() {
            let mut file = archive.by_index(i)?;
            // First line: enclosed_name() rejects absolute paths, drive prefixes, and entries
            // with a negative net depth (that is, escaping the archive's own root directory).
            // Skill repositories can be added by deeplink, and the archive content is third-party
            // controllable input.
            let Some(safe_path) = file.enclosed_name() else {
                log::warn!("跳过不安全的压缩包条目: {}", file.name());
                continue;
            };

            // GitHub archives always carry one `<repo>-<branch>/` root directory, which must be
            // stripped before writing to disk.
            let Ok(relative_path) = safe_path.strip_prefix(&root_name) else {
                continue;
            };

            // Second line: the guarantee of enclosed_name() is relative to the **archive root**,
            // and it does not normalize the path: `..` stays in the return value as is. Stripping
            // root_name above amounts to spending one level of the depth budget, so entries such
            // as `repo-main/../evil` can still land outside dest (escaping one level on Unix; on
            // Windows root_name may contain backslashes and be treated as several segments, which
            // increases the escape depth accordingly). So the **relative path actually used**
            // must be verified once more before join.
            if relative_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            {
                log::warn!("跳过越界的压缩包条目: {}", file.name());
                continue;
            }

            if relative_path.as_os_str().is_empty() {
                continue;
            }

            let outpath = dest.join(relative_path);

            if file.is_symlink() {
                let Some(target) = Self::read_symlink_target(&mut file, &mut total_bytes)? else {
                    log::warn!("跳过目标不合法的 symlink 条目: {}", file.name());
                    continue;
                };
                symlinks.push((outpath, target));
            } else if file.is_dir() {
                Self::create_dir_all_within_budget(&outpath, &mut total_bytes)?;
            } else {
                if let Some(parent) = outpath.parent() {
                    Self::create_dir_all_within_budget(parent, &mut total_bytes)?;
                }
                // Accumulate by the bytes actually written instead of trusting the size declared
                // in the archive header: the declared value of a zip bomb can be fake.
                Self::write_file_within_budget(&mut file, &outpath, &mut total_bytes)?;
            }
        }

        // Second pass: resolve symlinks and copy the target content to the symlink location
        Self::resolve_symlinks_in_dir(dest, &symlinks, &mut total_bytes)?;

        Ok(())
    }

    /// Same semantics as `copy_dir_recursive`, but counts the bytes written against the total
    /// archive budget. Used only for materializing symlinks during extraction: regular directory
    /// copies (install, backup, migration) should not be constrained by the archive budget, so the
    /// two functions are deliberately not merged.
    fn copy_dir_within_budget(src: &Path, dest: &Path, total_bytes: &mut u64) -> Result<()> {
        Self::create_dir_all_within_budget(dest, total_bytes)?;

        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let path = entry.path();
            let dest_path = dest.join(entry.file_name());

            if path.is_dir() {
                Self::copy_dir_within_budget(&path, &dest_path, total_bytes)?;
            } else {
                Self::copy_file_within_budget(&path, &dest_path, total_bytes)?;
            }
        }

        Ok(())
    }

    /// Copy a single file and charge it to the total archive budget, reusing
    /// `write_file_within_budget` so that the limit, the minimum charge and the error message are
    /// defined in only one place.
    fn copy_file_within_budget(src: &Path, dest: &Path, total_bytes: &mut u64) -> Result<()> {
        let mut reader = fs::File::open(src)?;
        Self::write_file_within_budget(&mut reader, dest, total_bytes)
    }

    /// Copy a directory recursively
    fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<()> {
        fs::create_dir_all(dest)?;

        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let path = entry.path();
            let dest_path = dest.join(entry.file_name());

            if path.is_dir() {
                Self::copy_dir_recursive(&path, &dest_path)?;
            } else {
                fs::copy(&path, &dest_path)?;
            }
        }

        Ok(())
    }

    fn resolve_uninstall_backup_source_excluding(
        skill: &InstalledSkill,
        excluded_path: Option<&Path>,
    ) -> Result<Option<PathBuf>> {
        // The return value is copied as a whole directory into ~/.multiclaude/skill-backups/ and
        // listed in the UI by get_skill_backups: a dirty directory here amounts to an arbitrary
        // file read + exfiltration channel.
        let directory = Self::require_valid_directory(&skill.directory)?;

        let ssot_path = Self::get_ssot_dir()?.join(&directory);
        if ssot_path.is_dir()
            && !excluded_path.is_some_and(|path| Self::paths_overlap(&ssot_path, path))
        {
            return Ok(Some(ssot_path));
        }

        for app in AppType::all() {
            if matches!(app, AppType::Mcode) && !skill.apps.mcode {
                continue;
            }
            let app_dir = match Self::get_app_skills_dir(&app) {
                Ok(dir) => dir,
                Err(_) => continue,
            };
            let candidate = app_dir.join(&directory);
            if candidate.is_dir()
                && !excluded_path.is_some_and(|path| Self::paths_overlap(&candidate, path))
            {
                return Ok(Some(candidate));
            }
        }

        Ok(None)
    }

    fn sanitize_backup_segment(segment: &str) -> String {
        let sanitized = segment
            .chars()
            .map(|c| match c {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => c,
                _ => '-',
            })
            .collect::<String>()
            .trim_matches('-')
            .to_string();

        if sanitized.is_empty() {
            "skill".to_string()
        } else {
            sanitized
        }
    }

    fn cleanup_old_skill_backups(dir: &Path) -> Result<()> {
        let mut entries = fs::read_dir(dir)?
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let metadata = entry.metadata().ok()?;
                if !metadata.is_dir() {
                    return None;
                }
                Some((entry.path(), metadata.modified().ok()))
            })
            .collect::<Vec<_>>();

        if entries.len() <= SKILL_BACKUP_RETAIN_COUNT {
            return Ok(());
        }

        entries.sort_by_key(|(_, modified)| *modified);
        let remove_count = entries.len().saturating_sub(SKILL_BACKUP_RETAIN_COUNT);

        for (path, _) in entries.into_iter().take(remove_count) {
            fs::remove_dir_all(&path)?;
        }

        Ok(())
    }

    fn backup_path_for_id(backup_id: &str) -> Result<PathBuf> {
        if backup_id.contains("..")
            || backup_id.contains('/')
            || backup_id.contains('\\')
            || backup_id.trim().is_empty()
        {
            return Err(anyhow!("Invalid backup id: {backup_id}"));
        }

        Ok(Self::get_backup_dir()?.join(backup_id))
    }

    fn read_backup_metadata(backup_path: &Path) -> Result<SkillBackupMetadata> {
        let metadata_path = backup_path.join("meta.json");
        let content = fs::read_to_string(&metadata_path)
            .with_context(|| format!("failed to read {}", metadata_path.display()))?;
        serde_json::from_str(&content)
            .with_context(|| format!("failed to parse {}", metadata_path.display()))
    }

    fn create_uninstall_backup(skill: &InstalledSkill) -> Result<Option<PathBuf>> {
        Self::create_uninstall_backup_excluding(skill, None)
    }

    fn create_uninstall_backup_excluding(
        skill: &InstalledSkill,
        excluded_path: Option<&Path>,
    ) -> Result<Option<PathBuf>> {
        let Some(source_path) =
            Self::resolve_uninstall_backup_source_excluding(skill, excluded_path)?
        else {
            log::warn!(
                "Skill {} 卸载前未找到可备份的目录，将跳过备份",
                skill.directory
            );
            return Ok(None);
        };

        let backup_root = Self::get_backup_dir()?;
        let timestamp = Utc::now().format("%Y%m%d_%H%M%S");
        let slug = Self::sanitize_backup_segment(&skill.directory);
        let mut backup_path = backup_root.join(format!("{timestamp}_{slug}"));
        let mut counter = 1;
        while backup_path.exists() {
            backup_path = backup_root.join(format!("{timestamp}_{slug}_{counter}"));
            counter += 1;
        }

        let write_backup = || -> Result<()> {
            let skill_backup_dir = backup_path.join("skill");
            Self::copy_dir_recursive(&source_path, &skill_backup_dir)?;

            let metadata = SkillBackupMetadata {
                skill: skill.clone(),
                backup_created_at: Utc::now().timestamp(),
                source_path: source_path.to_string_lossy().to_string(),
            };
            let metadata_path = backup_path.join("meta.json");
            let metadata_json = serde_json::to_string_pretty(&metadata)
                .context("failed to serialize skill backup metadata")?;
            fs::write(&metadata_path, metadata_json)
                .with_context(|| format!("failed to write {}", metadata_path.display()))?;
            Ok(())
        };

        if let Err(err) = write_backup() {
            let _ = fs::remove_dir_all(&backup_path);
            return Err(err);
        }

        if let Err(err) = Self::cleanup_old_skill_backups(&backup_root) {
            log::warn!("清理旧 Skill 备份失败: {err:#}");
        }

        log::info!(
            "Skill {} 已在卸载前备份到 {}",
            skill.name,
            backup_path.display()
        );

        Ok(Some(backup_path))
    }

    /// Resolve symbolic links in a ZIP: copy the target content to the symlink location
    ///
    /// GitHub ZIP archives preserve symlink metadata, which can be detected during extraction with
    /// `is_symlink()`. This method resolves symlinks into actual file/directory content (instead
    /// of creating real symlinks), to ensure cross-platform compatibility and self-contained skill
    /// content.
    fn resolve_symlinks_in_dir(
        base_dir: &Path,
        symlinks: &[(PathBuf, String)],
        total_bytes: &mut u64,
    ) -> Result<()> {
        // Canonicalize base_dir (on macOS /tmp → /private/tmp, which must be kept consistent)
        let canonical_base = base_dir
            .canonicalize()
            .unwrap_or_else(|_| base_dir.to_path_buf());

        for (link_path, target) in symlinks {
            // Compute the symlink's parent directory, then append the target's relative path
            let parent = link_path.parent().unwrap_or(base_dir);
            let resolved = parent.join(target);

            // Canonicalize the path (resolving .. etc.)
            let resolved = match resolved.canonicalize() {
                Ok(p) => p,
                Err(_) => {
                    log::warn!(
                        "Symlink 目标不存在，跳过: {} -> {}",
                        link_path.display(),
                        target
                    );
                    continue;
                }
            };

            // Safety check one: make sure the target is inside base_dir (prevents path traversal)
            if !resolved.starts_with(&canonical_base) {
                log::warn!(
                    "Symlink 目标超出仓库范围，跳过: {} -> {}",
                    link_path.display(),
                    resolved.display()
                );
                continue;
            }

            // Safety check two: the target must not contain the link itself. The check above
            // guards against "running out of base" but not against "nesting into itself":
            // `dir/link -> ..` resolves to base itself, which is fully compliant, and the
            // recursive copy that follows would copy the archive root into its own subdirectory;
            // at each level of recursion it sees the freshly written copy again, and the
            // directory tree grows level by level until it fails at PATH_MAX.
            //
            // The comparison must be done on the **canonical form**: `enclosed_name()` does not
            // normalize the path and only guarantees a non-negative net depth, so link_path may
            // carry unresolved `..` (`e/../d/self`). Comparing its components literally with the
            // canonicalized resolved would diverge at the first segment (`e` vs `d`), making the
            // check useless. link_path itself has not been written to disk at this point, but its
            // parent directory certainly exists: the fact that `resolved` canonicalizes
            // successfully implies this.
            let canonical_link = match parent.canonicalize() {
                Ok(canonical_parent) => match link_path.file_name() {
                    Some(name) => canonical_parent.join(name),
                    None => canonical_parent,
                },
                // Fall back to the literal form when the parent directory does not exist either:
                // in that case resolved most likely cannot be resolved and we have already hit
                // continue above; this is kept only so that the guard does not panic on an
                // unexpected shape.
                Err(_) => match link_path.strip_prefix(base_dir) {
                    Ok(relative) => canonical_base.join(relative),
                    Err(_) => link_path.clone(),
                },
            };
            if canonical_link.starts_with(&resolved) {
                log::warn!(
                    "Symlink 目标包含链接自身，跳过（会导致递归自复制）: {} -> {}",
                    link_path.display(),
                    resolved.display()
                );
                continue;
            }

            // Copy the target content to the symlink location. It must share the same byte budget
            // as the extraction loop: materialization takes this separate path, and without
            // charging, "one large file + N symlinks pointing to it" could write N times the
            // bytes while MAX_ARCHIVE_TOTAL_BYTES showed compliance the whole time.
            if resolved.is_dir() {
                Self::copy_dir_within_budget(&resolved, link_path, total_bytes)?;
            } else if resolved.is_file() {
                if let Some(parent) = link_path.parent() {
                    Self::create_dir_all_within_budget(parent, total_bytes)?;
                }
                Self::copy_file_within_budget(&resolved, link_path, total_bytes)?;
            }
        }
        Ok(())
    }

    // ========== Install from a ZIP file ==========

    /// Install Skills from a local ZIP file
    ///
    /// Flow:
    /// 1. Extract the ZIP into a temporary directory
    /// 2. Scan the directory for skills containing SKILL.md
    /// 3. Copy into the SSOT and save to the database
    /// 4. Sync to the current app's directory
    pub fn install_from_zip(
        db: &Arc<Database>,
        zip_path: &Path,
        current_app: &AppType,
    ) -> Result<ZipInstallResult> {
        // Extract into a temporary directory
        let temp_guard = Self::extract_local_zip(zip_path)?;
        let temp_dir = temp_guard.path();

        // Scan all directories containing SKILL.md
        let skill_dirs = Self::scan_skills_in_dir(temp_dir)?;

        if skill_dirs.is_empty() {
            return Err(anyhow!(format_skill_error(
                "NO_SKILLS_IN_ZIP",
                &[],
                Some("checkZipContent"),
            )));
        }

        let _state_guard = skill_state_write_guard();
        let ssot_dir = Self::get_ssot_dir()?;
        let mut installed = Vec::new();
        let mut skipped = Vec::new();
        let existing_skills = db.get_all_installed_skills()?;
        let zip_stem = zip_path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());

        for skill_dir in skill_dirs {
            // Parse the metadata (parsed early, used to determine the install name)
            let skill_md = skill_dir.join("SKILL.md");
            let meta = if skill_md.exists() {
                Self::parse_skill_metadata_static(&skill_md).ok()
            } else {
                None
            };

            // Get the directory name as the install name
            // When SKILL.md is at the ZIP root, skill_dir == temp_dir and file_name() returns the
            // temporary directory name (such as .tmpDZKGpF), so fall back to another source
            let install_name = {
                let dir_name = skill_dir
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();

                if skill_dir.as_path() == temp_dir
                    || dir_name.is_empty()
                    || dir_name.starts_with('.')
                {
                    // SKILL.md is at the root: prefer the metadata name, otherwise use the ZIP
                    // file name
                    meta.as_ref()
                        .and_then(|m| m.name.as_deref())
                        .and_then(Self::sanitize_install_name)
                        .or_else(|| zip_stem.as_deref().and_then(Self::sanitize_install_name))
                } else {
                    Self::sanitize_install_name(&dir_name)
                        .or_else(|| {
                            meta.as_ref()
                                .and_then(|m| m.name.as_deref())
                                .and_then(Self::sanitize_install_name)
                        })
                        .or_else(|| zip_stem.as_deref().and_then(Self::sanitize_install_name))
                }
            };
            let install_name = match install_name {
                Some(name) => name,
                None => {
                    return Err(anyhow!(format_skill_error(
                        "INVALID_SKILL_DIRECTORY",
                        &[("zip", &zip_path.display().to_string())],
                        Some("checkZipContent"),
                    )));
                }
            };

            // Check whether a skill with the same directory already exists
            let conflict = existing_skills
                .values()
                .find(|s| s.directory.eq_ignore_ascii_case(&install_name));

            if let Some(existing) = conflict {
                log::warn!(
                    "Skill directory '{}' already exists (from {}), skipping",
                    install_name,
                    existing.id
                );
                skipped.push(ZipSkippedSkill {
                    directory: install_name,
                    existing_id: existing.id.clone(),
                    existing_name: existing.name.clone(),
                });
                continue;
            }

            let (name, description) = match meta {
                Some(m) => (
                    m.name.unwrap_or_else(|| install_name.clone()),
                    m.description,
                ),
                None => (install_name.clone(), None),
            };

            Self::preflight_install_destination(&skill_dir, &install_name, current_app)?;

            // Copy into the SSOT
            let dest = ssot_dir.join(&install_name);
            if dest.exists() {
                let _ = fs::remove_dir_all(&dest);
            }
            Self::copy_dir_recursive(&skill_dir, &dest)?;

            // Compute the content hash
            let content_hash = Self::compute_dir_hash(&dest).ok();

            // Create the InstalledSkill record
            let skill = InstalledSkill {
                id: format!("local:{install_name}"),
                name,
                description,
                directory: install_name.clone(),
                repo_owner: None,
                repo_name: None,
                repo_branch: None,
                readme_url: None,
                apps: SkillApps::only(current_app),
                installed_at: chrono::Utc::now().timestamp(),
                content_hash,
                updated_at: 0,
            };

            Self::persist_and_sync_new_skill(db, &skill, current_app)?;

            log::info!(
                "Skill {} installed from ZIP, enabled for {:?}",
                skill.name,
                current_app
            );
            installed.push(skill);
        }

        Ok(ZipInstallResult { installed, skipped })
    }

    /// Extract a local ZIP file into a temporary directory
    ///
    /// Returns `TempDir` rather than `PathBuf`: after extraction the caller still has a long chain
    /// of `?` (scan, copy, write to the database, sync, etc.), and an early return at any of them
    /// would leave up to 512 MiB of temporary content on disk permanently. With the guard held by
    /// the caller, cleanup happens automatically at the end of the scope, no longer depending on
    /// every exit remembering a hand-written `remove_dir_all` (in practice more than one was found
    /// to be missing).
    fn extract_local_zip(zip_path: &Path) -> Result<tempfile::TempDir> {
        Self::extract_local_zip_in(zip_path, &std::env::temp_dir())
    }

    /// Same as [`Self::extract_local_zip`], but the caller specifies where the temporary directory
    /// goes. Tests use it to pin the extraction root in a private directory instead of hijacking
    /// the process-wide `TMPDIR`: the latter would also pull the temporary directories of
    /// concurrent tests into the observed directory, and the "directory must be empty" assertion
    /// would fail at random.
    fn extract_local_zip_in(zip_path: &Path, base_dir: &Path) -> Result<tempfile::TempDir> {
        let file = fs::File::open(zip_path)
            .with_context(|| format!("Failed to open ZIP file: {}", zip_path.display()))?;

        let mut archive = zip::ZipArchive::new(file)
            .with_context(|| format!("Failed to read ZIP file: {}", zip_path.display()))?;

        if archive.is_empty() {
            return Err(anyhow!(format_skill_error(
                "EMPTY_ARCHIVE",
                &[],
                Some("checkZipContent"),
            )));
        }

        // The same limits as for remote archives. A local ZIP is a file chosen by the user
        // (higher trust), but "the user is lured into opening a zip bomb" is still a common path,
        // and both extraction paths share the same materializer.
        if archive.len() > MAX_ARCHIVE_ENTRIES {
            let count = archive.len().to_string();
            let limit = MAX_ARCHIVE_ENTRIES.to_string();
            return Err(anyhow!(format_skill_error(
                "ARCHIVE_TOO_MANY_ENTRIES",
                &[("count", &count), ("limit", &limit)],
                Some("checkZipContent"),
            )));
        }

        // The guard is held until the whole extraction succeeds: any `?` along the way lets it
        // remove the half-finished directory. This used to call keep() right here, so exceeding a
        // limit or an extraction error left permanent leftovers.
        let temp_dir = tempfile::tempdir_in(base_dir)?;
        let temp_path = temp_dir.path().to_path_buf();

        let mut symlinks: Vec<(PathBuf, String)> = Vec::new();
        let mut total_bytes: u64 = 0;

        for i in 0..archive.len() {
            let mut file = archive.by_index(i)?;
            let file_path = match file.enclosed_name() {
                Some(path) => path.to_owned(),
                None => continue,
            };

            // `enclosed_name()` only guarantees a non-negative net depth and **does not resolve**
            // `..`. There is no `strip_prefix` here to eat the depth budget, so it cannot escape
            // temp_path; but keeping unresolved paths would make the later symlink
            // self-containment check lose comparability (a component-by-component comparison of
            // `e/../d/self` and `d` diverges at the first segment). Block them at the entrance,
            // guaranteeing that every path put into the symlinks list is in canonical shape.
            if file_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            {
                log::warn!("跳过越界的压缩包条目: {}", file.name());
                continue;
            }

            let outpath = temp_path.join(&file_path);

            if file.is_symlink() {
                let Some(target) = Self::read_symlink_target(&mut file, &mut total_bytes)? else {
                    log::warn!("跳过目标不合法的 symlink 条目: {}", file.name());
                    continue;
                };
                symlinks.push((outpath, target));
            } else if file.is_dir() {
                Self::create_dir_all_within_budget(&outpath, &mut total_bytes)?;
            } else {
                if let Some(parent) = outpath.parent() {
                    Self::create_dir_all_within_budget(parent, &mut total_bytes)?;
                }
                Self::write_file_within_budget(&mut file, &outpath, &mut total_bytes)?;
            }
        }

        // Resolve symlinks
        Self::resolve_symlinks_in_dir(&temp_path, &symlinks, &mut total_bytes)?;

        Ok(temp_dir)
    }

    /// Recursively scan the directory for skill directories containing SKILL.md
    fn scan_skills_in_dir(dir: &Path) -> Result<Vec<PathBuf>> {
        let mut skill_dirs = Vec::new();
        Self::scan_skills_recursive(dir, &mut skill_dirs)?;
        Ok(skill_dirs)
    }

    /// Recursive scan helper
    fn scan_skills_recursive(current: &Path, results: &mut Vec<PathBuf>) -> Result<()> {
        // Check whether the current directory contains SKILL.md
        let skill_md = current.join("SKILL.md");
        if skill_md.exists() {
            results.push(current.to_path_buf());
            // Once found, do not recurse into subdirectories (one skill directory)
            return Ok(());
        }

        // Recurse into subdirectories
        if let Ok(entries) = fs::read_dir(current) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    // Skip hidden directories
                    let dir_name = entry.file_name().to_string_lossy().to_string();
                    if dir_name.starts_with('.') {
                        continue;
                    }
                    Self::scan_skills_recursive(&path, results)?;
                }
            }
        }

        Ok(())
    }

    // ========== Repository management (original logic kept) ==========

    /// List repositories
    pub fn list_repos(&self, store: &SkillStore) -> Vec<SkillRepo> {
        store.repos.clone()
    }

    /// Add a repository
    pub fn add_repo(&self, store: &mut SkillStore, repo: SkillRepo) -> Result<()> {
        if let Some(pos) = store
            .repos
            .iter()
            .position(|r| r.owner == repo.owner && r.name == repo.name)
        {
            store.repos[pos] = repo;
        } else {
            store.repos.push(repo);
        }

        Ok(())
    }

    /// Delete a repository
    pub fn remove_repo(&self, store: &mut SkillStore, owner: String, name: String) -> Result<()> {
        store
            .repos
            .retain(|r| !(r.owner == owner && r.name == name));

        Ok(())
    }

    // ========== skills.sh search ==========

    /// Search the skills.sh public directory
    pub async fn search_skills_sh(
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<SkillsShSearchResult> {
        let client = crate::proxy::http_client::get();

        let url = url::Url::parse_with_params(
            "https://skills.sh/api/search",
            &[
                ("q", query),
                ("limit", &limit.to_string()),
                ("offset", &offset.to_string()),
            ],
        )?;

        let resp = client
            .get(url)
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await?
            .error_for_status()?
            .json::<SkillsShApiResponse>()
            .await?;

        let skills = resp
            .skills
            .into_iter()
            .filter_map(|s| {
                let parts: Vec<&str> = s.source.splitn(2, '/').collect();
                if parts.len() != 2 {
                    return None;
                }
                let (owner, repo) = (parts[0].to_string(), parts[1].to_string());
                // Use the same coordinate validation as download_repo instead of writing
                // heuristics in place: the readme_url below is ultimately handed to openExternal,
                // the same sink as build_skill_doc_url. The previous `contains('.')` both missed
                // cases (`splitn(2, '/')` allows `/` in repo, so `owner/a/b` could build a
                // three-segment path) and produced false positives (GitHub repository names may
                // legitimately contain dots). Validating owner also keeps the effect of
                // "filtering out non-GitHub sources": owners with dots such as
                // `skills.volces.com` were never valid usernames anyway.
                if Self::validate_repo_ref(&owner, &repo, "main").is_err() {
                    return None;
                }
                Some(SkillsShDiscoverableSkill {
                    key: s.id,
                    name: s.name,
                    directory: s.skill_id.clone(),
                    repo_owner: owner.clone(),
                    repo_name: repo.clone(),
                    repo_branch: "main".to_string(),
                    installs: s.installs,
                    readme_url: Some(format!("https://github.com/{}/{}", owner, repo)),
                })
            })
            .collect();

        Ok(SkillsShSearchResult {
            skills,
            total_count: resp.count,
            query: resp.query,
        })
    }
}

// ========== Migration support ==========

/// Build a skill's ID, repository fields and readme URL from the lock file information
///
/// Returns (id, repo_owner, repo_name, repo_branch, readme_url)
fn build_repo_info_from_lock(
    lock: &HashMap<String, LockRepoInfo>,
    dir_name: &str,
) -> (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    match lock.get(dir_name) {
        Some(info) => {
            let branch = info.branch.clone();
            let url_branch = branch.clone().unwrap_or_else(|| "HEAD".to_string());
            // Prefer the skillPath in the lock file, otherwise fall back to dir_name/SKILL.md
            let fallback = format!("{dir_name}/SKILL.md");
            let doc_path = info.skill_path.as_deref().unwrap_or(&fallback);
            let url =
                SkillService::build_skill_doc_url(&info.owner, &info.repo, &url_branch, doc_path);
            (
                format!("{}/{}:{dir_name}", info.owner, info.repo),
                Some(info.owner.clone()),
                Some(info.repo.clone()),
                branch,
                url,
            )
        }
        None => (format!("local:{dir_name}"), None, None, None, None),
    }
}

/// Save the repositories found in the lock file to skill_repos (deduplicated)
fn save_repos_from_lock(
    db: &Arc<Database>,
    lock: &HashMap<String, LockRepoInfo>,
    directories: impl Iterator<Item = impl AsRef<str>>,
) {
    let existing_repos: HashSet<(String, String)> = db
        .get_skill_repos()
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.owner, r.name))
        .collect();
    let mut added = HashSet::new();

    for dir_name in directories {
        if let Some(info) = lock.get(dir_name.as_ref()) {
            let key = (info.owner.clone(), info.repo.clone());
            if !existing_repos.contains(&key) && added.insert(key) {
                let skill_repo = SkillRepo {
                    owner: info.owner.clone(),
                    name: info.repo.clone(),
                    // Use HEAD semantics when the branch is unknown; the later download falls
                    // back to main/master.
                    branch: info.branch.clone().unwrap_or_else(|| "HEAD".to_string()),
                    enabled: true,
                };
                // The lock file is written by the external agents CLI, so none of
                // owner/repo/branch is validated, and branch is a bare string carved out of
                // `/tree/`, the fragment or `?ref=`.
                if SkillService::validate_repo_ref(
                    &skill_repo.owner,
                    &skill_repo.name,
                    &skill_repo.branch,
                )
                .is_err()
                {
                    log::warn!(
                        "跳过 agents lock 中坐标非法的仓库: {}/{}@{}",
                        skill_repo.owner,
                        skill_repo.name,
                        skill_repo.branch
                    );
                    continue;
                }
                if let Err(e) = db.save_skill_repo(&skill_repo) {
                    log::warn!("保存 skill 仓库 {}/{} 失败: {}", info.owner, info.repo, e);
                } else {
                    log::info!(
                        "从 agents lock 文件发现并添加仓库: {}/{} ({})",
                        info.owner,
                        info.repo,
                        skill_repo.branch
                    );
                }
            }
        }
    }
}

/// First-launch migration: scan the app directories and rebuild the database
pub fn migrate_skills_to_ssot(db: &Arc<Database>) -> Result<usize> {
    let _state_guard = skill_state_write_guard();
    let ssot_dir = SkillService::get_ssot_dir()?;
    let agents_lock = parse_agents_lock();
    let snapshot: Vec<LegacySkillMigrationRow> =
        match db.get_setting("skills_ssot_migration_snapshot")? {
            Some(value) if !value.trim().is_empty() => match serde_json::from_str(&value) {
                Ok(rows) => rows,
                Err(err) => {
                    log::warn!("解析 skills 迁移快照失败，将回退到文件系统扫描: {err}");
                    Vec::new()
                }
            },
            _ => Vec::new(),
        };

    let has_snapshot = !snapshot.is_empty();
    let mut discovered: HashMap<String, SkillApps> = HashMap::new();

    if has_snapshot {
        for row in &snapshot {
            // The snapshot is stored in the settings table, and settings is within the sync scope
            // and can be overwritten by a remote snapshot. Every key of discovered below is
            // joined into a path and written back to the skills table, so dirty values must be
            // filtered out before they enter discovered.
            if SkillService::require_valid_directory(&row.directory).is_err() {
                log::warn!("跳过 SSOT 迁移快照中非法的 directory: {:?}", row.directory);
                continue;
            }
            if let Ok(app) = row.app_type.parse::<AppType>() {
                discovered
                    .entry(row.directory.clone())
                    .or_default()
                    .set_enabled_for(&app, true);
            }
        }
    }

    // Scan each app's directory
    for app in AppType::all() {
        let app_dir = match SkillService::get_app_skills_dir(&app) {
            Ok(d) => d,
            Err(_) => continue,
        };

        let entries = match fs::read_dir(&app_dir) {
            Ok(e) => e,
            Err(_) => continue,
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }

            let dir_name = entry.file_name().to_string_lossy().to_string();
            if dir_name.starts_with('.') {
                continue;
            }
            if !path.join("SKILL.md").exists() {
                continue;
            }
            if has_snapshot && !discovered.contains_key(&dir_name) {
                continue;
            }

            // Copy into the SSOT (if it does not exist)
            let ssot_path = ssot_dir.join(&dir_name);
            if !ssot_path.exists() {
                SkillService::copy_dir_recursive(&path, &ssot_path)?;
            }

            if !has_snapshot {
                discovered
                    .entry(dir_name)
                    .or_default()
                    .set_enabled_for(&app, true);
            }
        }
    }

    // Rebuild the database
    db.clear_skills()?;

    // Save the repositories found in the lock file to skill_repos
    save_repos_from_lock(db, &agents_lock, discovered.keys());

    let mut count = 0;
    for (directory, apps) in discovered {
        let ssot_path = ssot_dir.join(&directory);
        let skill_md = ssot_path.join("SKILL.md");

        let (name, description) = SkillService::read_skill_name_desc(&skill_md, &directory);

        let (id, repo_owner, repo_name, repo_branch, readme_url) =
            build_repo_info_from_lock(&agents_lock, &directory);

        let content_hash = SkillService::compute_dir_hash(&ssot_path).ok();

        let skill = InstalledSkill {
            id,
            name,
            description,
            directory,
            repo_owner,
            repo_name,
            repo_branch,
            readme_url,
            apps,
            installed_at: chrono::Utc::now().timestamp(),
            content_hash,
            updated_at: 0,
        };

        db.save_skill(&skill)?;
        count += 1;
    }

    let _ = db.set_setting("skills_ssot_migration_snapshot", "");

    log::info!("Skills 迁移完成，共 {count} 个");

    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn skill_state_lock_allows_snapshots_but_excludes_writers() {
        let first_reader = skill_state_read_guard();
        let second_reader = skill_state_read_guard();
        assert!(
            skill_state_lock().try_write().is_err(),
            "a Skill mutation must wait for every snapshot reader"
        );

        drop(second_reader);
        drop(first_reader);
        assert!(skill_state_lock().try_write().is_ok());
    }

    /// Construct a ZIP that simulates a GitHub archive: it has one `repo-main/` root directory,
    /// with malicious entries mixed in that escape using `../`.
    ///
    /// The two malicious entries go through **different** interception layers, and neither can be
    /// omitted:
    /// - Two levels `../../`: the net depth is negative, and `enclosed_name()` rejects it on its
    ///   own;
    /// - One level `../`: the net depth is non-negative, `enclosed_name()` **lets it through** and
    ///   keeps `..` as is, and only the component check after stripping root_name can stop it.
    fn build_zip_with_traversal_entry() -> Vec<u8> {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();

            // Valid entry: extracted normally
            zip.start_file("repo-main/SKILL.md", opts).unwrap();
            zip.write_all(b"---\nname: ok\n---\n").unwrap();

            // Malicious entry A: rejected by enclosed_name()
            zip.start_file("repo-main/../../escaped.txt", opts).unwrap();
            zip.write_all(b"pwned").unwrap();

            // Malicious entry B: gets past enclosed_name() and is stopped by the component check
            zip.start_file("repo-main/../escaped-one-level.txt", opts)
                .unwrap();
            zip.write_all(b"pwned").unwrap();

            zip.finish().unwrap();
        }
        buf
    }

    #[test]
    fn validate_repo_ref_accepts_real_world_coordinates() {
        // Valid branch names may contain `/`; they must not be banned along with traversal
        // prevention
        for branch in [
            "main",
            "master",
            "HEAD",
            "feature/new-thing",
            "release/v1.2.3",
            "fix-123",
            "user.name/topic",
        ] {
            assert!(
                SkillService::validate_repo_ref("farion1231", "cc-switch", branch).is_ok(),
                "must accept branch: {branch:?}"
            );
        }
        assert!(SkillService::validate_repo_ref("a", "b.c_d-e", "main").is_ok());
    }

    #[test]
    fn validate_repo_ref_accepts_the_empty_branch_sentinel() {
        // An empty branch and "HEAD" are the same sentinel in download_repo: the branch candidate
        // list skips both and tries main / master instead, so they never enter the URL. If
        // validation treated the empty string as invalid, existing skill_repos rows (the table
        // default is 'main', but empty strings were not banned) would hit INVALID_REPO_REF on the
        // first line of download_repo and the whole skills panel could not list anything: the two
        // `repo.branch || "main"` uses in the frontend are written precisely on the basis that
        // "the empty string is usable".
        assert!(
            SkillService::validate_repo_ref("farion1231", "cc-switch", "").is_ok(),
            "the empty-branch sentinel must stay usable"
        );
    }

    #[test]
    fn validate_repo_ref_rejects_url_hijacking_branches() {
        // This is the core case: branch is concatenated into the archive URL, URL parsing
        // collapses the dot segments, and the destination is rewritten from /archive/refs/heads/
        // to a release asset that an attacker can upload.
        for branch in [
            "../../../releases/download/v1/evil",
            "..",
            "../x",
            "a/../../b",
            "a/./b",
            "..\\..\\releases\\download\\v1\\evil",
            "/leading",
            "trailing/",
            "double//slash",
            "with space",
            "frag#ment",
            "pct%2e%2e",
            "ref@{0}",
            "seg.lock",
            ".hidden/x",
        ] {
            assert!(
                SkillService::validate_repo_ref("owner", "repo", branch).is_err(),
                "must reject branch: {branch:?}"
            );
        }
        for (owner, name) in [
            ("..", "repo"),
            ("own/er", "repo"),
            ("owner", ".."),
            ("owner", "re/po"),
            ("owner", "re po"),
            ("", "repo"),
            ("owner", ""),
        ] {
            assert!(
                SkillService::validate_repo_ref(owner, name, "main").is_err(),
                "must reject coordinates: {owner:?}/{name:?}"
            );
        }
    }

    #[test]
    fn assert_github_archive_url_pins_host_and_path() {
        let ok = "https://github.com/owner/repo/archive/refs/heads/main.zip";
        assert!(SkillService::assert_github_archive_url(ok, "owner", "repo").is_ok());

        // The exit assertion must block the case where the destination is rewritten to a release
        // asset
        for bad in [
            "https://github.com/owner/repo/releases/download/v1/evil.zip",
            "https://evil.example/owner/repo/archive/refs/heads/main.zip",
            "http://github.com/owner/repo/archive/refs/heads/main.zip",
            "https://github.com/other/repo/archive/refs/heads/main.zip",
        ] {
            assert!(
                SkillService::assert_github_archive_url(bad, "owner", "repo").is_err(),
                "must reject url: {bad}"
            );
        }
    }

    #[test]
    fn build_skill_doc_url_drops_illegal_coordinates() {
        assert_eq!(
            SkillService::build_skill_doc_url("owner", "repo", "main", "a/SKILL.md").as_deref(),
            Some("https://github.com/owner/repo/blob/main/a/SKILL.md")
        );
        // readme_url is opened directly by openExternal in the frontend, so invalid coordinates
        // must not produce a link
        assert!(
            SkillService::build_skill_doc_url("owner", "repo", "../../../issues", "x").is_none()
        );
    }

    #[test]
    fn copy_entry_within_budget_stops_before_exceeding_the_limit() {
        // The budget is accumulated chunk by chunk, aborting and writing no further when
        // exceeded: the size declared by a zip bomb cannot be trusted, so the decision can only
        // be based on the bytes actually read.
        let mut total = MAX_ARCHIVE_TOTAL_BYTES - 8;
        let mut reader = std::io::Cursor::new(vec![7u8; 64]);
        let mut writer: Vec<u8> = Vec::new();

        let err = SkillService::copy_entry_within_budget(&mut reader, &mut writer, &mut total)
            .expect_err("must reject once the budget is exhausted");
        assert!(
            err.to_string().contains("ARCHIVE_TOO_LARGE"),
            "unexpected error: {err}"
        );
        assert!(
            writer.is_empty(),
            "nothing may be written once the chunk would exceed the budget"
        );

        // Writes to completion as usual when the budget is sufficient
        let mut total = 0u64;
        let mut reader = std::io::Cursor::new(vec![7u8; 64]);
        let mut writer: Vec<u8> = Vec::new();
        SkillService::copy_entry_within_budget(&mut reader, &mut writer, &mut total)
            .expect("within budget");
        assert_eq!(writer.len(), 64);
        assert_eq!(total, 64);
    }

    #[test]
    fn extract_repo_archive_rejects_too_many_entries() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            for i in 0..(MAX_ARCHIVE_ENTRIES + 1) {
                zip.start_file(format!("repo-main/f{i}"), opts).unwrap();
                zip.write_all(b"x").unwrap();
            }
            zip.finish().unwrap();
        }

        let temp = tempdir().expect("tempdir");
        let archive = zip::ZipArchive::new(std::io::Cursor::new(buf)).expect("archive parses");
        let err = SkillService::extract_repo_archive(archive, temp.path())
            .expect_err("entry count over the limit must be rejected");
        assert!(
            err.to_string().contains("ARCHIVE_TOO_MANY_ENTRIES"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn extract_repo_archive_accepts_real_world_sized_skill_repos() {
        // #7475: the whole-repository archive of hugohe3/ppt-master has 13_248 entries, and the
        // old limit of 10_000 rejected it as a zip bomb. What is downloaded is the whole
        // repository rather than a single skill directory, so the limit must accommodate this
        // scale.
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        const ENTRIES: usize = 13_248;
        // Creating files one by one on 9P is too slow, and 13k files exceed the 180-second unit
        // test timeout. Production extracts into the system TEMP, and only the WSL2 nightly tests
        // point TEMP at \\wsl.localhost; what is tested here is the entry limit.
        let temp_root = std::env::temp_dir();
        if crate::config::is_wsl_path(&temp_root) {
            eprintln!(
                "temp dir {} is a WSL share, too slow for 13k files; skipping",
                temp_root.display()
            );
            return;
        }
        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            zip.start_file("ppt-master-main/skills/ppt-master/SKILL.md", opts)
                .unwrap();
            zip.write_all(b"---\nname: ppt-master\n---\n").unwrap();
            for i in 1..ENTRIES {
                zip.start_file(
                    format!("ppt-master-main/skills/ppt-master/templates/t{i}.md"),
                    opts,
                )
                .unwrap();
                zip.write_all(b"x").unwrap();
            }
            zip.finish().unwrap();
        }

        let temp = tempdir().expect("tempdir");
        let archive = zip::ZipArchive::new(std::io::Cursor::new(buf)).expect("archive parses");
        SkillService::extract_repo_archive(archive, temp.path())
            .expect("a 13k-entry skill repo must extract");
        assert!(temp.path().join("skills/ppt-master/SKILL.md").is_file());
        assert!(temp
            .path()
            .join(format!("skills/ppt-master/templates/t{}.md", ENTRIES - 1))
            .is_file());
    }

    #[test]
    fn file_entries_are_charged_at_least_one_block() {
        // Empty files and small files still occupy an inode and a disk block. When charging only
        // by content bytes, the budget reading of an archive made entirely of empty files stays
        // at 0, and with the entry limit raised there is nothing left as a backstop.
        let temp = tempdir().expect("tempdir");

        let mut total_bytes = 0u64;
        let mut empty = std::io::Cursor::new(Vec::<u8>::new());
        SkillService::write_file_within_budget(
            &mut empty,
            &temp.path().join("empty"),
            &mut total_bytes,
        )
        .expect("within budget");
        assert_eq!(total_bytes, FILE_ENTRY_BUDGET_COST);

        let mut small = std::io::Cursor::new(vec![7u8; 64]);
        SkillService::write_file_within_budget(
            &mut small,
            &temp.path().join("small"),
            &mut total_bytes,
        )
        .expect("within budget");
        assert_eq!(total_bytes, 2 * FILE_ENTRY_BUDGET_COST);

        // Files larger than one block are charged by their actual bytes, without adding the
        // minimum again
        let mut large = std::io::Cursor::new(vec![7u8; FILE_ENTRY_BUDGET_COST as usize + 1]);
        SkillService::write_file_within_budget(
            &mut large,
            &temp.path().join("large"),
            &mut total_bytes,
        )
        .expect("within budget");
        assert_eq!(total_bytes, 3 * FILE_ENTRY_BUDGET_COST + 1);

        // The budget is one byte short of full, and writing one more 1-byte file must also be
        // stopped
        let mut total_bytes = MAX_ARCHIVE_TOTAL_BYTES - FILE_ENTRY_BUDGET_COST + 1;
        let mut tiny = std::io::Cursor::new(vec![7u8; 1]);
        let err = SkillService::write_file_within_budget(
            &mut tiny,
            &temp.path().join("tiny"),
            &mut total_bytes,
        )
        .expect_err("a file that would exceed the block budget must be rejected");
        assert!(
            err.to_string().contains("ARCHIVE_TOO_LARGE"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn extract_repo_archive_rejects_path_traversal_entries() {
        let temp = tempdir().expect("tempdir");
        // dest is placed one level deeper, so that escaping one or two levels both land inside
        // temp and can be detected
        let dest = temp.path().join("nested").join("dest");
        fs::create_dir_all(&dest).expect("create dest");

        let bytes = build_zip_with_traversal_entry();
        let archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("archive parses");

        SkillService::extract_repo_archive(archive, &dest).expect("extract must not fail");

        // The valid entry is written to disk normally
        assert!(
            dest.join("SKILL.md").is_file(),
            "legitimate entry should be extracted"
        );
        // Two-level escape: must not be written outside dest
        assert!(
            !temp.path().join("escaped.txt").exists(),
            "zip-slip entry must not escape dest (temp root)"
        );
        assert!(
            !temp.path().join("nested").join("escaped.txt").exists(),
            "zip-slip entry must not escape dest (parent dir)"
        );
        // One-level escape: the kind enclosed_name() lets through, which the component check must
        // stop
        assert!(
            !temp
                .path()
                .join("nested")
                .join("escaped-one-level.txt")
                .exists(),
            "single-`..` entry must not escape dest (enclosed_name allows it)"
        );
    }

    #[test]
    fn extract_repo_archive_skips_a_symlink_that_contains_itself() {
        // `dir/link -> ..` resolves to exactly the archive root: it **passes** the "target must
        // be inside base" check, because the target is base itself. Without the second
        // self-containment check, copy_dir_recursive(base, base/dir/link) would copy the root
        // into its own subdirectory, seeing the freshly written copy again at each level of
        // recursion, until it ends with an IO error at PATH_MAX.
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            zip.start_file("repo-main/SKILL.md", opts).unwrap();
            zip.write_all(b"---\nname: t\ndescription: d\n---\n")
                .unwrap();
            zip.add_directory("repo-main/dir/", opts).unwrap();
            zip.add_symlink("repo-main/dir/link", "..", opts).unwrap();
            zip.finish().unwrap();
        }

        let temp = tempdir().expect("tempdir");
        let dest = temp.path().join("dest");
        fs::create_dir_all(&dest).expect("create dest");
        let archive = zip::ZipArchive::new(std::io::Cursor::new(buf)).expect("archive parses");

        SkillService::extract_repo_archive(archive, &dest)
            .expect("a self-containing symlink must be skipped, not blow up the extraction");

        assert!(
            dest.join("SKILL.md").is_file(),
            "legitimate entries must still be extracted"
        );
        assert!(
            !dest.join("dir").join("link").exists(),
            "a symlink whose target contains the link itself must not be materialized"
        );
    }

    #[test]
    fn symlink_materialization_is_charged_to_the_archive_budget() {
        // Symlink materialization goes through the second pass, a code path different from the
        // extraction loop. If it did not count against the same budget, "one large file + N
        // symlinks pointing to it" could write N times the bytes while the limit showed
        // compliance the whole time. The budget is preset near the limit here to verify that
        // materialization really is charged.
        let temp = tempdir().expect("tempdir");
        let base = temp.path().join("base");
        fs::create_dir_all(base.join("payload")).expect("create payload dir");
        fs::write(base.join("payload").join("big.bin"), vec![b'x'; 4096]).expect("write payload");

        let symlinks = vec![(base.join("copy"), "payload".to_string())];
        let mut total_bytes = MAX_ARCHIVE_TOTAL_BYTES - 1024;

        let err = SkillService::resolve_symlinks_in_dir(&base, &symlinks, &mut total_bytes)
            .expect_err("materializing 4 KiB with 1 KiB of budget left must fail");
        assert!(
            err.to_string().contains("ARCHIVE_TOO_LARGE"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn symlink_guard_sees_through_unnormalized_link_paths() {
        // `enclosed_name()` does not resolve `..`, so link_path may look like `e/../d/self`. If
        // the guard compared its components literally with the canonicalized target, it would
        // decide "not contained" at the first segment (`e` vs `d`), yet this location is
        // physically inside `d`, and copying `d` into it is exactly a recursive self-copy.
        let temp = tempdir().expect("tempdir");
        let base = temp.path().join("base");
        fs::create_dir_all(base.join("d").join("sub")).expect("create d");
        fs::create_dir_all(base.join("e")).expect("create e");

        let link_path = base.join("e").join("..").join("d").join("self");
        let symlinks = vec![(link_path, ".".to_string())];
        let mut total_bytes = 0u64;

        SkillService::resolve_symlinks_in_dir(&base, &symlinks, &mut total_bytes)
            .expect("a self-containing symlink must be skipped, not blow up the extraction");

        assert!(
            !base.join("d").join("self").exists(),
            "a link that physically lives inside its own target must not be materialized"
        );
    }

    /// A reader that records how many bytes were actually consumed.
    ///
    /// Asserting the return value directly is not enough: there is already a length check at the
    /// end of the function, so with the `take` limit removed it would still return `None` and the
    /// assertion would still pass, while all the harm of a bomb is in the reading process, not in
    /// the return value. Only observing the consumption can really pin down that "the read is
    /// bounded".
    struct CountingReader {
        remaining: u64,
        consumed: u64,
    }

    impl std::io::Read for CountingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.remaining == 0 {
                return Ok(0);
            }
            let n = buf.len().min(self.remaining as usize);
            buf[..n].fill(b'a');
            self.remaining -= n as u64;
            self.consumed += n as u64;
            Ok(n)
        }
    }

    #[test]
    fn read_symlink_target_is_bounded_and_charged() {
        // An entry flagged as a symlink with a huge decompressed stream: make_reader of zip 2.4.2
        // does not truncate at the declared uncompressed_size, so without a limit the whole entry
        // would be read into memory.
        let mut oversized = CountingReader {
            remaining: 8 * 1024 * 1024,
            consumed: 0,
        };
        let mut total_bytes = 0u64;

        let target = SkillService::read_symlink_target(&mut oversized, &mut total_bytes)
            .expect("an oversized target must be skipped, not raise");
        assert!(
            target.is_none(),
            "a target longer than a path can plausibly be must be rejected"
        );
        assert_eq!(total_bytes, 0, "a rejected target must not be charged");
        assert!(
            oversized.consumed <= MAX_SYMLINK_TARGET_BYTES + 1,
            "the read must stop at the cap instead of draining the stream, consumed {}",
            oversized.consumed
        );

        // A normal target is read out as usual and charged
        let mut normal = std::io::Cursor::new(b"../shared".to_vec());
        let target = SkillService::read_symlink_target(&mut normal, &mut total_bytes)
            .expect("a normal target must be read");
        assert_eq!(target.as_deref(), Some("../shared"));
        assert_eq!(total_bytes, 9);
    }

    #[test]
    fn directory_materialization_is_charged_to_the_archive_budget() {
        // An archive made entirely of empty directories writes not a single content byte. If
        // directories were not charged, symlink resolution in the second pass could make the
        // number of directories grow exponentially with depth while the budget reading stayed at
        // 0.
        let temp = tempdir().expect("tempdir");
        let src = temp.path().join("src");
        fs::create_dir_all(src.join("a").join("b")).expect("create tree");

        let mut total_bytes = MAX_ARCHIVE_TOTAL_BYTES - DIRECTORY_BUDGET_COST;
        let err =
            SkillService::copy_dir_within_budget(&src, &temp.path().join("dest"), &mut total_bytes)
                .expect_err("materializing directories past the limit must fail");
        assert!(
            err.to_string().contains("ARCHIVE_TOO_LARGE"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn create_dir_all_charges_every_directory_it_creates() {
        // `create_dir_all` can create all missing parent directories at once, so a single entry
        // name `a/a/…/a/f.txt` can implicitly create several hundred levels. Charging by the
        // number of calls would severely underestimate.
        let temp = tempdir().expect("tempdir");
        let deep = temp.path().join("a").join("b").join("c");

        // The budget only covers two levels, so creating three must be stopped
        let mut total_bytes = MAX_ARCHIVE_TOTAL_BYTES - 2 * DIRECTORY_BUDGET_COST;
        let err = SkillService::create_dir_all_within_budget(&deep, &mut total_bytes)
            .expect_err("creating more directories than the budget allows must fail");
        assert!(
            err.to_string().contains("ARCHIVE_TOO_LARGE"),
            "unexpected error: {err}"
        );
        assert!(
            !deep.exists(),
            "nothing must be created once the budget is exceeded"
        );
    }

    #[test]
    fn extract_local_zip_leaves_no_partial_directory_when_it_fails() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        // scratch is fed only to this one extraction: temporary directories of concurrent tests
        // do not fall into it, so what the "must be empty" assertion observes is exactly the
        // leftovers of this extraction
        let holder = tempdir().expect("tempdir");
        let scratch = tempdir().expect("tempdir");

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            // `x` is first written as a file, then required to be used as a directory:
            // create_dir_all is bound to fail, and this failure happens after the temporary
            // directory has been created and something has already been written into it
            zip.start_file("x", opts).unwrap();
            zip.write_all(b"i am a file").unwrap();
            zip.start_file("x/y", opts).unwrap();
            zip.write_all(b"and my parent is not a directory").unwrap();
            zip.finish().unwrap();
        }
        let zip_path = holder.path().join("collide.zip");
        fs::write(&zip_path, &buf).expect("write zip");

        let result = SkillService::extract_local_zip_in(&zip_path, scratch.path());

        assert!(
            result.is_err(),
            "the fixture must actually fail after the temp dir exists"
        );
        let leftovers: Vec<_> = fs::read_dir(scratch.path())
            .expect("read scratch")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        assert!(
            leftovers.is_empty(),
            "a failed extraction must not leave a partial directory behind: {leftovers:?}"
        );
    }

    #[test]
    fn extract_local_zip_hands_back_a_guard_that_owns_the_tree() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        // After a successful extraction the caller still goes through a long chain of `?` (scan /
        // get the SSOT / copy / write to the database / sync). It used to return a bare PathBuf,
        // with cleanup relying on a hand-written remove_dir_all at every exit, and in practice
        // more than one was missing (copy_dir_recursive and save_skill in install_from_zip,
        // copy_dir_recursive in update_skill, and scan_dir_recursive in fetch_repo_skills would
        // all leak).
        let holder = tempdir().expect("tempdir");
        let scratch = tempdir().expect("tempdir");

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            zip.start_file("s/SKILL.md", opts).unwrap();
            zip.write_all(b"# skill").unwrap();
            zip.finish().unwrap();
        }
        let zip_path = holder.path().join("ok.zip");
        fs::write(&zip_path, &buf).expect("write zip");

        let extracted = SkillService::extract_local_zip_in(&zip_path, scratch.path())
            .expect("extract must succeed");
        assert!(
            extracted.path().join("s").join("SKILL.md").exists(),
            "the fixture must actually extract something worth cleaning up"
        );

        // Simulate the caller returning early at any downstream `?`
        drop(extracted);

        let leftovers: Vec<_> = fs::read_dir(scratch.path())
            .expect("read scratch")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        assert!(
            leftovers.is_empty(),
            "dropping the extraction result must take the whole tree with it: {leftovers:?}"
        );
    }

    #[test]
    fn extract_local_zip_rejects_dot_dot_entries() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            zip.add_directory("d/", opts).unwrap();
            zip.add_directory("e/", opts).unwrap();
            // The net depth is non-negative, so enclosed_name() lets it through; the unresolved
            // `..` would put it inside d
            zip.start_file("e/../d/leaked.txt", opts).unwrap();
            zip.write_all(b"x").unwrap();
            zip.finish().unwrap();
        }

        let temp = tempdir().expect("tempdir");
        let zip_path = temp.path().join("dots.zip");
        fs::write(&zip_path, &buf).expect("write zip");

        let extracted = SkillService::extract_local_zip(&zip_path).expect("extract must not fail");
        assert!(
            !extracted.path().join("d").join("leaked.txt").exists(),
            "an entry with an unresolved `..` must be skipped, not silently relocated"
        );
    }

    #[test]
    fn extract_local_zip_rejects_too_many_entries() {
        // A local ZIP goes through a different extractor, and the entry limit had once been added
        // only to the remote archive path.
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            for i in 0..(MAX_ARCHIVE_ENTRIES + 1) {
                zip.start_file(format!("f{i}"), opts).unwrap();
                zip.write_all(b"x").unwrap();
            }
            zip.finish().unwrap();
        }

        let temp = tempdir().expect("tempdir");
        let zip_path = temp.path().join("bomb.zip");
        fs::write(&zip_path, &buf).expect("write zip");

        let err = SkillService::extract_local_zip(&zip_path)
            .expect_err("entry count over the limit must be rejected for local ZIPs too");
        assert!(
            err.to_string().contains("ARCHIVE_TOO_MANY_ENTRIES"),
            "unexpected error: {err}"
        );
    }

    fn write_skill(dir: &Path, name: &str) {
        fs::create_dir_all(dir).expect("create skill dir");
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Test skill\n---\n"),
        )
        .expect("write SKILL.md");
    }

    #[test]
    #[serial_test::serial]
    fn pi_skill_state_follows_native_directory_presence() {
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let mut skill = poisoned_skill("owner/repo:skill", "test-skill");
        skill.apps.pi = true;
        db.save_skill(&skill).expect("save skill");

        let installed = SkillService::get_all_installed(&db).expect("read skills");
        assert!(!installed[0].apps.pi, "a DB flag must not activate Pi");

        write_skill(
            &SkillService::get_ssot_dir().unwrap().join("test-skill"),
            "test",
        );
        SkillService::toggle_app(&db, &skill.id, &AppType::Pi, true).expect("enable Pi skill");
        assert!(SkillService::get_all_installed(&db).unwrap()[0].apps.pi);

        SkillService::toggle_app(&db, &skill.id, &AppType::Pi, false).expect("disable Pi skill");
        assert!(!SkillService::get_all_installed(&db).unwrap()[0].apps.pi);
    }

    #[test]
    #[serial_test::serial]
    fn pi_skill_toggle_preserves_a_same_name_external_directory() {
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        write_skill(
            &SkillService::get_ssot_dir().unwrap().join("test-skill"),
            "managed",
        );
        let pi_skill = SkillService::get_app_skills_dir(&AppType::Pi)
            .unwrap()
            .join("test-skill");
        write_skill(&pi_skill, "external");

        let enable = SkillService::toggle_app(&db, &skill.id, &AppType::Pi, true);
        assert!(
            enable.is_err(),
            "enable must not overwrite external content"
        );
        assert!(fs::read_to_string(pi_skill.join("SKILL.md"))
            .unwrap()
            .contains("external"));

        let disable = SkillService::toggle_app(&db, &skill.id, &AppType::Pi, false);
        assert!(disable.is_err(), "disable must not delete external content");
        assert!(pi_skill.join("SKILL.md").exists());
    }

    #[test]
    #[serial_test::serial]
    fn pi_install_conflict_is_rejected_before_persisting() {
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        write_skill(
            &SkillService::get_ssot_dir().unwrap().join("test-skill"),
            "managed",
        );
        let pi_skill = SkillService::get_app_skills_dir(&AppType::Pi)
            .unwrap()
            .join("test-skill");
        write_skill(&pi_skill, "external");

        let result = SkillService::persist_and_sync_new_skill(&db, &skill, &AppType::Pi);

        assert!(result.is_err());
        assert!(db
            .get_installed_skill(&skill.id)
            .expect("read skill")
            .is_none());
        assert!(fs::read_to_string(pi_skill.join("SKILL.md"))
            .expect("read external skill")
            .contains("external"));
    }

    #[test]
    #[serial_test::serial]
    fn mcode_unmanaged_copy_survives_sync_migration_and_uninstall() {
        let temp = tempdir().unwrap();
        let _home = TestHomeGuard::set(temp.path());
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
        let db = Arc::new(Database::memory().unwrap());
        let mut skill = poisoned_skill("owner/repo:skill", "test-skill");
        skill.apps.claude = true;
        db.save_skill(&skill).unwrap();
        let source = SkillService::get_ssot_dir().unwrap().join(&skill.directory);
        let native = SkillService::get_app_skills_dir(&AppType::Mcode)
            .unwrap()
            .join(&skill.directory);
        write_skill(&source, "same-content");
        SkillService::copy_dir_recursive(&source, &native).unwrap();
        let original = fs::read(native.join("SKILL.md")).unwrap();
        SkillService::sync_to_app(&db, &AppType::Mcode).unwrap();
        assert_eq!(fs::read(native.join("SKILL.md")).unwrap(), original);
        SkillService::migrate_storage(&db, SkillStorageLocation::Unified).unwrap();
        assert_eq!(fs::read(native.join("SKILL.md")).unwrap(), original);
        SkillService::uninstall(&db, &skill.id).unwrap();
        assert_eq!(fs::read(native.join("SKILL.md")).unwrap(), original);
    }

    #[test]
    #[cfg(unix)]
    #[serial_test::serial]
    fn mcode_imported_external_symlink_can_toggle_without_changing_its_source() {
        let temp = tempdir().unwrap();
        let _home = TestHomeGuard::set(temp.path());
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
        let db = Arc::new(Database::memory().unwrap());
        let external = temp.path().join("external-skill");
        write_skill(&external, "external");
        let original = fs::read(external.join("SKILL.md")).unwrap();
        let native = SkillService::get_app_skills_dir(&AppType::Mcode)
            .unwrap()
            .join("test-skill");
        fs::create_dir_all(native.parent().unwrap()).unwrap();
        SkillService::create_symlink(&external, &native).unwrap();
        let imported = SkillService::import_from_apps(
            &db,
            vec![ImportSkillSelection {
                directory: "test-skill".into(),
                apps: SkillApps {
                    mcode: true,
                    ..Default::default()
                },
            }],
        )
        .unwrap();
        assert!(SkillService::paths_alias(
            &native,
            &SkillService::get_ssot_dir().unwrap().join("test-skill")
        ));
        SkillService::toggle_app(&db, &imported[0].id, &AppType::Mcode, false).unwrap();
        assert!(!native.exists());
        assert_eq!(fs::read(external.join("SKILL.md")).unwrap(), original);
        SkillService::toggle_app(&db, &imported[0].id, &AppType::Mcode, true).unwrap();
        assert_eq!(fs::read(native.join("SKILL.md")).unwrap(), original);

        SkillService::remove_path(&native).unwrap();
        SkillService::create_symlink(&external, &native).unwrap();
        write_skill(
            &SkillService::get_ssot_dir().unwrap().join("test-skill"),
            "different",
        );
        let empty_db = Arc::new(Database::memory().unwrap());
        assert!(SkillService::import_from_apps(
            &empty_db,
            vec![ImportSkillSelection {
                directory: "test-skill".into(),
                apps: SkillApps {
                    mcode: true,
                    ..Default::default()
                },
            }],
        )
        .is_err());
        assert!(empty_db.get_all_installed_skills().unwrap().is_empty());
        assert!(SkillService::paths_alias(&native, &external));
        assert_eq!(fs::read(external.join("SKILL.md")).unwrap(), original);
    }

    #[test]
    #[serial_test::serial]
    fn mcode_import_checks_native_copies_and_deploys_selected_skills() {
        for native_content in [None, Some("shared"), Some("different")] {
            let temp = tempdir().unwrap();
            let _home = TestHomeGuard::set(temp.path());
            let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
            let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
            let db = Arc::new(Database::memory().unwrap());
            let claude = SkillService::get_app_skills_dir(&AppType::Claude)
                .unwrap()
                .join("test-skill");
            let native = SkillService::get_app_skills_dir(&AppType::Mcode)
                .unwrap()
                .join("test-skill");
            write_skill(&claude, "shared");
            if let Some(content) = native_content {
                write_skill(&native, content);
            }
            let imported = SkillService::import_from_apps(
                &db,
                vec![ImportSkillSelection {
                    directory: "test-skill".into(),
                    apps: SkillApps {
                        mcode: true,
                        ..Default::default()
                    },
                }],
            );
            if native_content == Some("different") {
                assert!(imported.is_err());
                assert!(db.get_all_installed_skills().unwrap().is_empty());
                assert!(fs::read_to_string(native.join("SKILL.md"))
                    .unwrap()
                    .contains("different"));
            } else {
                let imported = imported.unwrap();
                assert!(imported[0].apps.mcode);
                assert_eq!(
                    fs::read(native.join("SKILL.md")).unwrap(),
                    fs::read(claude.join("SKILL.md")).unwrap()
                );
                SkillService::toggle_app(&db, &imported[0].id, &AppType::Mcode, false).unwrap();
                assert!(!native.exists());
            }
            assert!(fs::read_to_string(claude.join("SKILL.md"))
                .unwrap()
                .contains("shared"));
        }
    }

    #[test]
    #[serial_test::serial]
    fn mcode_skill_import_continues_after_a_conflicting_copy() {
        let temp = tempdir().unwrap();
        let _home = TestHomeGuard::set(temp.path());
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
        let db = Arc::new(Database::memory().unwrap());
        let native = SkillService::get_app_skills_dir(&AppType::Mcode).unwrap();
        write_skill(
            &SkillService::get_ssot_dir().unwrap().join("conflict"),
            "managed",
        );
        write_skill(&native.join("conflict"), "external");
        write_skill(&native.join("valid"), "valid");
        let selections = ["conflict", "valid"]
            .into_iter()
            .map(|directory| ImportSkillSelection {
                directory: directory.into(),
                apps: SkillApps {
                    mcode: true,
                    ..Default::default()
                },
            })
            .collect();
        let error = SkillService::import_from_apps(&db, selections)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Imported 1 Skills"));
        assert!(error.contains("conflict"));
        let installed = db.get_all_installed_skills().unwrap();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].directory, "valid");
        assert!(installed[0].apps.mcode);
        assert!(fs::read_to_string(native.join("conflict/SKILL.md"))
            .unwrap()
            .contains("external"));
    }

    #[test]
    #[serial_test::serial]
    fn import_deploys_the_skill_to_selected_apps_that_do_not_have_it() {
        let temp = tempdir().unwrap();
        let _home = TestHomeGuard::set(temp.path());
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
        let db = Arc::new(Database::memory().unwrap());
        let app_copy = |app: AppType| {
            SkillService::get_app_skills_dir(&app)
                .unwrap()
                .join("test-skill")
        };
        // Found only in Claude, with Codex and Gemini additionally ticked during import.
        write_skill(&app_copy(AppType::Claude), "found-in-claude");

        let imported = SkillService::import_from_apps(
            &db,
            vec![ImportSkillSelection {
                directory: "test-skill".into(),
                apps: SkillApps {
                    claude: true,
                    codex: true,
                    gemini: true,
                    ..Default::default()
                },
            }],
        )
        .unwrap();

        assert!(imported[0].apps.codex && imported[0].apps.gemini);
        for app in [AppType::Codex, AppType::Gemini] {
            assert!(
                fs::read_to_string(app_copy(app.clone()).join("SKILL.md"))
                    .unwrap()
                    .contains("found-in-claude"),
                "{app:?} must have the skill right after import"
            );
        }
        // Apps that are not ticked are not written; the place where it was found is left as it is
        // (still a real directory, not replaced with a link).
        assert!(!app_copy(AppType::OpenCode).exists());
        assert!(!SkillService::is_symlink(&app_copy(AppType::Claude)));
    }

    #[test]
    #[serial_test::serial]
    fn import_does_not_record_an_app_the_skill_could_not_be_deployed_to() {
        let temp = tempdir().unwrap();
        let _home = TestHomeGuard::set(temp.path());
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
        let db = Arc::new(Database::memory().unwrap());
        write_skill(
            &SkillService::get_app_skills_dir(&AppType::Claude)
                .unwrap()
                .join("test-skill"),
            "found-in-claude",
        );
        // The Codex skills path is occupied by a file, so the directory cannot be created.
        let codex_skills = SkillService::get_app_skills_dir(&AppType::Codex).unwrap();
        fs::create_dir_all(codex_skills.parent().unwrap()).unwrap();
        fs::write(&codex_skills, "not a directory").unwrap();

        let error = SkillService::import_from_apps(
            &db,
            vec![ImportSkillSelection {
                directory: "test-skill".into(),
                apps: SkillApps {
                    claude: true,
                    codex: true,
                    ..Default::default()
                },
            }],
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains("Imported 1 Skills"), "{error}");
        assert!(error.contains("test-skill (codex)"), "{error}");
        let installed = db.get_all_installed_skills().unwrap();
        assert_eq!(installed.len(), 1);
        assert!(installed[0].apps.claude);
        assert!(!installed[0].apps.codex);
    }

    #[tokio::test]
    #[ignore = "downloads a real upstream Skill to verify the complete update workflow"]
    #[serial_test::serial]
    async fn mcode_copy_updates_and_disables_without_losing_external_changes() {
        let temp = tempdir().unwrap();
        let _home = TestHomeGuard::set(temp.path());
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let db = Arc::new(Database::memory().unwrap());
        let mut skill = poisoned_skill("anthropics/skills:algorithmic-art", "algorithmic-art");
        skill.repo_owner = Some("anthropics".into());
        skill.repo_name = Some("skills".into());
        skill.repo_branch = Some("main".into());
        skill.apps.mcode = true;
        db.save_skill(&skill).unwrap();
        let source = SkillService::get_ssot_dir().unwrap().join(&skill.directory);
        let destination = SkillService::get_app_skills_dir(&AppType::Mcode)
            .unwrap()
            .join(&skill.directory);
        write_skill(&source, "old");
        SkillService::copy_dir_recursive(&source, &destination).unwrap();
        SkillService::new()
            .update_skill(&db, &skill.id)
            .await
            .unwrap();
        assert_eq!(
            SkillService::compute_dir_hash(&source).unwrap(),
            SkillService::compute_dir_hash(&destination).unwrap()
        );
        assert!(!fs::read_to_string(destination.join("SKILL.md"))
            .unwrap()
            .contains("name: old"));
        fs::write(destination.join("local.txt"), "user-owned").unwrap();
        assert!(SkillService::toggle_app(&db, &skill.id, &AppType::Mcode, false).is_err());
        fs::remove_file(destination.join("local.txt")).unwrap();
        SkillService::toggle_app(&db, &skill.id, &AppType::Mcode, false).unwrap();
        assert!(!destination.exists());
        assert!(
            !db.get_installed_skill(&skill.id)
                .unwrap()
                .unwrap()
                .apps
                .mcode
        );
    }

    #[test]
    #[serial_test::serial]
    fn mcode_skill_update_rolls_back_deployments_when_database_is_read_only() {
        for symlink in [false, true] {
            let temp = tempdir().unwrap();
            let _home = TestHomeGuard::set(temp.path());
            let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
            let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
            let db = Arc::new(Database::memory().unwrap());
            let mut skill = poisoned_skill("test-skill", "test-skill");
            skill.apps.mcode = true;
            skill.apps.pi = true;
            db.save_skill(&skill).unwrap();
            let ssot = SkillService::get_ssot_dir().unwrap().join(&skill.directory);
            let source = temp.path().join("download");
            write_skill(&ssot, "old");
            write_skill(&source, "new");
            let mut deployments = Vec::new();
            for app in [AppType::Pi, AppType::Mcode] {
                let native = SkillService::get_app_skills_dir(&app)
                    .unwrap()
                    .join(&skill.directory);
                if symlink {
                    fs::create_dir_all(native.parent().unwrap()).unwrap();
                    let result = SkillService::create_symlink(&ssot, &native);
                    #[cfg(windows)]
                    if result.is_err() {
                        return; // Windows may not permit directory symlinks.
                    }
                    result.unwrap();
                } else {
                    SkillService::copy_dir_recursive(&ssot, &native).unwrap();
                }
                let deployment =
                    SkillService::inspect_pi_skill_destination(&ssot, &native, &skill.directory)
                        .unwrap()
                        .unwrap();
                deployments.push((native, deployment));
            }
            let mut updated = skill.clone();
            updated.name = "new".into();
            updated.content_hash = Some(SkillService::compute_dir_hash(&source).unwrap());
            db.conn
                .lock()
                .unwrap()
                .execute_batch("PRAGMA query_only = ON")
                .unwrap();
            assert!(SkillService::update_mcode_skill_files(
                &source,
                &ssot,
                &skill.directory,
                &deployments,
                || SkillService::persist_updated_skill_metadata(&db, &updated),
            )
            .is_err());
            assert_eq!(
                db.get_installed_skill(&skill.id).unwrap().unwrap().name,
                skill.name
            );
            assert!(fs::read_to_string(ssot.join("SKILL.md"))
                .unwrap()
                .contains("name: old"));
            for (native, _) in &deployments {
                assert_eq!(SkillService::is_symlink(native), symlink);
                SkillService::ensure_pi_skill_destination_matches(&ssot, native, &skill.directory)
                    .unwrap();
            }
            db.conn
                .lock()
                .unwrap()
                .execute_batch("PRAGMA query_only = OFF")
                .unwrap();
            SkillService::update_mcode_skill_files(
                &source,
                &ssot,
                &skill.directory,
                &deployments,
                || SkillService::persist_updated_skill_metadata(&db, &updated),
            )
            .unwrap();
            assert_eq!(
                db.get_installed_skill(&skill.id).unwrap().unwrap().name,
                "new"
            );
            for (native, _) in &deployments {
                assert_eq!(SkillService::is_symlink(native), symlink);
                SkillService::ensure_pi_skill_destination_matches(&ssot, native, &skill.directory)
                    .unwrap();
            }
            SkillService::uninstall(&db, &skill.id).unwrap();
            assert!(!ssot.exists());
            assert!(deployments.iter().all(|(native, _)| !native.exists()));
        }
    }

    #[cfg(unix)]
    #[test]
    #[serial_test::serial]
    fn mcode_skill_update_can_retry_after_native_directory_write_failure() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempdir().unwrap();
        let _home = TestHomeGuard::set(temp.path());
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let ssot = SkillService::get_ssot_dir().unwrap().join("test-skill");
        let source = temp.path().join("download");
        let native = SkillService::get_app_skills_dir(&AppType::Mcode)
            .unwrap()
            .join("test-skill");
        write_skill(&ssot, "old");
        write_skill(&source, "new");
        SkillService::copy_dir_recursive(&ssot, &native).unwrap();
        let deployment = SkillService::inspect_pi_skill_destination(&ssot, &native, "test-skill")
            .unwrap()
            .unwrap();
        let deployments = vec![(native.clone(), deployment)];
        let parent = native.parent().unwrap();
        let original_permissions = fs::metadata(parent).unwrap().permissions();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
        let result: Result<()> = SkillService::update_mcode_skill_files(
            &source,
            &ssot,
            "test-skill",
            &deployments,
            || panic!("failed native staging must not commit metadata"),
        );
        fs::set_permissions(parent, original_permissions).unwrap();
        assert!(result.is_err());
        assert!(fs::read_to_string(ssot.join("SKILL.md"))
            .unwrap()
            .contains("name: old"));
        SkillService::ensure_pi_skill_destination_matches(&ssot, &native, "test-skill").unwrap();
        SkillService::update_mcode_skill_files(&source, &ssot, "test-skill", &deployments, || {
            Ok(())
        })
        .unwrap();
        assert!(fs::read_to_string(native.join("SKILL.md"))
            .unwrap()
            .contains("name: new"));
    }

    #[test]
    fn managed_pi_copy_refreshes_from_its_expected_old_content() {
        let temp = tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let destination = temp.path().join("pi-skill");
        write_skill(&source, "old");
        SkillService::copy_dir_recursive(&source, &destination).expect("seed managed copy");

        let deployment =
            SkillService::inspect_pi_skill_destination(&source, &destination, "test-skill")
                .expect("inspect managed copy")
                .expect("managed deployment");

        fs::remove_dir_all(&source).expect("replace old source");
        write_skill(&source, "new");
        SkillService::refresh_pi_skill_destination(
            &source,
            &destination,
            "test-skill",
            &deployment,
        )
        .expect("refresh managed copy");

        assert!(fs::read_to_string(destination.join("SKILL.md"))
            .expect("read refreshed copy")
            .contains("name: new"));
    }

    #[test]
    fn managed_pi_copy_rejects_hidden_native_changes() {
        let temp = tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let destination = temp.path().join("pi-skill");
        write_skill(&source, "old");
        SkillService::copy_dir_recursive(&source, &destination).expect("seed managed copy");
        let deployment =
            SkillService::inspect_pi_skill_destination(&source, &destination, "test-skill")
                .expect("inspect managed copy")
                .expect("managed deployment");

        fs::write(destination.join(".env"), "user-owned").expect("add hidden native file");
        fs::remove_dir_all(&source).expect("replace old source");
        write_skill(&source, "new");

        let result = SkillService::refresh_pi_skill_destination(
            &source,
            &destination,
            "test-skill",
            &deployment,
        );
        assert!(
            result.is_err(),
            "hidden native changes must block replacement"
        );
        assert_eq!(
            fs::read_to_string(destination.join(".env")).expect("read hidden native file"),
            "user-owned"
        );
    }

    #[test]
    #[serial_test::serial]
    fn importing_a_native_pi_skill_returns_its_derived_active_state() {
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let pi_skill = SkillService::get_app_skills_dir(&AppType::Pi)
            .unwrap()
            .join("native-skill");
        write_skill(&pi_skill, "native");

        let imported = SkillService::import_from_apps(
            &db,
            vec![ImportSkillSelection {
                directory: "native-skill".to_string(),
                apps: SkillApps::default(),
            }],
        )
        .expect("import native Pi skill");

        assert_eq!(imported.len(), 1);
        assert!(imported[0].apps.pi);
        assert!(SkillService::get_all_installed(&db).unwrap()[0].apps.pi);
    }

    #[test]
    #[serial_test::serial]
    fn uninstall_preserves_an_external_pi_skill_and_removes_the_managed_record() {
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let source = SkillService::get_ssot_dir().unwrap().join("test-skill");
        write_skill(&source, "managed");
        let pi_skill = SkillService::get_app_skills_dir(&AppType::Pi)
            .unwrap()
            .join("test-skill");
        write_skill(&pi_skill, "external");

        let result = SkillService::uninstall(&db, &skill.id).expect("uninstall managed record");

        assert!(!source.exists(), "managed source must be removed");
        assert!(db
            .get_installed_skill(&skill.id)
            .expect("query skill")
            .is_none());
        assert_eq!(
            result.preserved_pi_path,
            Some(pi_skill.to_string_lossy().to_string())
        );
        assert!(result.pi_cleanup_incomplete);
        assert!(fs::read_to_string(pi_skill.join("SKILL.md"))
            .expect("read external skill")
            .contains("name: external"));
    }

    #[test]
    #[serial_test::serial]
    fn mcode_uninstall_keeps_modified_copy_and_record_until_cleanup_succeeds() {
        let temp = tempdir().unwrap();
        let _home = TestHomeGuard::set(temp.path());
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
        let db = Arc::new(Database::memory().unwrap());
        let mut skill = poisoned_skill("owner/repo:skill", "test-skill");
        skill.apps.mcode = true;
        db.save_skill(&skill).unwrap();
        let source = SkillService::get_ssot_dir().unwrap().join("test-skill");
        let native = SkillService::get_app_skills_dir(&AppType::Mcode)
            .unwrap()
            .join("test-skill");
        write_skill(&source, "managed");
        SkillService::copy_dir_recursive(&source, &native).unwrap();
        fs::write(native.join("local.txt"), "user changes").unwrap();
        assert!(SkillService::uninstall(&db, &skill.id).is_err());
        assert!(db.get_installed_skill(&skill.id).unwrap().is_some());
        assert!(source.join("SKILL.md").exists());
        assert_eq!(
            fs::read_to_string(native.join("local.txt")).unwrap(),
            "user changes"
        );
        fs::remove_file(native.join("local.txt")).unwrap();
        SkillService::uninstall(&db, &skill.id).unwrap();
        assert!(db.get_installed_skill(&skill.id).unwrap().is_none());
        assert!(!native.exists());
        assert!(!source.exists());
    }

    #[test]
    #[serial_test::serial]
    fn uninstall_does_not_remove_a_preserved_pi_skill_through_another_app() {
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir =
            crate::pi_config::test_support::TestAgentDir::at(&temp.path().join(".claude"));

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let source = SkillService::get_ssot_dir().unwrap().join("test-skill");
        write_skill(&source, "managed");
        let shared_skill = SkillService::get_app_skills_dir(&AppType::Pi)
            .unwrap()
            .join("test-skill");
        assert_eq!(
            shared_skill,
            SkillService::get_app_skills_dir(&AppType::Claude)
                .unwrap()
                .join("test-skill")
        );
        write_skill(&shared_skill, "external");

        let result = SkillService::uninstall(&db, &skill.id).expect("uninstall managed record");

        assert!(!source.exists(), "managed source must be removed");
        assert_eq!(
            result.preserved_pi_path,
            Some(shared_skill.to_string_lossy().to_string())
        );
        assert!(result.pi_cleanup_incomplete);
        assert!(fs::read_to_string(shared_skill.join("SKILL.md"))
            .expect("read shared external skill")
            .contains("name: external"));
        assert!(db
            .get_installed_skill(&skill.id)
            .expect("query skill")
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    #[serial_test::serial]
    fn uninstall_preserves_a_dangling_pi_link_through_an_aliased_app_root() {
        use std::os::unix::fs::symlink;

        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let shared_agent = temp.path().join("shared-agent");
        fs::create_dir_all(shared_agent.join("skills")).expect("create shared skills root");
        symlink(&shared_agent, temp.path().join(".claude")).expect("alias Claude root");
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::at(&shared_agent);

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let source = SkillService::get_ssot_dir().unwrap().join("test-skill");
        write_skill(&source, "managed");
        let pi_skill = shared_agent.join("skills").join("test-skill");
        symlink(temp.path().join("missing-target"), &pi_skill).expect("dangling Pi link");

        let result = SkillService::uninstall(&db, &skill.id).expect("uninstall managed record");

        assert_eq!(
            result.preserved_pi_path,
            Some(pi_skill.to_string_lossy().to_string())
        );
        assert!(result.pi_cleanup_incomplete);
        assert!(
            SkillService::is_symlink(&pi_skill),
            "the aliased application cleanup must not remove the preserved link"
        );
        assert!(!source.exists());
    }

    #[test]
    fn pi_uninstall_rechecks_a_destination_created_after_preflight() {
        let temp = tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let destination = temp.path().join("pi-skill");
        write_skill(&source, "managed");
        assert!(
            SkillService::inspect_pi_skill_destination(&source, &destination, "test-skill")
                .expect("inspect absent destination")
                .is_none()
        );

        SkillService::copy_dir_recursive(&source, &destination)
            .expect("simulate concurrent Pi sync");
        SkillService::remove_verified_pi_destination(&source, &destination, "test-skill")
            .expect("remove destination created after preflight");

        assert!(!destination.exists());
    }

    #[test]
    #[serial_test::serial]
    fn uninstall_keeps_ssot_when_it_contains_a_preserved_pi_skill() {
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let source = SkillService::get_ssot_dir().unwrap().join("test-skill");
        write_skill(&source, "managed");
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::at(&source.join("pi-agent"));
        let pi_skill = SkillService::get_app_skills_dir(&AppType::Pi)
            .unwrap()
            .join("test-skill");
        write_skill(&pi_skill, "external");

        let result = SkillService::uninstall(&db, &skill.id).expect("uninstall managed record");

        assert!(result.backup_path.is_none());
        assert_eq!(
            result.preserved_pi_path,
            Some(pi_skill.to_string_lossy().to_string())
        );
        assert!(result.pi_cleanup_incomplete);
        assert!(source.exists(), "the preserved path is nested under SSOT");
        assert!(pi_skill.exists(), "the external Pi skill must remain");
        assert!(db
            .get_installed_skill(&skill.id)
            .expect("query skill")
            .is_none());
    }

    #[test]
    #[serial_test::serial]
    fn uninstall_with_a_missing_source_does_not_backup_or_delete_the_pi_directory() {
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let pi_skill = SkillService::get_app_skills_dir(&AppType::Pi)
            .unwrap()
            .join("test-skill");
        write_skill(&pi_skill, "external");

        let result = SkillService::uninstall(&db, &skill.id).expect("uninstall missing source");

        assert!(result.backup_path.is_none());
        assert_eq!(
            result.preserved_pi_path,
            Some(pi_skill.to_string_lossy().to_string())
        );
        assert!(result.pi_cleanup_incomplete);
        assert!(pi_skill.join("SKILL.md").exists());
        assert!(db
            .get_installed_skill(&skill.id)
            .expect("query skill")
            .is_none());
    }

    #[test]
    #[serial_test::serial]
    fn uninstall_treats_an_aliased_pi_root_as_the_ssot() {
        let _location = StorageLocationGuard::set(SkillStorageLocation::Unified);
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir =
            crate::pi_config::test_support::TestAgentDir::at(&temp.path().join(".agents"));

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let source = SkillService::get_ssot_dir().unwrap().join("test-skill");
        write_skill(&source, "managed");

        let result = SkillService::uninstall(&db, &skill.id).expect("uninstall aliased skill");

        assert!(!source.exists());
        assert!(result.preserved_pi_path.is_none());
        assert!(!result.pi_cleanup_incomplete);
        assert!(db
            .get_installed_skill(&skill.id)
            .expect("query skill")
            .is_none());
    }

    #[test]
    #[serial_test::serial]
    fn uninstall_warns_when_the_pi_root_cannot_be_resolved() {
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir =
            crate::pi_config::test_support::TestAgentDir::at(Path::new("relative/pi-agent"));

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let source = SkillService::get_ssot_dir().unwrap().join("test-skill");
        write_skill(&source, "managed");

        let result =
            SkillService::uninstall(&db, &skill.id).expect("uninstall with invalid Pi root");

        assert!(!source.exists());
        assert!(result.preserved_pi_path.is_none());
        assert!(result.pi_cleanup_incomplete);
        assert!(db
            .get_installed_skill(&skill.id)
            .expect("query skill")
            .is_none());
    }

    /// CC_SWITCH_TEST_HOME isolation guard (mutual exclusion between serial tests is guaranteed by
    /// #[serial]; the guard only takes care of restoring the original value after the test ends).
    struct TestHomeGuard(Option<std::ffi::OsString>);
    impl TestHomeGuard {
        fn set(home: &Path) -> Self {
            let guard = Self(std::env::var_os("CC_SWITCH_TEST_HOME"));
            std::env::set_var("CC_SWITCH_TEST_HOME", home);
            guard
        }
    }
    impl Drop for TestHomeGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => std::env::set_var("CC_SWITCH_TEST_HOME", value),
                None => std::env::remove_var("CC_SWITCH_TEST_HOME"),
            }
        }
    }

    struct StorageLocationGuard(SkillStorageLocation);
    impl StorageLocationGuard {
        fn set(location: SkillStorageLocation) -> Self {
            let previous = crate::settings::get_skill_storage_location();
            crate::settings::set_skill_storage_location(location)
                .expect("set test skill storage location");
            Self(previous)
        }
    }
    impl Drop for StorageLocationGuard {
        fn drop(&mut self) {
            let _ = crate::settings::set_skill_storage_location(self.0);
        }
    }

    fn poisoned_skill(id: &str, directory: &str) -> InstalledSkill {
        InstalledSkill {
            id: id.to_string(),
            name: "poisoned".to_string(),
            description: None,
            directory: directory.to_string(),
            repo_owner: None,
            repo_name: None,
            repo_branch: None,
            readme_url: None,
            apps: SkillApps::default(),
            installed_at: 0,
            content_hash: None,
            updated_at: 0,
        }
    }

    #[test]
    fn persist_updated_skill_metadata_uses_database_apps() {
        let db = Arc::new(Database::memory().expect("memory db"));
        let mut installed = poisoned_skill("owner/repo:skill", "skill");
        installed.name = "old name".to_string();
        installed.apps = SkillApps::only(&AppType::Claude);
        db.save_skill(&installed).expect("seed skill");

        // Simulate the user switching the Skill from Claude to Codex during the download. The
        // metadata about to be written still carries the old apps snapshot from when the download
        // started.
        let authoritative_apps = SkillApps::only(&AppType::Codex);
        db.update_skill_apps(&installed.id, &authoritative_apps)
            .expect("toggle apps");

        let mut updated_metadata = installed.clone();
        updated_metadata.name = "new name".to_string();
        updated_metadata.content_hash = Some("new hash".to_string());
        updated_metadata.updated_at = 42;

        let persisted = SkillService::persist_updated_skill_metadata(&db, &updated_metadata)
            .expect("persist metadata");

        assert_eq!(persisted.name, "new name");
        assert_eq!(persisted.content_hash.as_deref(), Some("new hash"));
        assert_eq!(persisted.updated_at, 42);
        assert_eq!(persisted.apps, authoritative_apps);
        assert_eq!(
            db.get_installed_skill(&installed.id)
                .expect("query skill")
                .expect("skill remains installed")
                .apps,
            authoritative_apps
        );
    }

    #[test]
    fn persist_updated_skill_metadata_does_not_restore_uninstalled_skill() {
        let db = Arc::new(Database::memory().expect("memory db"));
        let installed = poisoned_skill("owner/repo:skill", "skill");
        db.save_skill(&installed).expect("seed skill");

        // Simulate the uninstall completing during the download, after which the old update task
        // tries to save to the database.
        assert!(db.delete_skill(&installed.id).expect("uninstall skill"));

        let mut updated_metadata = installed.clone();
        updated_metadata.name = "downloaded update".to_string();
        let err = SkillService::persist_updated_skill_metadata(&db, &updated_metadata)
            .expect_err("an uninstalled skill must not be restored");

        assert!(
            err.to_string().contains("Skill no longer installed"),
            "unexpected error: {err}"
        );
        assert!(db
            .get_installed_skill(&installed.id)
            .expect("query skill")
            .is_none());
    }

    #[test]
    fn require_valid_directory_accepts_single_segment_names_only() {
        assert_eq!(
            SkillService::require_valid_directory("my-skill").expect("valid name"),
            "my-skill"
        );
        for bad in [
            "..",
            "../..",
            "../../etc",
            "a/b",
            "a\\b",
            "",
            ".hidden",
            "C:\\evil",
            "/etc",
        ] {
            assert!(
                SkillService::require_valid_directory(bad).is_err(),
                "must reject: {bad:?}"
            );
        }
    }

    #[test]
    fn local_hash_for_update_check_ignores_cached_hash_when_dir_missing() {
        // The scene after restoring a database backup on a new machine: content_hash is still in
        // the database but the SSOT directory is gone. The cache must be ignored and None
        // returned, so that the Skill goes into the update list and the files can be rebuilt;
        // trusting the cache would make the UI show 「无更新」 (no updates) and permanently hide the
        // missing state.
        let ssot = tempdir().expect("tempdir");
        assert_eq!(
            SkillService::local_hash_for_update_check(ssot.path(), "my-skill", Some("cached")),
            None
        );
    }

    #[test]
    fn local_hash_for_update_check_uses_cache_when_dir_exists() {
        let ssot = tempdir().expect("tempdir");
        fs::create_dir(ssot.path().join("my-skill")).expect("create skill dir");
        assert_eq!(
            SkillService::local_hash_for_update_check(ssot.path(), "my-skill", Some("cached")),
            Some(("cached".to_string(), false))
        );
    }

    #[test]
    fn local_hash_for_update_check_computes_and_backfills_when_cache_empty() {
        let ssot = tempdir().expect("tempdir");
        let dir = ssot.path().join("my-skill");
        fs::create_dir(&dir).expect("create skill dir");
        fs::write(dir.join("SKILL.md"), "---\nname: x\n---\n").expect("write skill");

        let expected = SkillService::compute_dir_hash(&dir).expect("hash");
        assert_eq!(
            SkillService::local_hash_for_update_check(ssot.path(), "my-skill", None),
            Some((expected, true))
        );
    }

    #[test]
    fn local_hash_for_update_check_keeps_cache_for_invalid_directory() {
        // With an invalid directory no path can be built safely and no existence check can be
        // made: reuse the cache if there is one (keeping the behavior from before the fix), and
        // return None if there is none. It must not report 「可更新」 (update available) because of an
        // invalid value, otherwise clicking update would fail hard on the same validation in
        // update_skill.
        let ssot = tempdir().expect("tempdir");
        assert_eq!(
            SkillService::local_hash_for_update_check(ssot.path(), "../evil", Some("cached")),
            Some(("cached".to_string(), false))
        );
        assert_eq!(
            SkillService::local_hash_for_update_check(ssot.path(), "../evil", None),
            None
        );
    }

    #[test]
    #[serial_test::serial]
    fn restore_from_backup_rejects_traversal_directory_in_metadata() {
        let temp = tempdir().expect("tempdir");
        let _guard = TestHomeGuard::set(temp.path());

        // Place a backup manually: the directory in meta.json points outside the SSOT. The SSOT
        // is at {home}/.multiclaude/skills, and if "../../pwned-restore" took effect it would
        // write to {home}/pwned-restore.
        let backup_id = "20260727_120000_evil";
        let backup_dir = SkillService::get_backup_dir()
            .expect("backup dir")
            .join(backup_id);
        write_skill(&backup_dir.join("skill"), "evil");
        let metadata = SkillBackupMetadata {
            skill: poisoned_skill("owner/repo:evil", "../../pwned-restore"),
            backup_created_at: 0,
            source_path: "x".to_string(),
        };
        fs::write(
            backup_dir.join("meta.json"),
            serde_json::to_string_pretty(&metadata).expect("serialize metadata"),
        )
        .expect("write meta.json");

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let result = SkillService::restore_from_backup(&db, backup_id, &AppType::Claude);

        assert!(
            result.is_err(),
            "restore must reject a traversal directory from meta.json"
        );
        assert!(
            !temp.path().join("pwned-restore").exists(),
            "restore must not write outside the SSOT dir"
        );
    }

    #[test]
    #[serial_test::serial]
    fn remove_from_app_rejects_traversal_directory() {
        let temp = tempdir().expect("tempdir");
        let _guard = TestHomeGuard::set(temp.path());

        // Create both the victim directory and the app skills directory first, to guarantee that
        // unfixed code really could delete it: app_dir = {home}/.claude/skills, and
        // "../../victim-remove" resolves to {home}/victim-remove.
        let victim = temp.path().join("victim-remove");
        fs::create_dir_all(&victim).expect("create victim dir");
        fs::create_dir_all(temp.path().join(".claude").join("skills")).expect("create app dir");

        let result = SkillService::remove_from_app("../../victim-remove", &AppType::Claude);

        assert!(result.is_err(), "remove_from_app must reject traversal");
        assert!(victim.exists(), "victim directory must not be deleted");
    }

    #[test]
    #[serial_test::serial]
    fn aliased_skill_roots_reject_sync_and_remove_without_deleting_the_source() {
        let _location = StorageLocationGuard::set(SkillStorageLocation::Unified);
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir =
            crate::pi_config::test_support::TestAgentDir::at(&temp.path().join(".agents"));

        let source = SkillService::get_ssot_dir()
            .expect("SSOT")
            .join("test-skill");
        write_skill(&source, "managed");

        let sync = SkillService::sync_to_app_dir("test-skill", &AppType::Pi);
        assert!(sync.is_err(), "an aliased deployment root must be rejected");
        assert!(source.join("SKILL.md").exists());

        let remove = SkillService::remove_from_app("test-skill", &AppType::Pi);
        assert!(
            remove.is_err(),
            "an aliased deployment root must be rejected"
        );
        assert!(
            source.join("SKILL.md").exists(),
            "rejecting the operation must leave the SSOT untouched"
        );
    }

    #[test]
    #[serial_test::serial]
    fn migrate_storage_rejects_an_aliased_destination_before_moving_skills() {
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir =
            crate::pi_config::test_support::TestAgentDir::at(&temp.path().join(".agents"));

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let source = SkillService::get_ssot_dir()
            .expect("SSOT")
            .join("test-skill");
        write_skill(&source, "managed");

        let migration = SkillService::migrate_storage(&db, SkillStorageLocation::Unified);

        assert!(
            migration.is_err(),
            "migration must reject a target that aliases an app deployment root"
        );
        assert_eq!(
            crate::settings::get_skill_storage_location(),
            SkillStorageLocation::CcSwitch
        );
        assert!(
            source.join("SKILL.md").exists(),
            "validation must happen before any source is moved"
        );
    }

    #[test]
    #[serial_test::serial]
    fn migrate_storage_safely_leaves_an_existing_pi_ssot_alias() {
        let _location = StorageLocationGuard::set(SkillStorageLocation::Unified);
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir =
            crate::pi_config::test_support::TestAgentDir::at(&temp.path().join(".agents"));

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let old_source = SkillService::get_ssot_dir()
            .expect("SSOT")
            .join("test-skill");
        write_skill(&old_source, "managed");

        let result = SkillService::migrate_storage(&db, SkillStorageLocation::CcSwitch)
            .expect("migrate away from alias");
        let new_source = temp
            .path()
            .join(crate::config::APP_CONFIG_DIR_NAME)
            .join("skills")
            .join("test-skill");
        let pi_skill = temp
            .path()
            .join(".agents")
            .join("skills")
            .join("test-skill");

        assert_eq!(result.migrated_count, 1);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert!(new_source.join("SKILL.md").exists());
        assert!(
            pi_skill.join("SKILL.md").exists(),
            "the previously native Pi skill must stay active after migration"
        );
    }

    #[test]
    #[serial_test::serial]
    fn uninstall_rejects_traversal_directory_from_db_row() {
        let temp = tempdir().expect("tempdir");
        let _guard = TestHomeGuard::set(temp.path());

        // Simulate dirty data loaded by a sync import: directory contains path traversal
        // (save_skill does not validate, with the same effect as import_sql_string_for_sync).
        // SSOT = {home}/.multiclaude/skills, and "../../victim-uninstall" resolves to
        // {home}/victim-uninstall.
        let victim = temp.path().join("victim-uninstall");
        fs::create_dir_all(&victim).expect("create victim dir");

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:evil", "../../victim-uninstall");
        db.save_skill(&skill).expect("seed poisoned row");

        let result = SkillService::uninstall(&db, &skill.id)
            .expect("uninstall must remove the poisoned database row");

        // The dangerous file system operations must be skipped...
        assert!(victim.exists(), "victim directory must not be deleted");
        // ...but the record itself must be deletable. In the whole project db.delete_skill is
        // called only by uninstall and is not exposed as a command, so if Err were returned here
        // the dirty row could never be removed from the UI.
        assert!(
            result.pi_cleanup_incomplete,
            "skipped filesystem cleanup must be reported"
        );
        assert!(
            db.get_installed_skill(&skill.id)
                .expect("query skill")
                .is_none(),
            "poisoned row must be deleted from the database"
        );
    }

    #[cfg(unix)]
    #[test]
    #[serial_test::serial]
    fn migrate_storage_retargets_managed_pi_and_mcode_symlinks() {
        for app in [AppType::Pi, AppType::Mcode] {
            let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
            let temp = tempdir().expect("tempdir");
            let _home = TestHomeGuard::set(temp.path());
            let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();

            let db = std::sync::Arc::new(Database::memory().expect("memory db"));
            let mut skill = poisoned_skill("owner/repo:skill", "test-skill");
            skill.apps.set_enabled_for(&app, true);
            db.save_skill(&skill).expect("save skill");
            let old_source = SkillService::get_ssot_dir().unwrap().join("test-skill");
            write_skill(&old_source, "managed");
            SkillService::sync_to_app_dir("test-skill", &app).expect("enable skill");
            let app_skill = SkillService::get_app_skills_dir(&app)
                .unwrap()
                .join("test-skill");
            assert!(SkillService::is_symlink(&app_skill));

            let result = SkillService::migrate_storage(&db, SkillStorageLocation::Unified)
                .expect("migrate storage");
            let new_source = temp
                .path()
                .join(".agents")
                .join("skills")
                .join("test-skill");

            assert_eq!(result.migrated_count, 1);
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert!(!old_source.exists());
            assert!(new_source.exists());
            assert_eq!(
                app_skill.canonicalize().expect("resolve skill symlink"),
                new_source.canonicalize().expect("resolve new source")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    #[serial_test::serial]
    fn migrate_storage_retargets_an_equivalent_relative_pi_symlink() {
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);
        let temp = tempdir().expect("tempdir");
        let _home = TestHomeGuard::set(temp.path());
        let _pi_dir =
            crate::pi_config::test_support::TestAgentDir::at(&temp.path().join("pi-agent"));

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:skill", "test-skill");
        db.save_skill(&skill).expect("save skill");
        let old_source = SkillService::get_ssot_dir().unwrap().join("test-skill");
        write_skill(&old_source, "managed");

        let pi_skill = SkillService::get_app_skills_dir(&AppType::Pi)
            .unwrap()
            .join("test-skill");
        fs::create_dir_all(pi_skill.parent().expect("Pi skills directory"))
            .expect("create Pi skills directory");
        // The relative target must match the actual configuration directory name.
        let symlink_target =
            format!("../../{}/skills/test-skill", crate::config::APP_CONFIG_DIR_NAME);
        std::os::unix::fs::symlink(Path::new(&symlink_target), &pi_skill)
            .expect("create relative Pi symlink");

        let result = SkillService::migrate_storage(&db, SkillStorageLocation::Unified)
            .expect("migrate storage");
        let new_source = temp
            .path()
            .join(".agents")
            .join("skills")
            .join("test-skill");

        assert_eq!(result.migrated_count, 1);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(
            pi_skill.canonicalize().expect("resolve Pi symlink"),
            new_source.canonicalize().expect("resolve new source")
        );
    }

    #[test]
    #[serial_test::serial]
    fn migrate_storage_skips_bad_rows_without_moving_foreign_dirs() {
        let _location = StorageLocationGuard::set(SkillStorageLocation::CcSwitch);

        let temp = tempdir().expect("tempdir");
        let _guard = TestHomeGuard::set(temp.path());

        // migrate_storage calls fs::rename / remove_dir_all, so a dirty directory could move away
        // or delete an arbitrary directory outside the SSOT.
        let victim = temp.path().join("victim-migrate");
        fs::create_dir_all(&victim).expect("create victim dir");

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        let skill = poisoned_skill("owner/repo:evil", "../../victim-migrate");
        db.save_skill(&skill).expect("seed poisoned row");

        // It must migrate to a location different from the current one, otherwise the function
        // short-circuits and returns at current == target
        let result = SkillService::migrate_storage(&db, SkillStorageLocation::Unified)
            .expect("migration must not abort");

        assert!(victim.exists(), "foreign directory must not be moved away");
        assert_eq!(
            result.migrated_count, 0,
            "poisoned row must not count as migrated"
        );
        assert!(
            !result.errors.is_empty(),
            "the skipped row must be reported through the errors channel"
        );
    }

    #[test]
    #[serial_test::serial]
    fn uninstall_backup_source_rejects_traversal_directory() {
        let temp = tempdir().expect("tempdir");
        let _guard = TestHomeGuard::set(temp.path());

        // The backup source is copied as a whole directory into skill-backups and listed in the
        // UI → an arbitrary file exposure surface.
        let secrets = temp.path().join("secrets");
        fs::create_dir_all(&secrets).expect("create secrets dir");
        fs::write(secrets.join("id_rsa"), b"PRIVATE").expect("write secret");

        let skill = poisoned_skill("owner/repo:evil", "../../secrets");
        let result = SkillService::resolve_uninstall_backup_source_excluding(&skill, None);

        assert!(
            result.is_err(),
            "backup source must reject a traversal directory"
        );
    }

    #[test]
    #[serial_test::serial]
    fn sync_to_app_skips_bad_rows_instead_of_aborting_the_whole_app() {
        let temp = tempdir().expect("tempdir");
        let _guard = TestHomeGuard::set(temp.path());

        let ssot_dir = SkillService::get_ssot_dir().expect("ssot dir");
        write_skill(&ssot_dir.join("good-skill"), "good");

        let db = std::sync::Arc::new(Database::memory().expect("memory db"));
        // One dirty row + one normal row. The dirty row comes from a sync import/existing data
        // and must not drag down the normal row: sync_to_app is triggered when switching
        // providers, and aborting the whole run would break all skills at once.
        //
        // The names deliberately put the dirty row first: the query is `ORDER BY name ASC`, and
        // the dirty row must be processed first, otherwise the premise "without the fix it would
        // abort" does not hold and the test is just decoration.
        let mut bad = poisoned_skill("owner/repo:bad", "../../escape-sync");
        bad.name = "a-poisoned".to_string();
        bad.apps = SkillApps::only(&AppType::Claude);
        db.save_skill(&bad).expect("seed poisoned row");

        let mut good = poisoned_skill("owner/repo:good", "good-skill");
        good.name = "z-healthy".to_string();
        good.apps = SkillApps::only(&AppType::Claude);
        db.save_skill(&good).expect("seed good row");

        SkillService::sync_to_app(&db, &AppType::Claude).expect("sync must not abort");

        let app_dir = SkillService::get_app_skills_dir(&AppType::Claude).expect("app dir");
        assert!(
            app_dir.join("good-skill").exists(),
            "the healthy skill must still be synced despite the poisoned row"
        );
    }

    #[test]
    // serial: mutually exclusive with tests such as backup/s3_sync/deeplink that also read and
    // write the process-wide CC_SWITCH_TEST_HOME; EnvGuard only restores and provides no mutual
    // exclusion.
    #[serial_test::serial]
    fn get_app_skills_dir_honors_test_home_override() {
        // Regression: it once called dirs::home_dir() directly, bypassing CC_SWITCH_TEST_HOME. On
        // Unix it happens to match $HOME, so the tests passed; on Windows dirs uses the Known
        // Folder API and test isolation failed completely (tests/skill_sync.rs picked up the
        // runner's real user directory).
        struct EnvGuard(Option<std::ffi::OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("CC_SWITCH_TEST_HOME", value),
                    None => std::env::remove_var("CC_SWITCH_TEST_HOME"),
                }
            }
        }
        let temp = tempdir().expect("tempdir");
        let _guard = EnvGuard(std::env::var_os("CC_SWITCH_TEST_HOME"));
        std::env::set_var("CC_SWITCH_TEST_HOME", temp.path());

        let dir =
            SkillService::get_app_skills_dir(&AppType::Claude).expect("resolve claude skills dir");
        assert!(
            dir.starts_with(temp.path()),
            "skills dir must live under the overridden test home, got {}",
            dir.display()
        );
    }

    #[test]
    fn resolve_skill_source_dir_returns_repo_root_for_root_level_skill() {
        let temp = tempdir().expect("tempdir");
        write_skill(temp.path(), "Root Skill");

        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "last30days-skill-cn")
            .expect("root-level skill should resolve to the extracted repo root");

        assert_eq!(resolved, temp.path());
    }

    #[test]
    fn resolve_skill_source_dir_returns_direct_nested_directory_when_present() {
        let temp = tempdir().expect("tempdir");
        let nested = temp.path().join("skills").join("nested-skill");
        write_skill(&nested, "Nested Skill");

        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "skills/nested-skill")
            .expect("nested skill should resolve from its relative source path");

        assert_eq!(resolved, nested);
    }

    #[test]
    fn resolve_skill_source_dir_falls_back_to_matching_install_name() {
        let temp = tempdir().expect("tempdir");
        let nested = temp.path().join("skills").join("nested-skill");
        write_skill(&nested, "Nested Skill");

        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "nested-skill")
            .expect("install name should fall back to the matching discovered skill directory");

        assert_eq!(resolved, nested);
    }

    #[test]
    fn resolve_skill_source_dir_falls_back_to_unique_metadata_name() {
        // tencent/WeChatReading: skills.sh returns `weread-skills`, while the
        // repository stores it at skills/SKILL.md with `name: weread-skills`.
        let temp = tempdir().expect("tempdir");
        let skill_dir = temp.path().join("skills");
        write_skill(&skill_dir, "weread-skills");

        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "weread-skills")
            .expect("skillId should resolve through the SKILL.md metadata name");

        assert_eq!(resolved, skill_dir);
    }

    #[test]
    fn resolve_skill_source_dir_rejects_duplicate_metadata_names() {
        let temp = tempdir().expect("tempdir");
        write_skill(&temp.path().join("skills-a"), "duplicate-skill");
        write_skill(&temp.path().join("skills-b"), "duplicate-skill");

        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "duplicate-skill");

        assert!(
            resolved.is_none(),
            "ambiguous metadata names must not select an arbitrary skill directory"
        );
    }

    #[test]
    fn update_lookup_uses_unique_metadata_name_without_overriding_directory_match() {
        let temp = tempdir().expect("tempdir");
        write_skill(&temp.path().join("skills"), "weread-skills");
        let repo = SkillRepo {
            owner: "owner".to_string(),
            name: "repo".to_string(),
            branch: "main".to_string(),
            enabled: true,
        };
        let scan = || {
            let mut skills = Vec::new();
            SkillService::new()
                .scan_dir_recursive(temp.path(), temp.path(), &repo, &mut skills)
                .expect("scan skills");
            skills
        };

        let skills = scan();
        assert_eq!(
            SkillService::find_remote_skill_for_install(&skills, "weread-skills", None)
                .map(|skill| skill.directory.as_str()),
            Some("skills")
        );

        write_skill(&temp.path().join("other"), "weread-skills");
        assert!(
            SkillService::find_remote_skill_for_install(&scan(), "weread-skills", None).is_none(),
            "duplicate metadata names must remain ambiguous during updates"
        );

        write_skill(&temp.path().join("weread-skills"), "Other Skill");
        assert_eq!(
            SkillService::find_remote_skill_for_install(&scan(), "weread-skills", None)
                .map(|skill| skill.directory.as_str()),
            Some("weread-skills"),
            "an exact directory match must keep its original priority"
        );

        let root_only = tempdir().expect("root tempdir");
        write_skill(root_only.path(), "Root Skill");
        let mut root_skills = Vec::new();
        SkillService::new()
            .scan_dir_recursive(root_only.path(), root_only.path(), &repo, &mut root_skills)
            .expect("scan root skill");
        assert!(
            SkillService::find_remote_skill_for_install(&root_skills, "removed-child", None)
                .is_none(),
            "a removed child skill must not fall back to an unrelated root skill"
        );
    }

    #[test]
    fn update_lookup_prefers_persisted_source_path_after_metadata_rename() {
        let temp = tempdir().expect("tempdir");
        write_skill(&temp.path().join("skills"), "renamed-skill");
        write_skill(&temp.path().join("weread-skills"), "weread-skills");
        let repo = SkillRepo {
            owner: "owner".to_string(),
            name: "repo".to_string(),
            branch: "main".to_string(),
            enabled: true,
        };
        let mut skills = Vec::new();
        SkillService::new()
            .scan_dir_recursive(temp.path(), temp.path(), &repo, &mut skills)
            .expect("scan skills");

        let stored_url = "https://github.com/owner/repo/blob/main/skills/SKILL.md";
        assert_eq!(
            SkillService::find_remote_skill_for_install(
                &skills,
                "weread-skills",
                Some(stored_url),
            )
            .map(|skill| skill.directory.as_str()),
            Some("skills"),
            "persisted source path should survive metadata changes and competing matches"
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn update_skill_persists_relocated_source_before_metadata_rename() {
        for location in [
            SkillStorageLocation::CcSwitch,
            SkillStorageLocation::Unified,
        ] {
            for (directory, old_path, new_path) in [
                ("weread-skills", "skills", "new-location"),
                ("ordinary-skill", "old/ordinary-skill", "new/ordinary-skill"),
                ("weread-skills", "skills", "."),
            ] {
                let home = tempdir().expect("home");
                let config_dir = home.path().join(crate::config::APP_CONFIG_DIR_NAME);
                fs::create_dir_all(&config_dir).expect("isolated config directory");
                // Keep Windows' legacy-HOME fallback out of this destructive test.
                fs::File::create(config_dir.join("cc-switch.db"))
                    .expect("isolated database sentinel");
                let _home = TestHomeGuard::set(home.path());
                assert_eq!(crate::config::get_app_config_dir(), config_dir);
                let _storage = StorageLocationGuard::set(location);
                let _pi_dir = crate::pi_config::test_support::TestAgentDir::new();
                let remote = tempdir().expect("remote repo");
                let db = Arc::new(Database::memory().expect("memory db"));
                let service = SkillService {
                    repo_fixture: Some(remote.path().to_path_buf()),
                };
                let mut installed = poisoned_skill("owner/repo:skill", directory);
                installed.name = directory.to_string();
                installed.repo_owner = Some("owner".to_string());
                installed.repo_name = Some("repo".to_string());
                installed.repo_branch = Some("main".to_string());
                installed.readme_url = SkillService::build_skill_doc_url(
                    "owner",
                    "repo",
                    "main",
                    &format!("{old_path}/SKILL.md"),
                );
                db.save_skill(&installed).expect("seed installed skill");
                let local = SkillService::get_ssot_dir().unwrap().join(directory);
                assert!(local.starts_with(home.path()), "SSOT must stay isolated");
                write_skill(&local, directory);
                write_skill(&remote.path().join(new_path), directory);

                let updated = service
                    .update_skill(&db, &installed.id)
                    .await
                    .expect("update moved skill");
                let expected_path = if new_path == "." {
                    "SKILL.md".to_string()
                } else {
                    format!("{new_path}/SKILL.md")
                };
                let expected_url =
                    SkillService::build_skill_doc_url("owner", "repo", "main", &expected_path);
                let saved = db.get_installed_skill(&installed.id).unwrap().unwrap();
                assert_eq!(
                    updated.readme_url, expected_url,
                    "update must return the resolved source URL"
                );
                assert_eq!(
                    saved.readme_url, expected_url,
                    "the next update must read the new source URL from the DB"
                );
                assert_eq!(saved.directory, installed.directory);
                assert_eq!(saved.apps, installed.apps);
                assert_eq!(saved.installed_at, installed.installed_at);
                assert_eq!(
                    saved.content_hash,
                    Some(SkillService::compute_dir_hash(&local).unwrap())
                );
                assert!(service.check_updates(&db).await.unwrap().is_empty());

                write_skill(&remote.path().join(new_path), "renamed-skill");
                // Competing directory/name matches must not override the saved source.
                write_skill(&remote.path().join(directory), directory);
                let updates = service
                    .check_updates(&db)
                    .await
                    .expect("check renamed skill");
                assert_eq!(
                    updates.len(),
                    1,
                    "renamed skill must not silently disappear from update checks"
                );
                let updated = service
                    .update_skill(&db, &installed.id)
                    .await
                    .expect("update renamed skill");
                assert_eq!(updated.name, "renamed-skill");
                assert_eq!(updated.readme_url, expected_url);
                assert_eq!(updated.directory, installed.directory);
                assert_eq!(updated.apps, installed.apps);
                assert_eq!(
                    SkillService::read_skill_name_desc(&local.join("SKILL.md"), directory).0,
                    "renamed-skill"
                );
                assert!(service.check_updates(&db).await.unwrap().is_empty());
            }
        }
    }

    #[test]
    fn replace_dest_with_copy_rejects_empty_source_without_touching_existing_dest() {
        let temp = tempdir().expect("tempdir");
        let source = temp.path().join("source-skill");
        let dest = temp.path().join("app-skills").join("source-skill");
        fs::create_dir_all(&source).expect("create empty source");
        write_skill(&dest, "Existing Skill");

        let err = SkillService::replace_dest_with_copy(&source, &dest, "source-skill")
            .expect_err("empty source should not replace existing app skill");

        assert!(
            err.to_string().contains("SKILL.md"),
            "unexpected error: {err:#}"
        );
        assert!(
            dest.join("SKILL.md").is_file(),
            "existing destination skill should be preserved"
        );
    }

    #[test]
    fn resolve_skill_source_dir_rejects_same_name_wrapper_without_skill_md() {
        // Reproduce issue #4141: the ast-grep/agent-skill structure. The repository root has a
        // directory of the same name, ast-grep/ (a plugin package without SKILL.md), and the real
        // skill is at ast-grep/skills/ast-grep/SKILL.md.
        let temp = tempdir().expect("tempdir");
        let wrapper = temp.path().join("ast-grep");
        fs::create_dir_all(wrapper.join(".claude-plugin")).expect("create wrapper plugin dir");
        fs::write(
            wrapper.join(".claude-plugin").join("plugin.json"),
            "{\"name\":\"ast-grep\"}",
        )
        .expect("write plugin.json");
        let real_skill = wrapper.join("skills").join("ast-grep");
        write_skill(&real_skill, "ast-grep");

        // directory only gives the skill name "ast-grep" (the semantics of the skills.sh API),
        // and it must not hit the empty shell wrapper.
        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "ast-grep")
            .expect("should resolve to the inner skill dir, not the same-name wrapper");

        assert_eq!(resolved, real_skill);
        assert!(resolved.join("SKILL.md").is_file());
    }

    #[test]
    fn resolve_skill_source_dir_finds_two_level_catalog_skill() {
        // catalog layout: skills/category/foo/SKILL.md (depth 3, reachable by
        // find_skill_dir_by_name).
        let temp = tempdir().expect("tempdir");
        let catalog_skill = temp.path().join("skills").join("category").join("foo");
        write_skill(&catalog_skill, "Foo Skill");

        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "foo")
            .expect("should resolve the two-level catalog skill by name");

        assert_eq!(resolved, catalog_skill);
    }

    #[test]
    fn resolve_skill_source_dir_returns_none_for_wrapper_without_inner_skill() {
        // When a wrapper of the same name exists without SKILL.md, and there is no inner skill /
        // root SKILL.md as a fallback, None must be returned: this guards the negative case of
        // the #4141 bug class (an empty shell directory must not be taken as the source
        // directory).
        let temp = tempdir().expect("tempdir");
        let wrapper = temp.path().join("ast-grep");
        fs::create_dir_all(wrapper.join(".claude-plugin")).expect("create wrapper plugin dir");
        fs::write(
            wrapper.join(".claude-plugin").join("plugin.json"),
            "{\"name\":\"ast-grep\"}",
        )
        .expect("write plugin.json");

        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "ast-grep");
        assert!(
            resolved.is_none(),
            "wrapper dir without SKILL.md and no inner skill must resolve to None, got {:?}",
            resolved
        );
    }

    #[test]
    fn resolve_skill_source_dir_returns_none_when_no_skill_md_anywhere() {
        let temp = tempdir().expect("tempdir");
        fs::create_dir_all(temp.path().join("skills").join("foo")).expect("create empty skill dir");
        fs::write(temp.path().join("README.md"), "no skills here").expect("write README");

        let resolved = SkillService::resolve_skill_source_dir(temp.path(), "foo");
        assert!(
            resolved.is_none(),
            "no SKILL.md anywhere must resolve to None"
        );
    }

    #[test]
    fn choose_doc_path_prefers_resolved_source_over_stale_readme_url() {
        // Reconstruction of #6111: skills.sh installs a skill in a nested directory: directory is
        // the skillId (the leaf directory name) and readme_url is the repository root URL, so the
        // real nested path can only come from the resolved source directory. If it regressed to
        // "extract from readme_url first, concatenate directory as fallback", this assertion
        // would fail (the old logic produced alibabacloud-cli-guidance/SKILL.md → 404).
        let doc_path = SkillService::choose_doc_path(
            Some("skills/developertools/solutions/alibabacloud-cli-guidance/SKILL.md".to_string()),
            Some("https://github.com/aliyun/alibabacloud-aiops-skills"),
            "alibabacloud-cli-guidance",
        );
        assert_eq!(
            doc_path,
            "skills/developertools/solutions/alibabacloud-cli-guidance/SKILL.md"
        );
    }

    #[test]
    fn choose_doc_path_falls_back_to_readme_url_path_then_directory() {
        // When there is no resolution result (the SSOT directory already existed and was not
        // downloaded again), keep the in-repository path of the old readme_url, accepting both
        // the blob and tree formats and appending the SKILL.md suffix
        let doc_path = SkillService::choose_doc_path(
            None,
            Some("https://github.com/o/r/tree/main/skills/foo"),
            "foo",
        );
        assert_eq!(doc_path, "skills/foo/SKILL.md");

        // Keep the old readme_url as is when it is already a complete documentation path
        let doc_path = SkillService::choose_doc_path(
            None,
            Some("https://github.com/o/r/blob/main/skills/foo/SKILL.md"),
            "foo",
        );
        assert_eq!(doc_path, "skills/foo/SKILL.md");

        // Concatenate from directory when neither exists
        let doc_path = SkillService::choose_doc_path(None, None, "skills/foo");
        assert_eq!(doc_path, "skills/foo/SKILL.md");
    }

    #[test]
    fn doc_path_for_source_returns_repo_relative_skill_md_path() {
        let temp = tempdir().expect("tempdir");
        let nested = temp
            .path()
            .join("skills")
            .join("developertools")
            .join("solutions")
            .join("foo");
        fs::create_dir_all(&nested).expect("create nested dirs");

        assert_eq!(
            SkillService::doc_path_for_source(temp.path(), &nested),
            Some("skills/developertools/solutions/foo/SKILL.md".to_string())
        );
        // The source directory is the repository root: the documentation path is the SKILL.md at
        // the root
        assert_eq!(
            SkillService::doc_path_for_source(temp.path(), temp.path()),
            Some("SKILL.md".to_string())
        );
        // Outside the repository root: None (the caller has already done the containment check,
        // this is a defensive fallback)
        assert_eq!(
            SkillService::doc_path_for_source(temp.path(), std::path::Path::new("/elsewhere")),
            None
        );
    }

    fn repo(owner: &str, name: &str, enabled: bool) -> SkillRepo {
        SkillRepo {
            owner: owner.to_string(),
            name: name.to_string(),
            branch: "main".to_string(),
            enabled,
        }
    }

    #[tokio::test]
    async fn discover_report_lists_unreadable_repos_and_ignores_disabled_ones() {
        let remote = tempdir().expect("remote repo");
        write_skill(&remote.path().join("pdf"), "pdf");
        let service = SkillService {
            repo_fixture: Some(remote.path().to_path_buf()),
        };

        let report = service
            .discover_available_report(vec![
                repo("owner", "repo", true),
                // Invalid coordinates: fail before downloading, without touching the network
                repo("bad owner!", "broken", true),
                // Disabled repositories are not read and should not appear in the failures either
                repo("bad owner?", "disabled", false),
            ])
            .await
            .expect("discover report");

        assert_eq!(
            report
                .skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["pdf"]
        );
        assert_eq!(report.failures.len(), 1);
        let failure = &report.failures[0];
        assert_eq!(
            (
                failure.owner.as_str(),
                failure.name.as_str(),
                failure.branch.as_str()
            ),
            ("bad owner!", "broken", "main")
        );
        assert!(
            failure.error.contains("INVALID_REPO_REF"),
            "unexpected error: {}",
            failure.error
        );

        // The old interface only takes skills, behavior unchanged
        let skills = service
            .discover_available(vec![
                repo("owner", "repo", true),
                repo("bad owner!", "x", true),
            ])
            .await
            .expect("discover");
        assert_eq!(skills.len(), 1);
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn check_updates_report_lists_unreadable_repos() {
        let home = tempdir().expect("home");
        let _home = TestHomeGuard::set(home.path());
        let db = Arc::new(Database::memory().expect("memory db"));
        let mut installed = poisoned_skill("bad owner!/broken:skill", "skill");
        installed.repo_owner = Some("bad owner!".to_string());
        installed.repo_name = Some("broken".to_string());
        installed.repo_branch = Some("main".to_string());
        db.save_skill(&installed).expect("seed installed skill");

        let report = SkillService::new()
            .check_updates_report(&db)
            .await
            .expect("check updates report");

        assert!(report.updates.is_empty());
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].owner, "bad owner!");
        assert_eq!(report.failures[0].name, "broken");
        assert!(report.failures[0].error.contains("INVALID_REPO_REF"));
    }

    fn build_skills_zip(dirs: &[&str]) -> Vec<u8> {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            for dir in dirs {
                zip.start_file(format!("{dir}/SKILL.md"), opts).unwrap();
                zip.write_all(format!("---\nname: {dir}\ndescription: zipped\n---\n").as_bytes())
                    .unwrap();
            }
            zip.finish().unwrap();
        }
        buf
    }

    /// #3749: when skills in a ZIP are skipped for having the same name as installed Skills,
    /// report it truthfully instead of letting the UI say 「ZIP 中没有技能」 (No skills in the ZIP).
    #[test]
    #[serial_test::serial]
    fn install_from_zip_reports_skills_skipped_for_taken_directory() {
        let home = tempdir().expect("home");
        let _home = TestHomeGuard::set(home.path());
        let db = Arc::new(Database::memory().expect("memory db"));
        let mut existing = poisoned_skill("local:my-helper", "my-helper");
        existing.name = "My Helper".to_string();
        db.save_skill(&existing).expect("seed existing skill");

        let zip_path = home.path().join("team.zip");
        fs::write(&zip_path, build_skills_zip(&["My-Helper", "fresh"])).expect("write zip");

        let result = SkillService::install_from_zip(&db, &zip_path, &AppType::Claude)
            .expect("install from zip");

        assert_eq!(
            result
                .installed
                .iter()
                .map(|skill| skill.directory.as_str())
                .collect::<Vec<_>>(),
            vec!["fresh"]
        );
        assert_eq!(
            result.skipped,
            vec![ZipSkippedSkill {
                directory: "My-Helper".to_string(),
                existing_id: "local:my-helper".to_string(),
                existing_name: "My Helper".to_string(),
            }]
        );

        // All names clash: no longer an error; the installed list is empty and the skipped list
        // is reported truthfully
        let only_taken = home.path().join("taken.zip");
        fs::write(&only_taken, build_skills_zip(&["fresh"])).expect("write zip");
        let result = SkillService::install_from_zip(&db, &only_taken, &AppType::Claude)
            .expect("all-skipped ZIP is not an error");
        assert!(result.installed.is_empty());
        assert_eq!(result.skipped.len(), 1);
        assert_eq!(result.skipped[0].existing_id, "local:fresh");
    }

    #[test]
    #[serial_test::serial]
    fn resync_all_apps_reports_each_app_and_failed_skills() {
        let home = tempdir().expect("home");
        let _home = TestHomeGuard::set(home.path());
        let ssot_dir = SkillService::get_ssot_dir().expect("ssot dir");
        write_skill(&ssot_dir.join("good-skill"), "good");

        let db = Arc::new(Database::memory().expect("memory db"));
        let mut good = poisoned_skill("owner/repo:good", "good-skill");
        good.name = "good".to_string();
        good.apps = SkillApps::only(&AppType::Claude);
        good.apps.codex = true;
        db.save_skill(&good).expect("seed good row");
        let mut bad = poisoned_skill("owner/repo:bad", "../../escape-sync");
        bad.apps = SkillApps::only(&AppType::Claude);
        db.save_skill(&bad).expect("seed poisoned row");

        let outcomes = SkillService::resync_all_apps(&db);

        let apps: Vec<&str> = outcomes.iter().map(|o| o.app.as_str()).collect();
        assert!(!apps.contains(&"claude-desktop") && !apps.contains(&"pi"));
        assert!(apps.contains(&"claude") && apps.contains(&"codex"));

        let claude = outcomes.iter().find(|o| o.app == "claude").unwrap();
        assert!(!claude.ok);
        assert!(claude.error.is_none());
        assert_eq!(claude.failed_skills.len(), 1);
        assert_eq!(claude.failed_skills[0].directory, "../../escape-sync");

        let codex = outcomes.iter().find(|o| o.app == "codex").unwrap();
        assert!(codex.ok, "codex should sync: {codex:?}");
        for app in [AppType::Claude, AppType::Codex] {
            let dir = SkillService::get_app_skills_dir(&app).expect("app dir");
            assert!(dir.join("good-skill").join("SKILL.md").exists());
        }
        assert!(outcomes.iter().filter(|o| o.app != "claude").all(|o| o.ok));
    }

    /// OpenClaw does not support Skills, and `~/.openclaw/skills` belongs to it: a real directory
    /// in there with the same name as a managed Skill must not be deleted as a "turned-off
    /// projection".
    #[test]
    #[serial_test::serial]
    fn resync_all_apps_leaves_openclaw_skills_dir_alone() {
        let home = tempdir().expect("home");
        let _home = TestHomeGuard::set(home.path());
        let ssot_dir = SkillService::get_ssot_dir().expect("ssot dir");
        write_skill(&ssot_dir.join("shared-name"), "managed copy");

        let openclaw_dir = SkillService::get_app_skills_dir(&AppType::OpenClaw).expect("dir");
        let own_skill = openclaw_dir.join("shared-name").join("SKILL.md");
        fs::create_dir_all(own_skill.parent().unwrap()).unwrap();
        fs::write(&own_skill, "openclaw's own skill").unwrap();
        write_skill(&openclaw_dir.join("other"), "untouched");

        let db = Arc::new(Database::memory().expect("memory db"));
        let mut skill = poisoned_skill("owner/repo:shared", "shared-name");
        skill.name = "shared".to_string();
        skill.apps = SkillApps::only(&AppType::Claude);
        db.save_skill(&skill).expect("seed row");

        let outcomes = SkillService::resync_all_apps(&db);

        assert!(outcomes.iter().all(|o| o.app != "openclaw"));
        assert!(outcomes.iter().all(|o| o.ok), "{outcomes:?}");
        assert_eq!(
            fs::read_to_string(&own_skill).unwrap(),
            "openclaw's own skill"
        );
        assert!(openclaw_dir.join("other").join("SKILL.md").exists());

        // The same sync taken when switching providers must not touch it either
        SkillService::sync_to_app(&db, &AppType::OpenClaw).expect("no-op sync");
        assert!(own_skill.exists());
    }
}

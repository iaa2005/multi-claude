import { invoke } from "@tauri-apps/api/core";

import type { AppId } from "@/lib/api/types";

export type AppType =
  | "claude"
  | "claude-desktop"
  | "claude-science"
  | "codex"
  | "gemini"
  | "grokbuild"
  | "opencode"
  | "openclaw"
  | "hermes"
  | "pi"
  | "mcode";

/** Per-app enabled state of a Skill */
export interface SkillApps {
  claude: boolean;
  "claude-desktop"?: boolean;
  "claude-science"?: boolean;
  codex: boolean;
  gemini: boolean;
  grokbuild?: boolean;
  opencode: boolean;
  openclaw: boolean;
  hermes: boolean;
  pi: boolean;
  mcode?: boolean;
}

/** Installed Skill (unified structure since v3.10.0+) */
export interface InstalledSkill {
  id: string;
  name: string;
  description?: string;
  directory: string;
  repoOwner?: string;
  repoName?: string;
  repoBranch?: string;
  readmeUrl?: string;
  apps: SkillApps;
  installedAt: number;
  contentHash?: string;
  updatedAt: number;
}

export interface SkillUninstallResult {
  backupPath?: string;
  preservedPiPath?: string;
  piCleanupIncomplete?: boolean;
}

export interface SkillBackupEntry {
  backupId: string;
  backupPath: string;
  createdAt: number;
  skill: InstalledSkill;
}

/** Discoverable Skill (from a repository) */
export interface DiscoverableSkill {
  key: string;
  name: string;
  description: string;
  directory: string;
  readmeUrl?: string;
  repoOwner: string;
  repoName: string;
  repoBranch: string;
}

/** Unmanaged Skill (for import) */
export interface UnmanagedSkill {
  directory: string;
  name: string;
  description?: string;
  foundIn: string[];
  path: string;
}

/** App enabled state submitted when importing an existing Skill */
export interface ImportSkillSelection {
  directory: string;
  apps: SkillApps;
}

/** Skill object (compatible with the old API) */
export interface Skill {
  key: string;
  name: string;
  description: string;
  directory: string;
  readmeUrl?: string;
  installed: boolean;
  repoOwner?: string;
  repoName?: string;
  repoBranch?: string;
}

/** Skill update info */
export interface SkillUpdateInfo {
  id: string;
  name: string;
  currentHash?: string;
  remoteHash: string;
}

/** Repository that could not be read (reported per repository during discovery and update check) */
export interface SkillRepoFailure {
  owner: string;
  name: string;
  branch: string;
  /** Raw error; download errors are structured JSON, parsed with formatSkillError / skillErrorReason */
  error: string;
}

/** Discovery result: Skills read + repositories not read */
export interface SkillDiscoveryResult {
  skills: DiscoverableSkill[];
  failures: SkillRepoFailure[];
}

/** Update check result: updatable Skills + repositories not read */
export interface SkillUpdateCheckResult {
  updates: SkillUpdateInfo[];
  failures: SkillRepoFailure[];
}

/** Skills in the ZIP skipped because the directory name is already taken (#3749) */
export interface ZipSkippedSkill {
  directory: string;
  existingId: string;
  existingName: string;
}

/** Result of installing from a ZIP */
export interface ZipInstallResult {
  installed: InstalledSkill[];
  skipped: ZipSkippedSkill[];
}

/** Result of a single app in "立即重新同步" (Resync now) */
export interface SkillAppSyncOutcome {
  app: AppType;
  ok: boolean;
  /** The whole app was not synced */
  error?: string;
  /** The app was synced, but these Skills failed */
  failedSkills: Array<{ directory: string; error: string }>;
}

/** Storage location migration result */
export interface MigrationResult {
  migratedCount: number;
  skippedCount: number;
  errors: string[];
}

/** Discoverable skill on skills.sh */
export interface SkillsShDiscoverableSkill {
  key: string;
  name: string;
  directory: string;
  repoOwner: string;
  repoName: string;
  repoBranch: string;
  installs: number;
  readmeUrl?: string;
}

/** skills.sh search results */
export interface SkillsShSearchResult {
  skills: SkillsShDiscoverableSkill[];
  totalCount: number;
  query: string;
}

/** Repository config */
export interface SkillRepo {
  owner: string;
  name: string;
  branch: string;
  enabled: boolean;
}

// ========== API ==========

export const skillsApi = {
  // ========== Unified management API (v3.10.0+) ==========

  /** Get all installed Skills */
  async getInstalled(): Promise<InstalledSkill[]> {
    return await invoke("get_installed_skills");
  },

  /** Get the list of restorable Skill backups */
  async getBackups(): Promise<SkillBackupEntry[]> {
    return await invoke("get_skill_backups");
  },

  /** Delete a Skill backup */
  async deleteBackup(backupId: string): Promise<boolean> {
    return await invoke("delete_skill_backup", { backupId });
  },

  /** Install a Skill (unified install) */
  async installUnified(
    skill: DiscoverableSkill,
    currentApp: AppId,
  ): Promise<InstalledSkill> {
    return await invoke("install_skill_unified", { skill, currentApp });
  },

  /** Uninstall a Skill (unified uninstall) */
  async uninstallUnified(id: string): Promise<SkillUninstallResult> {
    return await invoke("uninstall_skill_unified", { id });
  },

  /** Restore a Skill from backup */
  async restoreBackup(
    backupId: string,
    currentApp: AppId,
  ): Promise<InstalledSkill> {
    return await invoke("restore_skill_backup", { backupId, currentApp });
  },

  /** Toggle a Skill's per-app enabled state */
  async toggleApp(id: string, app: AppId, enabled: boolean): Promise<boolean> {
    return await invoke("toggle_skill_app", { id, app, enabled });
  },

  /** Scan for unmanaged Skills */
  async scanUnmanaged(): Promise<UnmanagedSkill[]> {
    return await invoke("scan_unmanaged_skills");
  },

  /** Import Skills from app directories */
  async importFromApps(
    imports: ImportSkillSelection[],
  ): Promise<InstalledSkill[]> {
    return await invoke("import_skills_from_apps", { imports });
  },

  /** Discover installable Skills (fetched from repositories), along with repositories not read */
  async discoverAvailable(): Promise<SkillDiscoveryResult> {
    return await invoke("discover_available_skills");
  },

  /** Check for Skills updates, along with repositories not read */
  async checkUpdates(): Promise<SkillUpdateCheckResult> {
    return await invoke("check_skill_updates");
  },

  /** Resync now: re-project Skills into each app directory according to the switches and current sync method */
  async resyncToApps(): Promise<SkillAppSyncOutcome[]> {
    return await invoke("resync_skills_to_apps");
  },

  /** Update a single Skill */
  async updateSkill(id: string): Promise<InstalledSkill> {
    return await invoke("update_skill", { id });
  },

  /** Migrate the Skill storage location */
  async migrateStorage(
    target: "cc_switch" | "unified",
  ): Promise<MigrationResult> {
    return await invoke("migrate_skill_storage", { target });
  },

  /** Path under the MultiClaude directory holding the master copies of Skills (the changed one if the config directory was changed) */
  async getCcSwitchSkillsDir(): Promise<string> {
    return await invoke("get_cc_switch_skills_dir");
  },

  /** Open the Skills directory under the MultiClaude directory in the file manager */
  async openCcSwitchSkillsDir(): Promise<void> {
    await invoke("open_cc_switch_skills_dir");
  },

  /** Search the skills.sh public directory */
  async searchSkillsSh(
    query: string,
    limit: number,
    offset: number,
  ): Promise<SkillsShSearchResult> {
    return await invoke("search_skills_sh", { query, limit, offset });
  },

  // ========== Compatibility with the old API ==========

  /** Get the skill list (compatible with the old API) */
  async getAll(app: AppId = "claude"): Promise<Skill[]> {
    if (app === "claude") {
      return await invoke("get_skills");
    }
    return await invoke("get_skills_for_app", { app });
  },

  /** Install a skill (compatible with the old API) */
  async install(directory: string, app: AppId = "claude"): Promise<boolean> {
    if (app === "claude") {
      return await invoke("install_skill", { directory });
    }
    return await invoke("install_skill_for_app", { app, directory });
  },

  /** Uninstall a skill (compatible with the old API) */
  async uninstall(
    directory: string,
    app: AppId = "claude",
  ): Promise<SkillUninstallResult> {
    if (app === "claude") {
      return await invoke("uninstall_skill", { directory });
    }
    return await invoke("uninstall_skill_for_app", { app, directory });
  },

  // ========== Repository management ==========

  /** Get the repository list */
  async getRepos(): Promise<SkillRepo[]> {
    return await invoke("get_skill_repos");
  },

  /** Add a repository */
  async addRepo(repo: SkillRepo): Promise<boolean> {
    return await invoke("add_skill_repo", { repo });
  },

  /** Delete a repository */
  async removeRepo(owner: string, name: string): Promise<boolean> {
    return await invoke("remove_skill_repo", { owner, name });
  },

  // ========== ZIP install ==========

  /** Open the ZIP file selection dialog */
  async openZipFileDialog(): Promise<string | null> {
    return await invoke("open_zip_file_dialog");
  },

  /** Install Skills from a ZIP file */
  async installFromZip(
    filePath: string,
    currentApp: AppId,
  ): Promise<ZipInstallResult> {
    return await invoke("install_skills_from_zip", { filePath, currentApp });
  },
};

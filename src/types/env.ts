/**
 * Type definitions related to environment variable conflict detection
 */

/**
 * Environment variable conflict info
 */
export interface EnvConflict {
  /** Environment variable name */
  varName: string;
  /** Value of the environment variable */
  varValue: string;
  /** Source type: "system" means a system environment variable, "file" means a config file */
  sourceType: "system" | "file";
  /** Source path (registry path or file path:line number) */
  sourcePath: string;
}

/**
 * Backup info
 */
export interface BackupInfo {
  /** Backup file path */
  backupPath: string;
  /** Backup timestamp */
  timestamp: string;
  /** List of backed up environment variable conflicts */
  conflicts: EnvConflict[];
}

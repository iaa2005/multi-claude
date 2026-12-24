import { invoke } from "@tauri-apps/api/core";

/**
 * App groups for Profile operations (strictly corresponding to ProfileScope in
 * the backend's services/profile.rs)
 *
 * The project entity is shared by all apps, but snapshot / apply / current
 * pointer work per group; the providers of Claude Code and Claude Desktop are
 * switched independently, so each has its own group.
 */
export type ProfileScope = "claude" | "claude-desktop" | "codex";

/**
 * Payload container with per-app slots (strictly corresponding to PerApp<T> in
 * the backend's services/profile.rs)
 */
export interface PerApp<T> {
  claude: T;
  "claude-desktop": T;
  codex: T;
}

/**
 * Config snapshot of a project Profile (strictly corresponding to the backend's
 * ProfilePayload)
 *
 * A null slot = that side was never snapshotted (left alone on apply), strictly
 * distinguished from "what was captured is the empty set" (empty array, which
 * clears enablement on apply).
 */
export interface ProfilePayload {
  providers: PerApp<string | null>;
  mcp: PerApp<string[] | null>;
  skills: PerApp<string[] | null>;
  prompts: PerApp<string | null>;
}

export interface Profile {
  id: string;
  name: string;
  payload: ProfilePayload;
  createdAt?: number;
  updatedAt?: number;
}

/**
 * The currently active project id of each group (null when no project is used)
 *
 * Note: JSON keys are camelCase (claudeDesktop), unlike the kebab-case strings
 * of ProfileScope: the latter are used in command arguments, the former in
 * response fields.
 */
export interface CurrentProfileIds {
  claude: string | null;
  claudeDesktop: string | null;
  codex: string | null;
}

export interface ProfilesResponse {
  profiles: Profile[];
  currentIds: CurrentProfileIds;
}

export const profilesApi = {
  /**
   * Get all projects and the currently active project id of each group
   */
  async list(): Promise<ProfilesResponse> {
    return await invoke("list_profiles");
  },

  /**
   * Create a new project (only captures the current state of the originating
   * page's group; other groups' slots stay empty)
   */
  async create(name: string, scope: ProfileScope): Promise<Profile> {
    return await invoke("create_profile", { name, scope });
  },

  /**
   * Update a project: rename (acts on the shared entity) and / or re-capture
   * the snapshot with the current state (resnapshot only overwrites the slots
   * of the scope group, keeping the other groups as they are)
   */
  async update(
    id: string,
    options: { name?: string; resnapshot?: boolean; scope?: ProfileScope },
  ): Promise<Profile> {
    return await invoke("update_profile", {
      id,
      name: options.name,
      resnapshot: options.resnapshot,
      scope: options.scope,
    });
  },

  /**
   * Delete a project
   */
  async delete(id: string): Promise<void> {
    return await invoke("delete_profile", { id });
  },

  /**
   * Apply a project snapshot (only acts on the apps in the originating page's
   * group), returning warnings (best-effort, partial failures don't abort)
   */
  async apply(id: string, scope: ProfileScope): Promise<string[]> {
    return await invoke("apply_profile", { id, scope });
  },

  /**
   * Use no project: only clear a group's active marker, without changing any
   * config
   */
  async clearCurrent(scope: ProfileScope): Promise<void> {
    return await invoke("clear_current_profile", { scope });
  },
};

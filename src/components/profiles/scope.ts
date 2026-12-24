import type { AppId } from "@/lib/api/types";
import type { PerApp, Profile, ProfileScope } from "@/lib/api/profiles";

/**
 * App page → the project group it belongs to (frontend mirror of the backend
 * ProfileScope::for_app, keep both in sync)
 *
 * Apps not in the mapping do not support Profile and their tabs do not render
 * the switcher.
 */
export const APP_PROFILE_SCOPE: Partial<Record<AppId, ProfileScope>> = {
  claude: "claude",
  "claude-desktop": "claude-desktop",
  codex: "codex",
};

/** payload slot keys within a group (frontend mirror of the backend ProfileScope::apps) */
const SCOPE_SLOT_KEYS: Record<ProfileScope, (keyof PerApp<unknown>)[]> = {
  claude: ["claude"],
  "claude-desktop": ["claude-desktop"],
  codex: ["codex"],
};

/**
 * Whether the project has taken a snapshot in a group (any non-null slot counts
 * as taken)
 *
 * A project never snapshotted does not change config when applied in that
 * group; it only binds the current mark.
 */
export function hasScopeSnapshot(profile: Profile, scope: ProfileScope) {
  const { providers, mcp, skills, prompts } = profile.payload;
  return SCOPE_SLOT_KEYS[scope].some(
    (app) =>
      providers[app] !== null ||
      mcp[app] !== null ||
      skills[app] !== null ||
      prompts[app] !== null,
  );
}

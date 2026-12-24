import type { TFunction } from "i18next";
import { APP_DISPLAY_NAME } from "@/components/shell/AppGlyph";
import type { AppId } from "@/lib/api";

/**
 * Placeholder provider names that the backend returns for usage imported from
 * session logs (`provider_name_coalesce` in `usage_stats.rs`). These names are
 * also the values of the provider filter and are sent back to the backend
 * unchanged for exact matching, so they are translated only for display and the
 * value passed to the backend must not be altered.
 */
const SESSION_PROVIDER_APPS: Record<string, AppId> = {
  "Claude (Session)": "claude",
  "Codex (Session)": "codex",
  "Gemini (Session)": "gemini",
  "OpenCode (Session)": "opencode",
  "Grok Build (Session)": "grokbuild",
  "MiniMax Code (Session)": "mcode",
  "Pi (Session)": "pi",
};

export interface UsageProviderLabel {
  label: string;
  /** Short name used when there is already an "App" column next to it: session log placeholder names drop the app name, everything else is the same as label */
  shortLabel: string;
  /** Only for session log placeholder names: explains why the specific provider cannot be told */
  hint?: string;
}

/** Display text of provider names in the usage panel; an empty name shows 「未知供应商」 (Unknown provider). */
export function getUsageProviderLabel(
  name: string | undefined,
  t: TFunction,
): UsageProviderLabel {
  if (!name) {
    const label = t("usage.unknownProvider");
    return { label, shortLabel: label };
  }
  const app = SESSION_PROVIDER_APPS[name];
  if (!app) return { label: name, shortLabel: name };
  return {
    label: t("usage.sessionProvider.label", { app: APP_DISPLAY_NAME[app] }),
    shortLabel: t("usage.sessionProvider.short"),
    hint: t("usage.sessionProvider.hint"),
  };
}

/** Hover tip: the name itself (to see the full name when truncated), with an explanation appended for session log placeholder names. */
export function usageProviderTitle({
  label,
  hint,
}: Pick<UsageProviderLabel, "label" | "hint">) {
  return hint ? `${label}\n${hint}` : label;
}

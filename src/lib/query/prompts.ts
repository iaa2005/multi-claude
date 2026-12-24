import { useQuery } from "@tanstack/react-query";
import { promptsApi, type AppId, type Prompt } from "@/lib/api";

/**
 * Places outside the prompt page that read prompts (the "提示词：X ›" (Prompt: X ›)
 * in the app page header, and the counts in the app dropdown of the prompt
 * page). The prompt page's own list uses usePromptActions; after writes,
 * invalidate `promptKeys.all` and these refresh along with it.
 */
export const promptKeys = {
  all: ["prompts"] as const,
  list: (app: AppId) => ["prompts", "list", app] as const,
  location: (app: AppId) => ["prompts", "location", app] as const,
};

/** Apps supporting prompts, in sidebar order. Claude Desktop uses Claude Code's; OpenClaw manages them in its own "工作区" (workspace). */
export const PROMPT_APP_IDS: AppId[] = [
  "claude",
  "codex",
  "gemini",
  "grokbuild",
  "opencode",
  "hermes",
  "pi",
  "mcode",
];

/** The prompt app corresponding to an app page; returns null for those without prompt support. */
export function promptAppOf(app: AppId): AppId | null {
  if (app === "claude-desktop") return "claude";
  return PROMPT_APP_IDS.includes(app) ? app : null;
}

export function usePromptListQuery(app: AppId | null, enabled = true) {
  return useQuery({
    queryKey: promptKeys.list(app ?? "claude"),
    queryFn: () => promptsApi.getPrompts(app as AppId),
    enabled: enabled && app !== null,
  });
}

export function usePromptFileLocationQuery(app: AppId) {
  return useQuery({
    queryKey: promptKeys.location(app),
    queryFn: () => promptsApi.getFileLocation(app),
    staleTime: 30_000,
  });
}

export function enabledPromptOf(
  prompts: Record<string, Prompt> | undefined,
): Prompt | undefined {
  if (!prompts) return undefined;
  return Object.values(prompts).find((prompt) => prompt.enabled);
}

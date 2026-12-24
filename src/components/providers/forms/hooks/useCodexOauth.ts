import { useManagedAuth } from "./useManagedAuth";

/**
 * Codex OAuth (ChatGPT Plus/Pro) authentication hook
 *
 * Reuses the generic useManagedAuth, only specifying "codex_oauth" as the
 * provider
 */
export function useCodexOauth() {
  return useManagedAuth("codex_oauth");
}

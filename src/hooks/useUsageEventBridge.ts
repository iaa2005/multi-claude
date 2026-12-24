import { useEffect } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useQueryClient } from "@tanstack/react-query";
import { usageKeys } from "@/lib/query/usage";

/**
 * Listens to the backend `usage-log-recorded` event and immediately invalidates
 * all UsageDashboard related queries on receipt, so users needn't wait for the
 * auto refresh cycle; stops listening when auto refresh is off.
 *
 * The backend emits this event when new rows are written to
 * `proxy_request_logs` (coalesced with a 200ms debounce); sources cover proxy
 * logs, Claude/Codex/Gemini session sync and startup archiving.
 *
 * The hook is mounted only on UsageDashboard, to avoid pointless triggering
 * elsewhere in the main UI.
 */
export function useUsageEventBridge(enabled = true) {
  const queryClient = useQueryClient();

  useEffect(() => {
    if (!enabled) return;
    let unlisten: UnlistenFn | undefined;
    let disposed = false;

    (async () => {
      const off = await listen("usage-log-recorded", () => {
        if (disposed) return;
        // Invalidate the whole usage namespace: summary / trends /
        // providerStats / modelStats / logs are all refetched
        queryClient.invalidateQueries({ queryKey: usageKeys.all });
      });

      if (disposed) {
        off();
      } else {
        unlisten = off;
      }
    })();

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [enabled, queryClient]);
}

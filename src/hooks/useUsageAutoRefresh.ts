import { useCallback, useEffect, useRef } from "react";
import { focusManager, useQueryClient } from "@tanstack/react-query";
import { usageApi } from "@/lib/api/usage";
import { usageKeys } from "@/lib/query/usage";
import type { SessionSyncResult } from "@/types/usage";

interface UsageAutoRefreshOptions {
  refreshIntervalMs: number;
  sessionAutoSyncEnabled: boolean;
  paused?: boolean;
}

/** Page refresh always goes through "scan sessions → refetch statistics", so that short intervals don't just read old database content. */
export function useUsageAutoRefresh({
  refreshIntervalMs,
  sessionAutoSyncEnabled,
  paused = false,
}: UsageAutoRefreshOptions) {
  const queryClient = useQueryClient();
  const pendingSync = useRef<Promise<SessionSyncResult> | null>(null);
  const refreshing = useRef(false);

  // Manual sync reuses a silent scan that hasn't finished; slow scans don't
  // pile up queued in front of the backend mutex.
  const syncSessionUsage = useCallback(() => {
    if (!pendingSync.current) {
      pendingSync.current = usageApi.syncSessionUsage().finally(() => {
        pendingSync.current = null;
      });
    }
    return pendingSync.current;
  }, []);

  useEffect(() => {
    if (refreshIntervalMs <= 0 || paused) return;
    let disposed = false;

    const refresh = async () => {
      // Consistent with the previous query polling: a hidden window does no
      // extra scans, and the 60 second background scan still runs
      // independently.
      if (
        !focusManager.isFocused() ||
        refreshing.current ||
        pendingSync.current
      ) {
        return;
      }
      refreshing.current = true;
      try {
        if (sessionAutoSyncEnabled) {
          try {
            const result = await syncSessionUsage();
            if (result.errors.length > 0) {
              console.warn(
                "[UsageDashboard] Session auto-sync errors",
                result.errors,
              );
            }
          } catch (error) {
            // A failed scan must still update the routing usage already in the
            // database; the next round retries, without a popup.
            console.warn("[UsageDashboard] Session auto-sync failed", error);
          }
        }
        if (!disposed && focusManager.isFocused()) {
          await queryClient.invalidateQueries({ queryKey: usageKeys.all });
        }
      } finally {
        refreshing.current = false;
      }
    };

    const timer = window.setInterval(() => void refresh(), refreshIntervalMs);
    return () => {
      disposed = true;
      window.clearInterval(timer);
    };
  }, [
    paused,
    queryClient,
    refreshIntervalMs,
    sessionAutoSyncEnabled,
    syncSessionUsage,
  ]);

  return { syncSessionUsage };
}

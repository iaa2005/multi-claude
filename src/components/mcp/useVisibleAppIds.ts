import { useMemo } from "react";
import type { AppId } from "@/lib/api/types";
import { DEFAULT_VISIBLE_APPS } from "@/config/appConfig";
import { useSettingsQuery } from "@/lib/query";

/**
 * The MCP / Skills matrix lists only apps set to visible on the "Apps" page.
 * Hiding only affects the UI; config already written into hidden apps is kept
 * and synced as usual.
 */
export function useVisibleAppIds<T extends AppId>(appIds: readonly T[]): T[] {
  const { data: settings } = useSettingsQuery();
  const visibleApps = settings?.visibleApps;
  return useMemo(() => {
    const visible = { ...DEFAULT_VISIBLE_APPS, ...visibleApps };
    return appIds.filter((app) => visible[app]);
  }, [appIds, visibleApps]);
}

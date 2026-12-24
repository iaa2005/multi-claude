import { useSettings } from "@/hooks/useSettings";
import type { SettingsFormState } from "@/hooks/useSettings";
import type { AppTypeFilter } from "@/types/usage";
import { UsageDashboard } from "./UsageDashboard";

interface UsagePageProps {
  /** The app filter carried over when entering from 「查看此应用的用量」 (View this app's usage) on an app page */
  initialAppType?: AppTypeFilter;
  /** Open Settings → Local routing (the 「记录请求用量」 (Record request usage) toggle is there) */
  onOpenRoutingSettings?: () => void;
}

/** Global 「用量统计」 (Usage statistics) page in the sidebar (v7 S6): there is data even without routing enabled (session logs are read). */
export function UsagePage({
  initialAppType,
  onOpenRoutingSettings,
}: UsagePageProps = {}) {
  const { settings, autoSaveSettings } = useSettings();

  const save = async (updates: Partial<SettingsFormState>) => {
    try {
      return (await autoSaveSettings(updates)) != null;
    } catch {
      // useSettings has already reported the save failure; pass the result back
      // to the panel to roll back the optimistically updated refresh interval.
      return false;
    }
  };

  return (
    <UsageDashboard
      refreshIntervalMs={settings?.usageDashboardRefreshIntervalMs}
      onRefreshIntervalChange={(usageDashboardRefreshIntervalMs) =>
        save({ usageDashboardRefreshIntervalMs })
      }
      sessionAutoSyncEnabled={settings?.sessionAutoSyncEnabled ?? true}
      onSessionAutoSyncEnabledChange={(sessionAutoSyncEnabled) =>
        save({ sessionAutoSyncEnabled })
      }
      initialAppType={initialAppType}
      onOpenRoutingSettings={onOpenRoutingSettings}
    />
  );
}

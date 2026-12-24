import { settingsApi } from "@/lib/api";

/**
 * A unified "post-change sync" helper: write the provider currently in use back
 * to the live config of the corresponding app.
 * Doesn't throw; the caller decides the notification strategy from the return
 * value.
 */
export async function syncCurrentProvidersLiveSafe(): Promise<{
  ok: boolean;
  error?: Error;
}> {
  try {
    await settingsApi.syncCurrentProvidersLive();
    return { ok: true };
  } catch (err) {
    const error = err instanceof Error ? err : new Error(String(err ?? ""));
    return { ok: false, error };
  }
}

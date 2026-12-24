/**
 * Local cache of page data (localStorage): show the last results first at the
 * next open, then refresh in the background. It is only "old data" to speed up
 * the first screen; read/write failures (private mode, quota full, corrupt
 * data) are all treated as no cache.
 */
const PREFIX = "cc-switch-cache:";

export function readLocalCache<T>(key: string): T | undefined {
  try {
    const raw = localStorage.getItem(PREFIX + key);
    return raw ? (JSON.parse(raw) as T) : undefined;
  } catch {
    return undefined;
  }
}

export function writeLocalCache(key: string, value: unknown): void {
  try {
    localStorage.setItem(PREFIX + key, JSON.stringify(value));
  } catch {
    // If it cannot be written, so be it; next time load from scratch as usual
  }
}

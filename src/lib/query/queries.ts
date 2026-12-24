import { useRef } from "react";
import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import {
  providersApi,
  settingsApi,
  usageApi,
  sessionsApi,
  type AppId,
} from "@/lib/api";
import type { Provider, Settings, UsageResult, SessionMeta } from "@/types";
import { usageKeys } from "@/lib/query/usage";
import { extractErrorMessage } from "@/utils/errorUtils";

const sortProviders = (
  providers: Record<string, Provider>,
): Record<string, Provider> => {
  const sortedEntries = Object.values(providers)
    .sort((a, b) => {
      const indexA = a.sortIndex ?? Number.MAX_SAFE_INTEGER;
      const indexB = b.sortIndex ?? Number.MAX_SAFE_INTEGER;
      if (indexA !== indexB) {
        return indexA - indexB;
      }

      const timeA = a.createdAt ?? 0;
      const timeB = b.createdAt ?? 0;
      if (timeA === timeB) {
        return a.name.localeCompare(b.name, "zh-CN");
      }
      return timeA - timeB;
    })
    .map((provider) => [provider.id, provider] as const);

  return Object.fromEntries(sortedEntries);
};

export interface ProvidersQueryData {
  providers: Record<string, Provider>;
  currentProviderId: string;
}

export interface UseProvidersQueryOptions {
  isProxyRunning?: boolean; // Whether the proxy service is running
}

/**
 * Query key and fetch function of the provider list. After startup App uses it
 * to prefetch other apps' lists into the cache, so the first switch has data
 * directly without drawing skeletons first.
 */
export const providersQueryOptions = (appId: AppId) => ({
  queryKey: ["providers", appId] as const,
  // The list is small: keep it in the cache even without subscribers, so
  // switching back after the default 5 minutes does not draw skeletons either
  gcTime: Infinity,
  queryFn: async (): Promise<ProvidersQueryData> => {
    let providers: Record<string, Provider> = {};
    let currentProviderId = "";

    try {
      providers = await providersApi.getAll(appId);
    } catch (error) {
      console.error("获取供应商列表失败:", error);
    }

    try {
      currentProviderId = await providersApi.getCurrent(appId);
    } catch (error) {
      console.error("获取当前供应商失败:", error);
    }

    return {
      providers: sortProviders(providers),
      currentProviderId,
    };
  },
});

export const useProvidersQuery = (
  appId: AppId,
  options?: UseProvidersQueryOptions,
): UseQueryResult<ProvidersQueryData> => {
  const { isProxyRunning = false } = options || {};

  // No keepPreviousData: the key changes only with the app, and the placeholder
  // data would be the previous app's list, flashing another app's cards on app
  // switch
  return useQuery({
    ...providersQueryOptions(appId),
    // While the proxy service is running, refresh the provider list every 10
    // seconds, so changes where the backend circuit breaker automatically
    // disables proxy targets are reflected
    refetchInterval: isProxyRunning ? 10000 : false,
  });
};

export const useSettingsQuery = (): UseQueryResult<Settings> => {
  return useQuery({
    queryKey: ["settings"],
    queryFn: async () => settingsApi.get(),
  });
};

export interface UseUsageQueryOptions {
  enabled?: boolean;
  autoQueryInterval?: number; // Auto query interval (minutes), 0 means disabled
}

/** Minimal result shape needed for keep-last-good (both UsageResult / SubscriptionQuota satisfy it). */
export interface UsageLikeResult {
  success: boolean;
  error?: string | null;
}

/** Snapshot of the latest successful result (for keep-last-good). */
export interface LastGoodSnapshot<T> {
  data: T;
  at: number; // Time (ms) the successful result was obtained
}

/** Snapshot type of UsageResult for the script path (historical alias). */
export type LastGoodUsage = LastGoodSnapshot<UsageResult>;

/** How long after the latest success failures keep showing that successful value. */
export const KEEP_LAST_GOOD_MS = 10 * 60 * 1000; // 10 minutes

/**
 * Determines whether a usage/quota query failure is "transient" (can be briefly
 * masked by keep-last-good).
 *
 * Only transient failures allow continuing to show the last success;
 * **deterministic failures** (auth failure, empty API Key, unknown provider,
 * 4xx, script/parse errors, etc.) must surface immediately: the user must see
 * them right after changing/deleting credentials, otherwise expired quota would
 * keep showing until the window ends.
 *
 * Note: the backend already turns pure transport-layer failures (send
 * failure/timeout/interrupted body read) into Err → invoke reject, no longer
 * folding them into `Ok(success:false)`, so they never get here; those failures
 * are handled by the `rejected` branch of [`resolveDisplayUsage`] with the same
 * window. This whitelist mainly covers **HTTP 5xx/429** still returned as
 * `success:false`; matching network-type text is only compatibility redundancy.
 *
 * Uses a **whitelist** and fails safe: any unrecognized error is treated as
 * "non-transient" and surfaces immediately, never wrongly masking deterministic
 * failures. Must be kept in sync with the backend error texts:
 * - native balance/coding_plan/subscription: upstream non-2xx → `"API error
 *   (HTTP <code>…)"`
 * - JS script usage_script: upstream non-2xx → `"HTTP <code> …"`
 *
 * HTTP status: **5xx** (server error, usually transient) and **429** (rate
 * limited, just retry later) count as transient; other **4xx** (auth/client
 * errors, such as 401/403/404) stay deterministic and surface immediately.
 */
export function isTransientUsageError(result: UsageLikeResult): boolean {
  if (result.success) return false;
  const e = result.error?.toLowerCase() ?? "";
  if (!e) return false;

  // Network type (send failure/timeout/failed to read response)
  if (
    e.includes("network error") || // Native path
    e.includes("request failed") || // JS script (en)
    e.includes("请求失败") || // JS script (zh)
    e.includes("failed to read response") || // JS script (en)
    e.includes("读取响应失败") // JS script (zh)
  ) {
    return true;
  }

  // HTTP status code: 5xx and 429 (rate limit) are treated as transient, other
  // 4xx as deterministic. The first "HTTP <code>" in the error text is the
  // upstream status code (native "API error (HTTP 500…)", JS script "HTTP 500
  // …").
  const httpMatch = e.match(/http\s+(\d{3})/);
  if (httpMatch) {
    const status = Number(httpMatch[1]);
    return (status >= 500 && status <= 599) || status === 429;
  }

  return false;
}

/**
 * Pure decision function of keep-last-good (no ref, no clock, `now` injected
 * for testing). Generic over `UsageResult` (script path) and
 * `SubscriptionQuota` (subscription hooks).
 *
 * Policy: when the failure is **transient** (see [`isTransientUsageError`],
 * i.e. 5xx/429 etc.) and the latest success is within `keepMs`, do not erase
 * it, keep showing that successful value, and point `lastQueriedAt` to the time
 * of that success (the relative time naturally goes to "10 minutes ago" and
 * then expires and turns red); beyond the window, or with no successful record,
 * show the failure as usual.
 *
 * **Deterministic failures** (auth/empty key/unknown provider/4xx etc.) not
 *  only surface immediately but also **clear `lastGood`**: the old success
 *  snapshot is no longer trustworthy, otherwise a later network hiccup would
 *  revive the old quota of "invalid config/auth".
 *
 * Transport-layer failures that reject (network/timeout/interrupted body read,
 * turned into Err by the backend) are handled by the `rejected` flag: the last
 * successful `data` retained by react-query is **stale** and cannot be shown
 * indefinitely as a fresh success; it too is shown only within the `keepMs`
 * window (anchored at the last real success time), and beyond it `data` is set
 * empty and the caller synthesizes a failure placeholder. Otherwise a "complete
 * network outage" would be masked longer than a "single 5xx".
 */
export interface ResolveDisplayUsageOptions {
  /** Whether this query ended in a reject (invoke Err; react-query retains the last successful data). */
  rejected?: boolean;
  keepMs?: number;
}

export function resolveDisplayUsage<T extends UsageLikeResult>(
  raw: T | undefined,
  dataUpdatedAt: number,
  prevLastGood: LastGoodSnapshot<T> | null,
  now: number,
  options: ResolveDisplayUsageOptions = {},
): {
  data: T | undefined;
  lastQueriedAt: number | null;
  lastGood: LastGoodSnapshot<T> | null;
} {
  const { rejected = false, keepMs = KEEP_LAST_GOOD_MS } = options;

  if (rejected && raw?.success) {
    // The "success" seen on reject is the old value retained by react-query.
    // Use it to reseed lastGood: anchored at the last real success time
    // (dataUpdatedAt) and derived from the query cache, so the window check
    // still holds after the component remounts and loses the ref.
    const lastGood = { data: raw, at: dataUpdatedAt || now };
    if (now - lastGood.at < keepMs) {
      return { data: raw, lastQueriedAt: lastGood.at, lastGood };
    }
    // Beyond the window: the stale success is no longer shown (the caller
    // synthesizes a failure placeholder). The snapshot is kept rather than
    // cleared: a reject is transient and does not mean the old value lost
    // credibility (consistent with "not clearing" on 5xx); the window is
    // anchored at the success time, so beyond it it naturally stays invalid
    // until the next successful refresh.
    return { data: undefined, lastQueriedAt: lastGood.at, lastGood };
  }

  let lastGood = prevLastGood;
  if (raw?.success) {
    // Success: refresh the snapshot
    lastGood = { data: raw, at: dataUpdatedAt || now };
  } else if (raw && !isTransientUsageError(raw)) {
    // Deterministic failure (auth/empty key/unknown provider/4xx etc.): the old
    // success snapshot is no longer trustworthy, discard it, to avoid a later
    // network hiccup reviving the old quota of "invalid config/auth".
    lastGood = null;
  }

  let data = raw;
  let lastQueriedAt = dataUpdatedAt || null;
  if (
    raw &&
    !raw.success &&
    isTransientUsageError(raw) && // Mask only transient/network failures; deterministic failures surface immediately
    lastGood &&
    now - lastGood.at < keepMs
  ) {
    data = lastGood.data;
    lastQueriedAt = lastGood.at;
  }

  return { data, lastQueriedAt, lastGood };
}

export const useUsageQuery = (
  providerId: string,
  appId: AppId,
  options?: UseUsageQueryOptions,
) => {
  const { enabled = true, autoQueryInterval = 0 } = options || {};

  // Compute staleTime: if there is an auto refresh interval use it; otherwise
  // default 5 minutes. This avoids triggering queries again when switching app
  // pages
  const staleTime =
    autoQueryInterval > 0
      ? autoQueryInterval * 60 * 1000 // Consistent with the refresh interval
      : 5 * 60 * 1000; // Default 5 minutes

  const query = useQuery<UsageResult>({
    queryKey: usageKeys.script(providerId, appId),
    queryFn: async () => usageApi.query(providerId, appId),
    enabled: enabled && !!providerId,
    refetchInterval:
      autoQueryInterval > 0
        ? Math.max(autoQueryInterval, 1) * 60 * 1000 // Minimum 1 minute
        : false,
    refetchIntervalInBackground: true, // Keep querying periodically in the background too
    refetchOnWindowFocus: false,
    // Usage queries go to cross-border/third-party endpoints, and a single
    // network hiccup or transient 5xx should not be judged a failure directly.
    // The backend turns transient transport failures
    // (network/timeout/interrupted body read) into Err → invoke reject, so
    // retry actually takes effect here; the old data retained on reject, like
    // 5xx/429 of Ok(success:false), is only shown within the keep-last-good
    // window of resolveDisplayUsage.
    retry: 1,
    retryDelay: 1500,
    staleTime, // Use the dynamically computed cache time
    gcTime: 10 * 60 * 1000, // Cache kept 10 minutes (after component unmount)
  });

  // Keep-last-good: on failure keep showing the last successful value within a
  // 10 minute window (see resolveDisplayUsage). Each hook instance holds its
  // own ref (per card); writing the ref is idempotent (rewriting the same
  // success has no side effect).
  const lastGoodRef = useRef<LastGoodUsage | null>(null);
  const { data, lastQueriedAt, lastGood } = resolveDisplayUsage(
    query.data,
    query.dataUpdatedAt,
    lastGoodRef.current,
    Date.now(),
    { rejected: query.isError },
  );
  lastGoodRef.current = lastGood;

  return {
    ...query,
    // Rejected with nothing to show (the first query failed, or the retained
    // old success is beyond the window): synthesize a failure placeholder so
    // the footer/card renders a failure state + retry entry, surfacing the
    // reject's error text.
    data:
      data ??
      (query.isError
        ? {
            success: false,
            error: extractErrorMessage(query.error) || undefined,
          }
        : undefined),
    lastQueriedAt,
  };
};

export const useSessionsQuery = () => {
  return useQuery<SessionMeta[]>({
    queryKey: ["sessions"],
    queryFn: async () => sessionsApi.list(),
    staleTime: 30 * 1000,
  });
};

// The session message query has moved to ./sessions (reading page data layer);
// a forward is kept here for old callers
export { useSessionMessagesQuery } from "./sessions";

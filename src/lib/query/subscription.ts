import { useRef } from "react";
import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import { subscriptionApi } from "@/lib/api/subscription";
import type { AppId } from "@/lib/api/types";
import type { ProviderMeta } from "@/types";
import type { SubscriptionQuota } from "@/types/subscription";
import { resolveManagedAccountId } from "@/lib/authBinding";
import { PROVIDER_TYPES } from "@/config/constants";
import { resolveDisplayUsage, type LastGoodSnapshot } from "./queries";
import { extractErrorMessage } from "@/utils/errorUtils";

const REFETCH_INTERVAL = 5 * 60 * 1000; // 5 minutes

export const subscriptionKeys = {
  all: ["subscription"] as const,
  quota: (appId: AppId) => [...subscriptionKeys.all, "quota", appId] as const,
};

/**
 * Failure placeholder when rejected with nothing to show: the first query
 * failed (data is undefined), or the old success retained by react-query is
 * beyond the keep-last-good window: synthesize a failure result so the
 * subscription view still renders "查询失败" (Query failed) + a refresh button,
 * instead of the whole footer disappearing with no way to requery manually.
 */
const QUERY_REJECTED_PLACEHOLDER: SubscriptionQuota = {
  tool: "",
  credentialStatus: "valid",
  credentialMessage: null,
  success: false,
  tiers: [],
  extraUsage: null,
  error: null,
  queriedAt: null,
};

/**
 * Keep-last-good: same policy as useUsageQuery (resolveDisplayUsage).
 *
 * The backend already rejects pure transport failures
 * (network/timeout/interrupted body read): react-query keeps the last data and
 * triggers retry, but that data is stale: pass it to resolveDisplayUsage with
 * the `rejected` flag to be handled with the same window (keep showing within
 * it, surface the failure beyond), consistent with transient failures (HTTP
 * 5xx/429) still returned as `Ok(success:false)`. Deterministic failures
 * (expired/auth/parse) are not masked and surface immediately.
 *
 * `scopeKey` identifies the query identity (appId / bound account id): when the
 * identity changes, discard the old snapshot, to avoid masking a new account's
 * transient failure with the previous account's quota.
 */
function useQuotaKeepLastGood(
  query: UseQueryResult<SubscriptionQuota>,
  scopeKey: string,
) {
  const lastGoodRef = useRef<{
    key: string;
    snap: LastGoodSnapshot<SubscriptionQuota> | null;
  }>({ key: scopeKey, snap: null });
  if (lastGoodRef.current.key !== scopeKey) {
    lastGoodRef.current = { key: scopeKey, snap: null };
  }
  const { data, lastGood } = resolveDisplayUsage(
    query.data,
    query.dataUpdatedAt,
    lastGoodRef.current.snap,
    Date.now(),
    { rejected: query.isError },
  );
  lastGoodRef.current.snap = lastGood;
  return {
    ...query,
    data:
      data ??
      (query.isError
        ? {
            ...QUERY_REJECTED_PLACEHOLDER,
            error: extractErrorMessage(query.error) || null,
          }
        : undefined),
  };
}

export function useSubscriptionQuota(
  appId: AppId,
  enabled: boolean,
  autoQuery = false,
  autoQueryIntervalMinutes = 5,
) {
  const refetchInterval =
    autoQuery && autoQueryIntervalMinutes > 0
      ? Math.max(autoQueryIntervalMinutes, 1) * 60 * 1000
      : false;

  const query = useQuery({
    queryKey: subscriptionKeys.quota(appId),
    queryFn: () => subscriptionApi.getQuota(appId),
    enabled:
      enabled && ["claude", "codex", "gemini", "grokbuild"].includes(appId),
    refetchInterval,
    refetchIntervalInBackground: Boolean(refetchInterval),
    refetchOnWindowFocus: Boolean(refetchInterval),
    staleTime:
      autoQueryIntervalMinutes > 0
        ? Math.max(autoQueryIntervalMinutes, 1) * 60 * 1000
        : REFETCH_INTERVAL,
    retry: 1,
  });

  return useQuotaKeepLastGood(query, appId);
}

export interface UseCodexOauthQuotaOptions {
  enabled?: boolean;
  /** Whether to enable auto polling and refetch on window focus */
  autoQuery?: boolean;
  autoQueryIntervalMinutes?: number;
}

/**
 * Codex OAuth subscription quota query hook (by account ID)
 *
 * Queries quota directly with the ChatGPT account ID managed by cc-switch,
 * reused when showing usage account by account in the auth center. The query
 * key is the same as `useCodexOauthQuota`, so provider cards and the account
 * list bound to the same account automatically deduplicate and share one
 * request cache. When accountId is null use "default" as a placeholder, letting
 * the backend fall back to the default account.
 */
export function useCodexOauthQuotaByAccountId(
  accountId: string | null,
  options: UseCodexOauthQuotaOptions = {},
) {
  const {
    enabled = true,
    autoQuery = false,
    autoQueryIntervalMinutes = 5,
  } = options;
  const refetchInterval =
    autoQuery && autoQueryIntervalMinutes > 0
      ? Math.max(autoQueryIntervalMinutes, 1) * 60 * 1000
      : false;
  const query = useQuery({
    queryKey: ["codex_oauth", "quota", accountId ?? "default"],
    queryFn: () => subscriptionApi.getCodexOauthQuota(accountId),
    enabled,
    refetchInterval,
    refetchIntervalInBackground: Boolean(refetchInterval),
    refetchOnWindowFocus: Boolean(refetchInterval),
    staleTime:
      autoQueryIntervalMinutes > 0
        ? Math.max(autoQueryIntervalMinutes, 1) * 60 * 1000
        : REFETCH_INTERVAL,
    retry: 1,
  });

  return useQuotaKeepLastGood(query, accountId ?? "default");
}

/**
 * Codex OAuth (ChatGPT Plus/Pro reverse proxy) subscription quota query hook
 *
 * Parallel to `useSubscriptionQuota`: data goes through the OAuth token managed
 * by cc-switch rather than the Codex CLI's ~/.codex/auth.json. The account ID
 * is parsed from the authBinding in the provider meta, then delegated to
 * `useCodexOauthQuotaByAccountId`.
 */
export function useCodexOauthQuota(
  meta: ProviderMeta | undefined,
  options: UseCodexOauthQuotaOptions = {},
) {
  const accountId = resolveManagedAccountId(meta, PROVIDER_TYPES.CODEX_OAUTH);
  return useCodexOauthQuotaByAccountId(accountId, options);
}

/**
 * xAI OAuth (SuperGrok reverse proxy) subscription quota query hook
 *
 * Parallel to `useCodexOauthQuota`: data goes through the xAI OAuth token
 * managed by cc-switch rather than the Grok CLI's ~/.grok/auth.json; the
 * backend reuses the same grok.com billing endpoint, so it shows the same quota
 * as the official subscription of the Grok Build section.
 */
export function useXaiOauthQuota(
  meta: ProviderMeta | undefined,
  options: UseCodexOauthQuotaOptions = {},
) {
  const accountId = resolveManagedAccountId(meta, PROVIDER_TYPES.XAI_OAUTH);
  return useXaiOauthQuotaByAccountId(accountId, options);
}

/**
 * xAI OAuth subscription quota (by account ID): used when the auth center shows
 * quota account by account. The query key is the same as `useXaiOauthQuota`, so
 * provider cards bound to the same account share the cache.
 */
export function useXaiOauthQuotaByAccountId(
  accountId: string | null,
  options: UseCodexOauthQuotaOptions = {},
) {
  const { enabled = true, autoQuery = false } = options;
  const query = useQuery({
    queryKey: ["xai_oauth", "quota", accountId ?? "default"],
    queryFn: () => subscriptionApi.getXaiOauthQuota(accountId),
    enabled,
    refetchInterval: autoQuery ? REFETCH_INTERVAL : false,
    refetchIntervalInBackground: autoQuery,
    refetchOnWindowFocus: autoQuery,
    staleTime: REFETCH_INTERVAL,
    retry: 1,
  });

  return useQuotaKeepLastGood(query, accountId ?? "default");
}

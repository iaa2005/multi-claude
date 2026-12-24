import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { proxyApi } from "@/lib/api/proxy";
import { toast } from "@/lib/toast";
import { useTranslation } from "react-i18next";
import type {
  AppModeView,
  GlobalProxyConfig,
  AppProxyConfig,
  ProxyStackWriteError,
  ProxyTakeoverStatus,
} from "@/types/proxy";
import { extractErrorMessage } from "@/utils/errorUtils";
import { getAppLabel } from "@/config/appConfig";

export const proxyKeys = {
  status: ["proxyStatus"] as const,
  takeoverStatus: ["proxyTakeoverStatus"] as const,
  globalConfig: ["globalProxyConfig"] as const,
  clientHost: ["proxyClientHost"] as const,
  appConfig: (appType: string) => ["appProxyConfig", appType] as const,
};

// ========== Proxy server status Hooks ==========

/**
 * Get proxy server status
 */
export function useProxyStatusQuery() {
  return useQuery({
    queryKey: proxyKeys.status,
    queryFn: () => proxyApi.getProxyStatus(),
    // Poll only while the service is running
    refetchInterval: (query) => (query.state.data?.running ? 2000 : false),
    // Keep previous data to avoid flicker
    placeholderData: (previousData) => previousData,
  });
}

/**
 * Get the takeover status of each app
 */
export function useProxyTakeoverStatus(poll = true) {
  return useQuery({
    queryKey: proxyKeys.takeoverStatus,
    queryFn: () => proxyApi.getProxyTakeoverStatus(),
    refetchInterval: poll ? 2000 : false,
    ...(poll
      ? {}
      : {
          placeholderData: (previousData: ProxyTakeoverStatus | undefined) =>
            previousData,
        }),
  });
}

/**
 * Mode state of an app (direct / routing / aggregation, route target, direct
 * provider). Placed under the ["providers", appId] prefix: invalidated together
 * with the provider list on entering/leaving modes and switching providers.
 */
export function useAppMode(appType: string, enabled = true) {
  return useQuery({
    queryKey: ["providers", appType, "mode"] as const,
    queryFn: () => proxyApi.getAppMode(appType),
    enabled,
    placeholderData: (previous: AppModeView | undefined) => previous,
  });
}

/**
 * Direct provider (the one written back when leaving routing in routing mode).
 * Placed under the ["providers", appId] prefix: invalidated together with the
 * provider list on switching or editing providers.
 */
export function useDirectProviderId(appType: string, enabled: boolean) {
  return useQuery({
    queryKey: ["providers", appType, "direct"] as const,
    queryFn: () => proxyApi.getDirectProvider(appType),
    enabled,
  });
}

/**
 * Stack model member list. Placed under the ["providers", appId] prefix:
 * invalidated together with the list on editing or deleting providers.
 */
export function useProxyStack(appType: string, enabled: boolean) {
  return useQuery({
    queryKey: ["providers", appType, "stack"] as const,
    queryFn: () => proxyApi.getProxyStack(appType),
    enabled,
  });
}

function isStackWriteError(error: unknown): error is ProxyStackWriteError {
  return (
    typeof error === "object" &&
    error !== null &&
    typeof (error as ProxyStackWriteError).partial === "boolean"
  );
}

/**
 * Adds a provider to or removes it from Stack models. A running Claude Code
 * reads the changed settings.json, while Codex reads the model catalog only at
 * startup, so after success ask to restart. Two kinds of failure: nothing
 * changed (show the backend error), or partially written (completed on the next
 * operation or restart of MultiClaude). Both redisplay according to the backend
 * state; the frontend does not assume the list is unchanged.
 */
export function useSetProxyStackMember() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();

  return useMutation({
    mutationFn: ({
      appType,
      providerId,
      enabled,
    }: {
      appType: string;
      providerId: string;
      enabled: boolean;
    }) => proxyApi.setProxyStackMember(appType, providerId, enabled),
    onSuccess: (notice, variables) => {
      toast.success(
        t(
          variables.appType === "codex"
            ? "provider.stackSaved"
            : "provider.stackSavedLive",
          { client: getAppLabel(variables.appType) },
        ),
        {
          description: variables.enabled
            ? t("provider.stackReselectHint")
            : undefined,
          closeButton: true,
        },
      );
      if (notice) {
        toast.warning(t(`provider.${notice}`), { closeButton: true });
      }
    },
    onError: (error: unknown) => {
      if (isStackWriteError(error) && error.partial) {
        toast.warning(t("provider.stackPartial"), {
          description: error.message,
          closeButton: true,
        });
        return;
      }
      toast.error(
        t("provider.stackFailed", { error: extractErrorMessage(error) }),
      );
    },
    onSettled: (_data, _error, variables) => {
      queryClient.invalidateQueries({
        queryKey: ["providers", variables.appType],
      });
    },
  });
}

/**
 * When Codex aggregated models are blocked by the route provider's own model
 * catalog (routeOwnsCatalog), switch to the catalog generated by MultiClaude.
 * The client reads the model catalog only at startup, so after success ask to
 * restart; any other remaining notices still pop up.
 */
export function useAdoptCodexStackCatalog() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();

  return useMutation({
    mutationFn: () => proxyApi.adoptCodexStackCatalog(),
    onSuccess: (notice) => {
      toast.success(t("provider.adoptCatalogDone"), { closeButton: true });
      if (notice) {
        toast.warning(t(`provider.${notice}`), { closeButton: true });
      }
    },
    onError: (error: unknown) => {
      toast.error(
        t("provider.adoptCatalogFailed", {
          error: extractErrorMessage(error),
        }),
      );
    },
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: ["providers", "codex"] });
    },
  });
}

/**
 * Restart Codex's managed daemon so it rereads the model catalog. Afterwards
 * re-query the Stack list: on a successful restart the "still using the old
 * model list" notice disappears.
 */
export function useRestartCodexAppServerDaemon() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();

  return useMutation({
    mutationFn: () => proxyApi.restartCodexAppServerDaemon(),
    onSuccess: (outcome) => {
      if (outcome === "notRunning") {
        toast.info(t("proxy.stackMode.codexStale.notRunning"), {
          closeButton: true,
        });
        return;
      }
      toast.success(t("proxy.stackMode.codexStale.restarted"), {
        closeButton: true,
      });
    },
    onError: (error: unknown) => {
      toast.error(
        t("proxy.stackMode.codexStale.failed", {
          error: extractErrorMessage(error),
        }),
      );
    },
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: ["providers", "codex"] });
    },
  });
}

/**
 * Close the "Codex 可能还在用旧的" (Codex may still be using the old one) notice shown
 * when processes cannot be seen: the backend records the current state and
 * warns again only after another change.
 */
export function useAcknowledgeCodexStaleClients() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: () => proxyApi.acknowledgeCodexStaleClients(),
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: ["providers", "codex"] });
    },
  });
}

// ========== Proxy server control Hooks ==========

/**
 * Set app takeover status
 */
export function useSetProxyTakeoverForApp() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({
      appType,
      enabled,
      stack = false,
    }: {
      appType: string;
      enabled: boolean;
      stack?: boolean;
    }) => proxyApi.setProxyTakeoverForApp(appType, enabled, stack),
    onSuccess: (_data, variables) => {
      queryClient.invalidateQueries({ queryKey: proxyKeys.takeoverStatus });
      // Entering/leaving routing mode changes the provider displayed as
      // "current" (in routing mode it is the one routed to).
      queryClient.invalidateQueries({
        queryKey: ["providers", variables.appType],
      });
    },
  });
}

// ========== v3+ global/app-level config Hooks ==========

/**
 * Get the global proxy config
 */
export function useGlobalProxyConfig() {
  return useQuery({
    queryKey: proxyKeys.globalConfig,
    queryFn: () => proxyApi.getGlobalProxyConfig(),
  });
}

/**
 * Update the global proxy config
 */
export function useUpdateGlobalProxyConfig() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();

  return useMutation({
    mutationFn: (config: GlobalProxyConfig) =>
      proxyApi.updateGlobalProxyConfig(config),
    onSuccess: () => {
      toast.success(t("proxy.settings.toast.saved"), { closeButton: true });
      queryClient.invalidateQueries({ queryKey: proxyKeys.globalConfig });
      queryClient.invalidateQueries({ queryKey: proxyKeys.status });
    },
    onError: (error: Error) => {
      toast.error(
        t("proxy.settings.toast.saveFailed", { error: error.message }),
      );
    },
  });
}

/**
 * Get the client address
 */
export function useProxyClientHost() {
  return useQuery({
    queryKey: proxyKeys.clientHost,
    queryFn: () => proxyApi.getProxyClientHost(),
  });
}

/**
 * Save the client address (the backend rewrites clients attached to routing)
 */
export function useSetProxyClientHost() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();

  return useMutation({
    mutationFn: (host: string) => proxyApi.setProxyClientHost(host),
    onSuccess: () => {
      toast.success(t("proxy.settings.toast.saved"), { closeButton: true });
    },
    onError: (error: Error) => {
      toast.error(
        t("proxy.settings.toast.saveFailed", { error: error.message }),
      );
    },
    // Even if the rewrite fails the address is already saved; refresh in both
    // cases
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: proxyKeys.clientHost });
    },
  });
}

/**
 * Get the proxy config of the given app
 */
export function useAppProxyConfig(appType: string) {
  return useQuery({
    queryKey: proxyKeys.appConfig(appType),
    queryFn: () => proxyApi.getProxyConfigForApp(appType),
    enabled: !!appType,
  });
}

/**
 * Update the proxy config of the given app
 */
export function useUpdateAppProxyConfig() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();

  return useMutation({
    mutationFn: (config: AppProxyConfig) =>
      proxyApi.updateProxyConfigForApp(config),
    onSuccess: (_, variables) => {
      toast.success(t("proxy.settings.toast.saved"), { closeButton: true });
      queryClient.invalidateQueries({
        queryKey: proxyKeys.appConfig(variables.appType),
      });
      queryClient.invalidateQueries({
        queryKey: ["autoFailoverEnabled", variables.appType],
      });
      queryClient.invalidateQueries({ queryKey: ["circuitBreakerConfig"] });
      queryClient.invalidateQueries({ queryKey: proxyKeys.status });
    },
    onError: (error: Error) => {
      toast.error(
        t("proxy.settings.toast.saveFailed", { error: error.message }),
      );
    },
  });
}

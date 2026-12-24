/**
 * Proxy service state management Hook
 */

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "@/lib/toast";
import { useTranslation } from "react-i18next";
import { proxyApi } from "@/lib/api/proxy";
import {
  proxyKeys,
  useProxyStatusQuery,
  useProxyTakeoverStatus,
} from "@/lib/query/proxy";
import { extractErrorMessage } from "@/utils/errorUtils";
import { getAppLabel } from "@/config/appConfig";

/**
 * Proxy service state management
 */
export function useProxyStatus() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();

  // Query status (automatic polling)
  const { data: status, isPending: isProxyStatusPending } =
    useProxyStatusQuery();

  // Query the takeover status of each app
  const { data: takeoverStatus, isPending: isTakeoverStatusPending } =
    useProxyTakeoverStatus(false);

  // Start the server (master switch: only starts the service, no takeover)
  const startProxyServerMutation = useMutation({
    mutationFn: () => proxyApi.startProxyServer(),
    onSuccess: (info) => {
      toast.success(
        t("proxy.server.started", {
          address: info.address,
          port: info.port,
          defaultValue: `代理服务已启动 - ${info.address}:${info.port}`,
        }),
        { closeButton: true },
      );
      queryClient.invalidateQueries({ queryKey: proxyKeys.status });
    },
    onError: (error: Error) => {
      const detail =
        extractErrorMessage(error) ||
        t("common.unknown", { defaultValue: "未知错误" });
      toast.error(
        t("proxy.server.startFailed", {
          detail,
          defaultValue: `启动代理服务失败: ${detail}`,
        }),
      );
    },
  });

  // Stop the server (only stops the service, without rewriting / restoring
  // other apps' takeover state)
  const stopProxyServerMutation = useMutation({
    mutationFn: () => proxyApi.stopProxyServer(),
    onSuccess: () => {
      toast.success(
        t("proxy.server.stopped", {
          defaultValue: "代理服务已停止",
        }),
        { closeButton: true },
      );
      queryClient.invalidateQueries({ queryKey: proxyKeys.status });
    },
    onError: (error: Error) => {
      const detail =
        extractErrorMessage(error) ||
        t("common.unknown", { defaultValue: "未知错误" });
      toast.error(
        t("proxy.server.stopFailed", {
          detail,
          defaultValue: `停止代理服务失败: ${detail}`,
        }),
      );
    },
  });

  // Stop the server (master switch off: force restore of all taken-over Live
  // configs)
  const stopWithRestoreMutation = useMutation({
    mutationFn: () => proxyApi.stopProxyWithRestore(),
    onSuccess: () => {
      toast.success(
        t("proxy.stoppedWithRestore", {
          defaultValue: "路由服务已关闭，所有应用已退回直连",
        }),
        { closeButton: true },
      );
      queryClient.invalidateQueries({ queryKey: proxyKeys.status });
      queryClient.invalidateQueries({ queryKey: proxyKeys.takeoverStatus });
      // After falling back to direct, "当前" (current) shows the direct provider
      // again.
      queryClient.invalidateQueries({ queryKey: ["providers"] });
      // Completely remove all provider health status caches (the backend has
      // cleared the database records)
      queryClient.removeQueries({ queryKey: ["providerHealth"] });
      // Completely remove all circuit breaker statistics caches (circuit
      // breaker state has been reset after the proxy stopped)
      queryClient.removeQueries({ queryKey: ["circuitBreakerStats"] });
      // Note: the failover queue and switch state are kept and don't need
      // refreshing
    },
    onError: (error: Error) => {
      const detail =
        extractErrorMessage(error) ||
        t("common.unknown", { defaultValue: "未知错误" });
      toast.error(
        t("proxy.stopWithRestoreFailed", {
          detail,
          defaultValue: `停止失败: ${detail}`,
        }),
      );
    },
  });

  // Turn takeover on / off per app. When stack is true, what is entered is
  // Stack mode (either-or with routing mode)
  const setTakeoverForAppMutation = useMutation({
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
      const appLabel = getAppLabel(variables.appType);

      toast.success(
        variables.enabled
          ? variables.stack
            ? t("proxy.stackMode.enabled", { app: appLabel })
            : t("proxy.takeover.enabled", {
                app: appLabel,
                defaultValue: `已接管 ${appLabel} 配置（请求将走本地代理）`,
              })
          : t("proxy.takeover.disabled", {
              app: appLabel,
              defaultValue: `已恢复 ${appLabel} 配置`,
            }),
        { closeButton: true },
      );
      queryClient.invalidateQueries({ queryKey: proxyKeys.status });
      queryClient.invalidateQueries({ queryKey: proxyKeys.takeoverStatus });
      // In routing mode "当前" (current) is the provider routed to, so it must be
      // refreshed on entering and leaving routing.
      queryClient.invalidateQueries({
        queryKey: ["providers", variables.appType],
      });
    },
    onError: (error: Error) => {
      const detail =
        extractErrorMessage(error) ||
        t("common.unknown", { defaultValue: "未知错误" });
      toast.error(
        t("proxy.takeover.failed", {
          detail,
          defaultValue: `操作失败: ${detail}`,
        }),
      );
    },
  });

  // When switching between routing and Stack in settings: Claude Code and Codex
  // that are in the other mode first fall back to direct
  const exitAppsInModeMutation = useMutation({
    mutationFn: (stack: boolean) => proxyApi.exitProxyAppsInMode(stack),
    onSuccess: (apps) => {
      if (apps.length > 0) {
        toast.success(
          t("proxy.stackMode.exitedToDirect", {
            apps: apps.map(getAppLabel).join(" / "),
          }),
          { closeButton: true },
        );
      }
      queryClient.invalidateQueries({ queryKey: proxyKeys.status });
      queryClient.invalidateQueries({ queryKey: proxyKeys.takeoverStatus });
      for (const app of apps) {
        queryClient.invalidateQueries({ queryKey: ["providers", app] });
      }
    },
    onError: (error: Error) => {
      const detail =
        extractErrorMessage(error) ||
        t("common.unknown", { defaultValue: "未知错误" });
      toast.error(
        t("proxy.takeover.failed", {
          detail,
          defaultValue: `操作失败: ${detail}`,
        }),
      );
    },
  });

  return {
    status,
    isRunning: status?.running || false,
    takeoverStatus,
    isInitialStatusPending: isProxyStatusPending || isTakeoverStatusPending,

    // Start / stop (master switch)
    startProxyServer: startProxyServerMutation.mutateAsync,
    stopProxyServer: stopProxyServerMutation.mutateAsync,
    stopWithRestore: stopWithRestoreMutation.mutateAsync,

    // Per-app takeover switch
    setTakeoverForApp: setTakeoverForAppMutation.mutateAsync,
    exitAppsInMode: exitAppsInModeMutation.mutateAsync,

    // Loading state
    isStarting: startProxyServerMutation.isPending,
    isStoppingServer: stopProxyServerMutation.isPending,
    isPending:
      startProxyServerMutation.isPending ||
      stopProxyServerMutation.isPending ||
      stopWithRestoreMutation.isPending ||
      setTakeoverForAppMutation.isPending ||
      exitAppsInModeMutation.isPending,
  };
}

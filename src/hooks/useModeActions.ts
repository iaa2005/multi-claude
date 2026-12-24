import { useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "@/lib/toast";
import type { AppId } from "@/lib/api";
import { providersApi } from "@/lib/api/providers";
import { proxyApi } from "@/lib/api/proxy";
import { proxyKeys } from "@/lib/query/proxy";
import type { AppMode } from "@/types/proxy";
import { extractErrorMessage } from "@/utils/errorUtils";
import { APP_DISPLAY_NAME } from "@/components/shell/AppGlyph";

/** These clients read config only at startup: rewriting client files requires prompting a restart (Claude Code rereads by itself). */
const RESTART_TO_APPLY = new Set<AppId>(["codex", "gemini", "grokbuild"]);

export interface ModeSnapshot {
  mode: AppMode;
  routeProviderId: string | null;
}

/**
 * Entering / leaving routing and aggregation modes. Entering requires
 * confirmation in a dialog first; returning to direct shows no dialog, and the
 * toast offers "撤销" (Undo), which re-enters with the previous mode and routing
 * target.
 */
export function useModeActions(app: AppId) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const [pending, setPending] = useState(false);
  const appName = APP_DISPLAY_NAME[app];
  const restartHint = RESTART_TO_APPLY.has(app)
    ? t("mode.toast.restartHint", { app: appName })
    : "";

  const refresh = useCallback(async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: proxyKeys.status }),
      queryClient.invalidateQueries({ queryKey: proxyKeys.takeoverStatus }),
      queryClient.invalidateQueries({ queryKey: ["providers", app] }),
    ]);
    providersApi.updateTrayMenu().catch(() => undefined);
  }, [app, queryClient]);

  /** Enter routing / aggregation mode; when already in the other proxy mode the backend writes it in one go, without going through direct. Errors are thrown for the confirmation dialog to display. */
  const enter = useCallback(
    async (
      mode: Exclude<AppMode, "direct">,
      route: string | null,
      routeName?: string,
    ) => {
      setPending(true);
      try {
        await proxyApi.setProxyTakeoverForApp(
          app,
          true,
          mode === "stack",
          route,
        );
        await refresh();
        toast.success(
          mode === "route"
            ? t("mode.toast.enteredRoute", {
                app: appName,
                provider: routeName ?? "",
              })
            : t(
                app === "codex"
                  ? "mode.toast.enteredStack"
                  : "mode.toast.enteredStackLive",
                { app: appName },
              ),
          { closeButton: true },
        );
      } finally {
        setPending(false);
      }
    },
    [app, appName, refresh, t],
  );

  /**
   * Return to direct. When `useProviderId` is non-empty, switch to that
   * provider after returning to direct ("回到直连并使用", return to direct and use).
   * `previous` is the mode before leaving, used for undo.
   */
  const exitToDirect = useCallback(
    async ({
      previous,
      directProviderId,
      useProviderId,
      providerName,
    }: {
      previous: ModeSnapshot;
      directProviderId: string | null;
      useProviderId?: string;
      providerName: string;
    }) => {
      setPending(true);
      try {
        await proxyApi.setProxyTakeoverForApp(app, false);
        if (useProviderId && useProviderId !== directProviderId) {
          await providersApi.switch(useProviderId, app);
        }
        await refresh();
        const undo = async () => {
          try {
            if (
              useProviderId &&
              directProviderId &&
              useProviderId !== directProviderId
            ) {
              await providersApi.switch(directProviderId, app);
            }
            await proxyApi.setProxyTakeoverForApp(
              app,
              true,
              previous.mode === "stack",
              previous.routeProviderId,
            );
            await refresh();
          } catch (error) {
            toast.error(
              t("mode.toast.failed", {
                detail: extractErrorMessage(error) || t("common.unknown"),
              }),
            );
          }
        };
        toast.success(
          [
            t("mode.toast.exited", { app: appName, provider: providerName }),
            restartHint,
          ]
            .filter(Boolean)
            .join(""),
          {
            closeButton: true,
            duration: 8000,
            action:
              previous.mode !== "direct"
                ? { label: t("mode.toast.undo"), onClick: () => void undo() }
                : undefined,
          },
        );
      } catch (error) {
        toast.error(
          t("mode.toast.failed", {
            detail: extractErrorMessage(error) || t("common.unknown"),
          }),
        );
        await refresh();
      } finally {
        setPending(false);
      }
    },
    [app, appName, refresh, restartHint, t],
  );

  return { enter, exitToDirect, pending, restartHint };
}

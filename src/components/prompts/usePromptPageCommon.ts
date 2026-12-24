import React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { toast } from "@/lib/toast";
import { settingsApi, type AppId } from "@/lib/api";
import { promptKeys, usePromptFileLocationQuery } from "@/lib/query/prompts";
import { extractErrorMessage } from "@/utils/errorUtils";
import type { PromptMoreItem } from "./PromptPageFrame";
import { copyText, promptFileName, showPromptToast } from "./promptUtils";

/** Common to the prompt page: target file location, refreshing other caches after writing, copying to other apps. */
export function usePromptPageCommon(appId: AppId) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const location = usePromptFileLocationQuery(appId);
  const fileName = promptFileName(appId);
  const displayPath = location.data?.displayPath ?? fileName;

  const invalidate = React.useCallback(() => {
    void queryClient.invalidateQueries({ queryKey: promptKeys.all });
  }, [queryClient]);

  const moreItems = (
    importItem: PromptMoreItem,
    copyPath: { label: string; path: string | undefined },
  ): PromptMoreItem[] => [
    importItem,
    {
      key: "open-folder",
      label: t("prompts.openFolder"),
      onSelect: () => {
        settingsApi.openConfigFolder(appId).catch((error: unknown) => {
          toast.error(t("prompts.openFolderFailed"), {
            description: extractErrorMessage(error) || undefined,
          });
        });
      },
    },
    {
      key: "copy-path",
      label: copyPath.label,
      onSelect: () => {
        const path = copyPath.path;
        if (!path) return;
        void copyText(path).then((ok) => {
          if (ok)
            showPromptToast(t, { title: t("prompts.copiedPath", { path }) });
          else toast.error(t("prompts.copyFailed"));
        });
      },
    },
  ];

  return { location, fileName, displayPath, invalidate, moreItems };
}

/** Second line of the toast after enable / disable: Hermes says when the session takes effect, Pi says /reload. */
export function toggleEffectText(
  t: (key: string) => string,
  appId: AppId,
  enabled: boolean,
): string {
  if (appId === "hermes") {
    return t(enabled ? "prompts.toast.hermesOn" : "prompts.toast.hermesOff");
  }
  if (appId === "pi") return t("pi.prompts.reloadNotice");
  return "";
}

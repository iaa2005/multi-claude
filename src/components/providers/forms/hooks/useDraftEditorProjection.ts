import { useCallback, useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { toast } from "@/lib/toast";
import { providersApi, type AppId } from "@/lib/api";
import type { ProviderMeta } from "@/types";
import { extractErrorMessage } from "@/utils/errorUtils";

/** The editor projection can't read the client config file (e.g. it was broken by hand editing): the editor falls back to showing the saved content. */
export function toastEditorViewFailed(t: TFunction, error: unknown) {
  toast.error(
    t("provider.editorViewFailed", {
      defaultValue:
        "无法读取客户端配置文件，下面显示的是保存的供应商配置：{{error}}",
      error: extractErrorMessage(error),
    }),
  );
}

/**
 * The projected base and the draft (preset or template) projected into it. The
 * base is `null` while the projection is in progress or has failed. Both are
 * handed to the backend on save: fields that are in the base but not in the
 * draft were brought in from live and don't belong to the new provider.
 */
export type EditorBaseChange = (
  base: Record<string, unknown> | null,
  draft?: Record<string, unknown>,
) => void;

/**
 * Add dialog (Codex, Gemini CLI, Grok Build): project the preset or template
 * onto the current config file for display, with the same rules as the editor
 * (the projection is computed by the backend). The result is handed to
 * `onEditorBaseChange` and used as the base of the three-way comparison on
 * save; `null` while the projection is in progress or has failed, in which case
 * saving falls back to only storing the provider.
 */
export function useDraftEditorProjection(
  appId: AppId,
  onEditorBaseChange?: EditorBaseChange,
) {
  const { t } = useTranslation();
  // When presets are switched in succession, only the last request counts.
  const sequence = useRef(0);

  useEffect(
    () => () => {
      sequence.current += 1;
    },
    [appId, onEditorBaseChange],
  );

  const projectDraft = useCallback(
    (
      settings: Record<string, unknown>,
      category: string | undefined,
      apply: (shown: Record<string, unknown>) => void,
      meta?: ProviderMeta,
    ) => {
      if (!onEditorBaseChange) return;
      const current = ++sequence.current;
      onEditorBaseChange(null);
      providersApi
        .getEditorView(appId, settings, category, undefined, meta)
        .then((view) => {
          if (current !== sequence.current) return;
          apply(view.settings);
          onEditorBaseChange(view.settings, settings);
        })
        .catch((error: unknown) => {
          if (current !== sequence.current) return;
          toastEditorViewFailed(t, error);
        });
    },
    [appId, onEditorBaseChange, t],
  );

  /** Projection no longer needed (e.g. switched to an official card with no config editor): invalidate the in-flight request. */
  const clearDraftProjection = useCallback(() => {
    if (!onEditorBaseChange) return;
    sequence.current += 1;
    onEditorBaseChange(null);
  }, [onEditorBaseChange]);

  return { projectDraft, clearDraftProjection };
}

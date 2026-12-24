import { useCallback, useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { toast } from "@/lib/toast";
import { modelsDevQueryOptions, type ModelsDevResponse } from "@/lib/modelsDev";
import {
  resolveModelMetadata,
  type ModelMetadataSource,
  type PresetModelSource,
  type ResolvedModelMetadata,
} from "@/lib/modelMetadata";
import { useLatestRef } from "./useLatestRef";

const FILLED_TOAST_ID = "model-metadata-filled";

/**
 * After the form selects a model from the fetched list, call `fill(modelId,
 * apply)` to fill in the empty parameters of that row.
 *
 * `apply(metadata)` fills the parameters into the row that is still this model
 * at that time and commits, returning whether any field was actually changed.
 * It is called at most twice: once right away (same-address preset + cached
 * models.dev), and once more when models.dev data arrives late, so the caller
 * first commits the "model ID change", and `apply` reads the latest row,
 * confirms the model wasn't changed by the user and only fills empty fields.
 * When something changed, the user is prompted here to check it; several models
 * filled in the same round (batch add, two arrivals one after the other) are
 * merged into one notice. Models added from the selection popup pass `silent`:
 * the popup already showed these parameters, so no further notice.
 *
 * When `prefetch` is true (the model list has already been fetched), download
 * models.dev ahead of time, sharing the same query cache with price import;
 * when offline or the download fails, only the preset values are used, without
 * disturbing the user.
 */
export function useModelMetadataFill({
  baseUrl,
  presets,
  prefetch,
}: {
  baseUrl: string;
  presets: () => readonly PresetModelSource[];
  prefetch: boolean;
}) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  // Download only, don't subscribe: the form doesn't read this data, so there
  // is no need to re-render when it arrives.
  useEffect(() => {
    if (prefetch) void queryClient.prefetchQuery(modelsDevQueryOptions);
  }, [prefetch, queryClient]);

  const baseUrlRef = useLatestRef(baseUrl);
  const presetsRef = useLatestRef(presets);

  const pending = useRef<{
    models: Set<string>;
    sources: Set<ModelMetadataSource>;
    timer?: ReturnType<typeof setTimeout>;
  }>({ models: new Set(), sources: new Set() });
  useEffect(() => () => clearTimeout(pending.current.timer), []);

  const notify = useCallback(
    (modelId: string, sources: readonly ModelMetadataSource[]) => {
      const batch = pending.current;
      batch.models.add(modelId);
      for (const source of sources) batch.sources.add(source);
      clearTimeout(batch.timer);
      batch.timer = setTimeout(() => {
        const models = [...batch.models];
        const fromPreset = batch.sources.has("preset");
        const fromModelsDev = batch.sources.has("models-dev");
        batch.models.clear();
        batch.sources.clear();
        const source =
          fromPreset && fromModelsDev
            ? t("providerForm.modelMetadataSourceBoth", {
                defaultValue: "预设和 models.dev",
              })
            : fromPreset
              ? t("providerForm.modelMetadataSourcePreset", {
                  defaultValue: "预设",
                })
              : "models.dev";
        toast.info(
          models.length === 1
            ? t("providerForm.modelMetadataFilled", {
                model: models[0],
                source,
                defaultValue:
                  "已补全 {{model}} 的上下文等参数（来源：{{source}}），请核对",
              })
            : t("providerForm.modelMetadataFilledMany", {
                count: models.length,
                source,
                defaultValue:
                  "已补全 {{count}} 个模型的上下文等参数（来源：{{source}}），请核对",
              }),
          { id: FILLED_TOAST_ID },
        );
      }, 50);
    },
    [t],
  );

  return useCallback(
    (
      modelId: string,
      apply: (metadata: ResolvedModelMetadata) => boolean,
      options?: {
        /** The address this row actually requests (passed in when overridden at the model level); defaults to the form's address. */
        baseUrl?: string;
        silent?: boolean;
      },
    ): void => {
      const resolve = (modelsDev?: ModelsDevResponse) =>
        resolveModelMetadata(modelId, {
          baseUrl: options?.baseUrl || baseUrlRef.current,
          presets: presetsRef.current(),
          modelsDev,
        });
      const run = (metadata: ResolvedModelMetadata | null) => {
        if (metadata && apply(metadata) && !options?.silent) {
          notify(modelId, metadata.sources);
        }
      };

      const cached = queryClient.getQueryData(modelsDevQueryOptions.queryKey);
      run(resolve(cached));
      if (cached) return;
      queryClient
        .fetchQuery(modelsDevQueryOptions)
        .then((data) => run(resolve(data)))
        .catch(() => {
          // Offline or models.dev unavailable: keep things as filled by the
          // preset values.
        });
    },
    [baseUrlRef, notify, presetsRef, queryClient],
  );
}

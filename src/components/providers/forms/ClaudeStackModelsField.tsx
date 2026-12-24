import { useTranslation } from "react-i18next";
import { Plus, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { HelpTip } from "@/components/ui/help-tip";
import { HoverTip } from "@/components/ui/hover-tip";
import { FormLabel } from "@/components/ui/form";
import { ImeSafeInput } from "@/components/ui/ime-safe-input";
import { Input } from "@/components/ui/input";
import type { FetchedModel } from "@/lib/api/model-fetch";
import type { ClaudeStackModel } from "@/types";
import { ONE_M_WINDOW } from "@/lib/contextWindow";
import {
  FetchedModelPicker,
  type FetchedModelSelection,
} from "./FetchedModelPicker";
import { ContextWindowInput } from "./ContextWindowInput";
import { ModelDropdown } from "./shared";
import {
  hasClaudeOneMMarker,
  stripClaudeOneMMarker,
} from "./hooks/useModelState";

/** One row in the form: an extra frontend-only row id, so inputs do not shift when a row is deleted. */
export type ClaudeStackModelRow = ClaudeStackModel & { rowId: string };

let nextRowId = 0;

export function createClaudeStackModelRow(
  seed?: Partial<ClaudeStackModel>,
): ClaudeStackModelRow {
  nextRowId += 1;
  return { model: "", ...seed, rowId: `stack-model-${nextRowId}` };
}

/**
 * The shape saved into `meta.stackModels`: remove empty rows, turn `[1M]`
 * written in model names into `oneM`, merge same names (1M if any is 1M, taking
 * the first filled display name and window). When a window is filled, `oneM` is
 * decided by the window.
 */
export function normalizeClaudeStackModels(
  rows: ClaudeStackModel[],
): ClaudeStackModel[] {
  const result: ClaudeStackModel[] = [];
  for (const row of rows) {
    const raw = row.model.trim();
    const model = stripClaudeOneMMarker(raw).trim();
    if (!model) continue;
    const contextWindow = row.contextWindow || undefined;
    const oneM = contextWindow
      ? contextWindow >= ONE_M_WINDOW
      : row.oneM === true || hasClaudeOneMMarker(raw);
    const displayName = row.displayName?.trim() || undefined;
    const existing = result.find((entry) => entry.model === model);
    if (existing) {
      if (!existing.contextWindow) {
        if (contextWindow) {
          existing.contextWindow = contextWindow;
          existing.oneM = oneM || undefined;
        } else if (oneM) {
          existing.oneM = true;
        }
      }
      if (!existing.displayName && displayName) {
        existing.displayName = displayName;
      }
      continue;
    }
    result.push({
      model,
      ...(displayName ? { displayName } : {}),
      ...(oneM ? { oneM: true } : {}),
      ...(contextWindow ? { contextWindow } : {}),
    });
  }
  return result;
}

/** Fields in the model mapping: `ANTHROPIC_MODEL` and each tier, in the order of the backend `mode::stack::mapped_models`. */
const MAPPED_MODEL_FIELDS: Array<[string, string | null]> = [
  ["ANTHROPIC_MODEL", null],
  ["ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME"],
  ["ANTHROPIC_DEFAULT_SONNET_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME"],
  ["ANTHROPIC_DEFAULT_HAIKU_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME"],
  ["ANTHROPIC_DEFAULT_FABLE_MODEL", "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME"],
];

/**
 * Models the backend publishes when no list is configured (consistent with
 * `mode::stack::mapped_models`): the main model and each tier in the model
 * mapping, deduplicated by name after removing the 1M mark, 1M if any has the
 * mark, with the display name of the corresponding tier.
 */
export function claudeStackModelsFromEnv(
  env: Record<string, unknown> | undefined,
): ClaudeStackModel[] {
  const rows: ClaudeStackModel[] = [];
  for (const [modelKey, nameKey] of MAPPED_MODEL_FIELDS) {
    const raw = env?.[modelKey];
    if (typeof raw !== "string") continue;
    const nameRaw = nameKey ? env?.[nameKey] : undefined;
    rows.push({
      model: raw,
      displayName: typeof nameRaw === "string" ? nameRaw : undefined,
    });
  }
  return normalizeClaudeStackModels(rows);
}

interface ClaudeStackModelsFieldProps {
  rows: ClaudeStackModelRow[];
  onRowsChange: (rows: ClaudeStackModelRow[]) => void;
  /** Models fetched from upstream: used by batch checking and each row's dropdown. */
  fetchedModels: FetchedModel[];
  onFetchModels: () => void;
  isFetchingModels: boolean;
  /** Provider address: the selection popup queries each model's window and other parameters by it. */
  baseUrl?: string;
}

/**
 * Models this provider publishes to the Claude Code model picker in Stack mode.
 * The first is this provider's default model: when it is set as default, Claude
 * Code startup, background tasks and subagent aliases use it.
 */
export function ClaudeStackModelsField({
  rows,
  onRowsChange,
  fetchedModels,
  onFetchModels,
  isFetchingModels,
  baseUrl = "",
}: ClaudeStackModelsFieldProps) {
  const { t } = useTranslation();

  const updateRow = (rowId: string, patch: Partial<ClaudeStackModel>) =>
    onRowsChange(
      rows.map((row) => (row.rowId === rowId ? { ...row, ...patch } : row)),
    );

  const applyFetchedModels = ({ add, remove }: FetchedModelSelection) => {
    const removed = new Set(remove);
    const kept = rows.filter(
      (row) => !removed.has(stripClaudeOneMMarker(row.model).trim()),
    );
    const configured = new Set(
      kept.map((row) => stripClaudeOneMMarker(row.model).trim()),
    );
    const additions = add
      .filter((id) => !configured.has(id))
      .map((id) => createClaudeStackModelRow({ model: id }));
    onRowsChange([...kept, ...additions]);
  };

  return (
    <div className="space-y-3">
      <div className="space-y-1">
        <div className="flex items-center justify-between gap-3">
          <div className="flex items-center gap-0.5">
            <FormLabel>
              {t("providerForm.stackModelsLabel", { defaultValue: "模型列表" })}
            </FormLabel>
            <HelpTip
              title={t("providerForm.stackModelsLabel", {
                defaultValue: "模型列表",
              })}
            >
              {t("providerForm.stackModelDefaultHelp", {
                defaultValue:
                  "这些模型会出现在 Claude Code 的 /model 里，选中后请求直达这家。第一行是默认模型，也会写成这张卡的 ANTHROPIC_MODEL。",
              })}
            </HelpTip>
          </div>
          <div className="flex gap-2">
            <FetchedModelPicker
              models={fetchedModels}
              configuredModelIds={rows.map((row) =>
                stripClaudeOneMMarker(row.model).trim(),
              )}
              onApply={applyFetchedModels}
              onFetch={onFetchModels}
              isFetching={isFetchingModels}
              metadataSource={{ baseUrl }}
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() =>
                onRowsChange([...rows, createClaudeStackModelRow()])
              }
              className="h-7 gap-1"
            >
              <Plus className="h-3.5 w-3.5" />
              {t("providerForm.addStackModel", { defaultValue: "手动添加" })}
            </Button>
          </div>
        </div>
      </div>

      {rows.length === 0 ? (
        <p className="text-xs leading-relaxed text-fg-2">
          {t("providerForm.stackModelsEmpty", {
            defaultValue:
              "未配置模型：把这家加入聚合后，模型选择器里不会多出它的模型",
          })}
        </p>
      ) : (
        <div className="space-y-2">
          <div className="hidden grid-cols-[1fr_minmax(0,1fr)_96px_36px] gap-2 px-1 text-xs font-medium text-fg-2 md:grid">
            <span>
              {t("providerForm.modelDisplayNameLabel", {
                defaultValue: "显示名称",
              })}
            </span>
            <span>
              {t("providerForm.requestModelLabel", {
                defaultValue: "实际请求模型",
              })}
            </span>
            <span className="flex items-center gap-0.5">
              {t("providerForm.contextWindowLabel", {
                defaultValue: "上下文窗口",
              })}
              <HelpTip
                title={t("providerForm.contextWindowLabel", {
                  defaultValue: "上下文窗口",
                })}
              >
                {t("providerForm.contextWindowStackHelp", {
                  defaultValue:
                    "填模型的真实窗口：200K、1M、4M，或准确的 token 数。Claude Code 只有一个全局窗口，聚合时取所有模型里最小的；超过 1M 的值只有在每个聚合模型都超过 1M 时才生效。",
                })}
              </HelpTip>
            </span>
            <span />
          </div>
          {rows.map((row) => {
            const modelBase = stripClaudeOneMMarker(row.model).trim();
            return (
              <div
                key={row.rowId}
                className="grid grid-cols-1 gap-2 md:grid-cols-[1fr_minmax(0,1fr)_96px_36px]"
              >
                <ImeSafeInput
                  value={row.displayName ?? ""}
                  onValueChange={(value) =>
                    updateRow(row.rowId, { displayName: value })
                  }
                  placeholder={
                    modelBase ||
                    t("providerForm.modelDisplayNamePlaceholder", {
                      defaultValue: "例如 DeepSeek V4 Pro",
                    })
                  }
                  aria-label={t("providerForm.modelDisplayNameLabel", {
                    defaultValue: "显示名称",
                  })}
                  autoComplete="off"
                />
                <div className="flex gap-1">
                  <Input
                    value={row.model}
                    onChange={(event) =>
                      updateRow(row.rowId, { model: event.target.value })
                    }
                    placeholder={t("providerForm.stackModelPlaceholder", {
                      defaultValue: "例如 deepseek-v4-pro",
                    })}
                    aria-label={t("providerForm.requestModelLabel", {
                      defaultValue: "实际请求模型",
                    })}
                    autoComplete="off"
                    className="flex-1"
                  />
                  {fetchedModels.length > 0 && (
                    <ModelDropdown
                      models={fetchedModels}
                      onSelect={(id) => updateRow(row.rowId, { model: id })}
                    />
                  )}
                </div>
                <ContextWindowInput
                  contextWindow={row.contextWindow}
                  oneM={row.oneM === true || hasClaudeOneMMarker(row.model)}
                  onChange={(value) =>
                    updateRow(row.rowId, {
                      model: stripClaudeOneMMarker(row.model),
                      ...value,
                    })
                  }
                  placeholder={t("providerForm.contextWindowPlaceholder", {
                    defaultValue: "自动",
                  })}
                  aria-label={t("providerForm.contextWindowLabel", {
                    defaultValue: "上下文窗口",
                  })}
                />
                <HoverTip content={t("common.delete")}>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    onClick={() =>
                      onRowsChange(
                        rows.filter((other) => other.rowId !== row.rowId),
                      )
                    }
                    aria-label={t("common.delete")}
                    className="h-9 w-9 text-fg-2 hover:text-destructive"
                  >
                    <Trash2 className="h-4 w-4" />
                  </Button>
                </HoverTip>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

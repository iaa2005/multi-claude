import { useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Download, ListChecks, Loader2, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { HoverTip } from "@/components/ui/hover-tip";
import { SearchField } from "@/components/ui/search-field";
import { CHECKBOX_CLASS, V7Dialog } from "@/components/mcp/formBits";
import type { FetchedModel } from "@/lib/api/model-fetch";
import {
  resolveModelMetadata,
  type PresetModelSource,
} from "@/lib/modelMetadata";
import { modelsDevQueryOptions } from "@/lib/modelsDev";
import { cn } from "@/lib/utils";

export interface FetchedModelSelection {
  /** Newly ticked models, in the order shown in the dialog */
  add: string[];
  /** Unticked configured models */
  remove: string[];
}

interface ModelMetadataSourceProps {
  baseUrl: string;
  presets?: () => readonly PresetModelSource[];
}

interface FetchedModelPickerProps {
  models: FetchedModel[];
  /** Model IDs already in the list (normalized by the caller's own rules, e.g. removing [1m]) */
  configuredModelIds: string[];
  onApply: (selection: FetchedModelSelection) => void;
  onFetch: () => void;
  isFetching: boolean;
  /**
   * Look up each model's window, reasoning and image input by this address and
   * preset, shown in the row (read-only).
   * Uses the same lookup as filling parameters after adding, so what you see is
   * what will be filled in.
   */
  metadataSource?: ModelMetadataSourceProps;
}

/** Use 1024 units when the window divides evenly by a power of 2 (262144 → 256K), otherwise 1000 (200000 → 200K). */
function formatContextWindow(tokens: number): string {
  const base = tokens % 1024 === 0 ? 1024 : 1000;
  if (tokens >= base * base) {
    return `${Number((tokens / (base * base)).toPrecision(3))}M`;
  }
  if (tokens >= base) return `${Number((tokens / base).toPrecision(3))}K`;
  return String(tokens);
}

/**
 * The "Fetch model list" button next to the model list title and the selection
 * dialog.
 *
 * The dialog opens automatically after a successful fetch; once fetched, the
 * button becomes "Select models" and opens directly, with refresh inside the
 * dialog.
 * The tick state is simply "whether it is in the list": configured models are
 * all ticked on open, and unticking removes them; additions and removals are
 * only handed to the caller on "Apply", and cancel changes nothing. Models that
 * are configured but not returned by the provider are listed separately at the
 * top.
 */
export function FetchedModelPicker({
  models,
  configuredModelIds,
  onApply,
  onFetch,
  isFetching,
  metadataSource,
}: FetchedModelPickerProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  // Fetch started by clicking the button: open the dialog only if a new list is
  // obtained at the end (not opened on a failed pre-check, error or empty list)
  const [awaiting, setAwaiting] = useState<FetchedModel[] | null>(null);

  useEffect(() => {
    if (!awaiting || isFetching) return;
    setAwaiting(null);
    if (models !== awaiting && models.length > 0) setOpen(true);
  }, [awaiting, isFetching, models]);

  const startFetch = () => {
    setAwaiting(models);
    onFetch();
  };

  const hasModels = models.length > 0;

  return (
    <>
      <Button
        type="button"
        variant="outline"
        size="sm"
        onClick={hasModels ? () => setOpen(true) : startFetch}
        disabled={isFetching}
        className="h-7 gap-1"
      >
        {isFetching ? (
          <Loader2 className="h-3.5 w-3.5 animate-spin" />
        ) : hasModels ? (
          <ListChecks className="h-3.5 w-3.5" />
        ) : (
          <Download className="h-3.5 w-3.5" />
        )}
        {hasModels
          ? t("providerForm.modelPicker.title")
          : t("providerForm.fetchModels")}
      </Button>

      {/* The dialog content is only mounted while open: each opening redrafts the ticks from the current list */}
      <V7Dialog open={open} width={560} onOpenChange={setOpen}>
        <FetchedModelPickerBody
          models={models}
          configuredModelIds={configuredModelIds}
          onApply={(selection) => {
            if (selection.add.length > 0 || selection.remove.length > 0) {
              onApply(selection);
            }
            setOpen(false);
          }}
          onCancel={() => setOpen(false)}
          onFetch={onFetch}
          isFetching={isFetching}
          metadataSource={metadataSource}
        />
      </V7Dialog>
    </>
  );
}

function FetchedModelPickerBody({
  models,
  configuredModelIds,
  onApply,
  onCancel,
  onFetch,
  isFetching,
  metadataSource,
}: Omit<FetchedModelPickerProps, "onApply"> & {
  onApply: (selection: FetchedModelSelection) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const configured = [
    ...new Set(configuredModelIds.map((id) => id.trim()).filter(Boolean)),
  ];
  const [query, setQuery] = useState("");
  const [onlySelected, setOnlySelected] = useState(false);
  const [draft, setDraft] = useState<Set<string>>(() => new Set(configured));

  const fetchedIds = new Set(models.map((model) => model.id));
  const extraIds = configured.filter((id) => !fetchedIds.has(id));
  const normalized = query.trim().toLowerCase();
  const matches = (id: string, ownedBy?: string | null) =>
    (!onlySelected || draft.has(id)) &&
    (!normalized ||
      id.toLowerCase().includes(normalized) ||
      !!ownedBy?.toLowerCase().includes(normalized));
  const visibleExtra = extraIds.filter((id) => matches(id));
  const visibleFetched = models.filter((model) =>
    matches(model.id, model.ownedBy),
  );
  const visibleIds = [...visibleExtra, ...visibleFetched.map((m) => m.id)];
  const allIds = [...extraIds, ...models.map((model) => model.id)];
  const selectedCount = allIds.filter((id) => draft.has(id)).length;

  // The form has already prefetched models.dev by the time the model list is
  // fetched, so it is usually in the cache.
  const { data: modelsDev } = useQuery({
    ...modelsDevQueryOptions,
    enabled: !!metadataSource,
  });
  const baseUrl = metadataSource?.baseUrl;
  const presets = metadataSource?.presets;
  const allIdsKey = allIds.join("\n");
  const summaries = useMemo(() => {
    const result = new Map<string, string>();
    if (baseUrl === undefined) return result;
    const presetSources = presets?.();
    for (const id of allIdsKey.split("\n")) {
      const metadata = resolveModelMetadata(id, {
        baseUrl,
        presets: presetSources,
        modelsDev,
      });
      if (!metadata) continue;
      const parts: string[] = [];
      if (metadata.contextWindow) {
        parts.push(formatContextWindow(metadata.contextWindow));
      }
      if (metadata.reasoning || metadata.reasoningEfforts?.length) {
        parts.push(t("providerForm.modelPicker.reasoning"));
      }
      if (metadata.inputModalities?.includes("image")) {
        parts.push(t("providerForm.modelPicker.image"));
      }
      if (parts.length > 0) result.set(id, parts.join(" · "));
    }
    return result;
  }, [allIdsKey, baseUrl, modelsDev, presets, t]);

  const setChecked = (ids: string[], checked: boolean) =>
    setDraft((prev) => {
      const next = new Set(prev);
      for (const id of ids) {
        if (checked) next.add(id);
        else next.delete(id);
      }
      return next;
    });

  const apply = () => {
    const configuredSet = new Set(configured);
    onApply({
      add: models
        .map((model) => model.id)
        .filter((id) => draft.has(id) && !configuredSet.has(id)),
      remove: configured.filter((id) => !draft.has(id)),
    });
  };

  // The vendor column has a fixed width so the parameter column aligns
  // vertically; it takes no space when no model has a vendor.
  const showOwner = models.some((model) => model.ownedBy);
  const renderRow = (id: string, ownedBy: string | null, first: boolean) => (
    <li key={id} className={cn(!first && "border-t border-border")}>
      <label className="flex cursor-pointer items-center gap-2.5 py-2 pe-3 ps-3.5 hover:bg-subtle">
        <input
          type="checkbox"
          className={CHECKBOX_CLASS}
          aria-label={id}
          checked={draft.has(id)}
          onChange={(event) => setChecked([id], event.target.checked)}
        />
        <span className="min-w-0 flex-1 truncate text-body" title={id}>
          {id}
        </span>
        {summaries.has(id) && (
          <span className="shrink-0 text-caption tabular-nums text-fg-2">
            {summaries.get(id)}
          </span>
        )}
        {showOwner && (
          <span
            className="w-20 shrink-0 truncate text-end text-caption text-fg-3"
            title={ownedBy ?? undefined}
          >
            {ownedBy}
          </span>
        )}
      </label>
    </li>
  );

  const groupHeading = (label: string) => (
    <li className="sticky top-0 z-[1] border-b border-border bg-subtle px-3.5 py-1.5 text-caption font-medium text-fg-2">
      {label}
    </li>
  );

  return (
    <>
      <div className="flex shrink-0 items-start justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-1">
          <DialogTitle className="text-section">
            {t("providerForm.modelPicker.title")}
          </DialogTitle>
          <DialogDescription className="text-caption text-fg-2">
            {t("providerForm.modelPicker.lead")}
          </DialogDescription>
        </div>
        <HoverTip content={t("providerForm.modelPicker.refresh")}>
          <Button
            type="button"
            variant="quiet"
            size="icon-compact"
            aria-label={t("providerForm.modelPicker.refresh")}
            disabled={isFetching}
            onClick={onFetch}
          >
            <RefreshCw
              className={cn("h-3.5 w-3.5", isFetching && "animate-spin")}
            />
          </Button>
        </HoverTip>
      </div>

      <div className="flex shrink-0 flex-col gap-2">
        <div className="flex items-center gap-2">
          <SearchField
            containerClassName="flex-1"
            value={query}
            onValueChange={setQuery}
            clearLabel={t("common.clear")}
            placeholder={t("providerForm.searchModelPlaceholder")}
            aria-label={t("providerForm.searchModelPlaceholder")}
            autoComplete="off"
            autoFocus
            onKeyDown={(event) => {
              if (event.key === "Enter") event.preventDefault();
            }}
          />
          <Button
            type="button"
            variant="quiet"
            size="compact"
            disabled={visibleIds.length === 0}
            onClick={() => setChecked(visibleIds, true)}
          >
            {t("providerForm.modelPicker.selectAll")}
          </Button>
          <Button
            type="button"
            variant="quiet"
            size="compact"
            disabled={visibleIds.length === 0}
            onClick={() => setChecked(visibleIds, false)}
          >
            {t("providerForm.modelPicker.selectNone")}
          </Button>
        </div>
        <div className="flex items-center justify-between gap-3 text-caption text-fg-2">
          <span role="status">
            {t("providerForm.modelPicker.selectedCount", {
              selected: selectedCount,
              total: allIds.length,
            })}
          </span>
          <label className="flex cursor-pointer items-center gap-1.5">
            <input
              type="checkbox"
              className={CHECKBOX_CLASS}
              checked={onlySelected}
              onChange={(event) => setOnlySelected(event.target.checked)}
            />
            {t("providerForm.modelPicker.onlySelected")}
          </label>
        </div>
      </div>

      <div className="h-80 max-h-[45vh] min-h-0 overflow-y-auto rounded-panel border border-border">
        {isFetching ? (
          <div className="flex h-full items-center justify-center gap-2 text-body text-fg-2">
            <Loader2 className="h-4 w-4 animate-spin" />
            {t("providerForm.fetchingModels")}
          </div>
        ) : visibleIds.length === 0 ? (
          <p className="flex h-full items-center justify-center text-body text-fg-2">
            {t("providerForm.searchModelEmpty")}
          </p>
        ) : (
          <ul className="m-0 list-none p-0">
            {visibleExtra.length > 0 &&
              groupHeading(t("providerForm.modelPicker.notInProvider"))}
            {visibleExtra.map((id, index) => renderRow(id, null, index === 0))}
            {visibleExtra.length > 0 &&
              visibleFetched.length > 0 &&
              groupHeading(t("providerForm.modelPicker.fromProvider"))}
            {visibleFetched.map((model, index) =>
              renderRow(model.id, model.ownedBy, index === 0),
            )}
          </ul>
        )}
      </div>

      <div className="flex shrink-0 justify-end gap-2 pt-1">
        <Button
          type="button"
          variant="neutral"
          size="regular"
          onClick={onCancel}
        >
          {t("common.cancel")}
        </Button>
        <Button
          type="button"
          variant="solid"
          size="regular"
          disabled={isFetching}
          onClick={apply}
        >
          {t("providerForm.modelPicker.apply")}
        </Button>
      </div>
    </>
  );
}

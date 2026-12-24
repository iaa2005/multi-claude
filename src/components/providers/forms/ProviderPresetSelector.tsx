import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { Search, SlidersHorizontal, X, Zap } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { ClaudeIcon, CodexIcon, GeminiIcon } from "@/components/BrandIcons";
import { ProviderIconBox } from "@/components/ProviderIconBox";
import type { ProviderPreset } from "@/config/claudeProviderPresets";
import type { CodexProviderPreset } from "@/config/codexProviderPresets";
import type { GeminiProviderPreset } from "@/config/geminiProviderPresets";
import type { ClaudeDesktopProviderPreset } from "@/config/claudeDesktopProviderPresets";
import type { OpenCodeProviderPreset } from "@/config/opencodeProviderPresets";
import type { OpenClawProviderPreset } from "@/config/openclawProviderPresets";
import type { HermesProviderPreset } from "@/config/hermesProviderPresets";
import type { McodeProviderPreset } from "@/config/mcodeProviderPresets";
import type { PiProviderPreset } from "@/config/piProviderPresets";
import type { ProviderCategory } from "@/types";
import type { AppId } from "@/lib/api";
import {
  universalProviderPresets,
  type UniversalProviderPreset,
} from "@/config/universalProviderPresets";
import { cn } from "@/lib/utils";
import { usePresetStep } from "./presetStep";
import { SegmentedControl } from "@/components/ui/segmented-control";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import {
  PRESET_GROUP_ORDER,
  familyDisplayName,
  groupPresetRows,
  loginAccountKey,
  matchPresetRow,
  presetDisplayName,
  presetDomain,
  presetGroup,
  presetMatches,
  presetNeedsRouting,
  presetPlanLabel,
  presetRegionLabel,
  presetRowGroup,
  presetRowName,
  presetRowNeedsRouting,
  presetVersionLabel,
  presetVersionLayout,
  presetVersionShortLabel,
  presetVersions,
  sectionPresetRows,
  sortPresetRowsByName,
  sortPresetsByName,
  type PresetGroup,
  type PresetRowItem,
} from "./presetGroups";

type PresetTranslator = (key: string) => unknown;

export type AnyPreset =
  | ProviderPreset
  | CodexProviderPreset
  | GeminiProviderPreset
  | ClaudeDesktopProviderPreset
  | OpenCodeProviderPreset
  | OpenClawProviderPreset
  | HermesProviderPreset
  | PiProviderPreset
  | McodeProviderPreset;

export type PresetEntry = {
  id: string;
  preset: AnyPreset;
};

export function getPresetDisplayName(
  preset: AnyPreset,
  t: PresetTranslator,
): string {
  return presetDisplayName(preset, t);
}

/** Search: name, display name, main part of the domain, aliases (Chinese name, company name) */
export function filterPresetEntries(
  entries: PresetEntry[],
  query: string,
  t: PresetTranslator,
): PresetEntry[] {
  if (!query.trim()) return entries;
  return entries.filter((entry) => presetMatches(entry, query, t));
}

/** Always sorted by name (Chinese names are inserted into alphabetical order by pinyin), with no more official / sponsor pinning */
export function getVisiblePresetEntries(
  entries: PresetEntry[],
  { query, t }: { query: string; t: PresetTranslator },
): PresetEntry[] {
  return sortPresetsByName(filterPresetEntries(entries, query, t), t);
}

/** One row of step 1 and the indices of the versions hit by the search (empty = the whole vendor hit) */
export interface VisiblePresetRow {
  row: PresetRowItem;
  hits: number[];
}

/** Merge multiple versions of the same vendor into one row, then sort by name */
export function getVisiblePresetRows(
  entries: PresetEntry[],
  { query, t }: { query: string; t: PresetTranslator },
): VisiblePresetRow[] {
  const found = groupPresetRows(entries).flatMap((row) => {
    const match = matchPresetRow(row, query, t);
    return match ? [{ row, hits: match.versions }] : [];
  });
  return sortPresetRowsByName(found, t);
}

type PickerCategory = "all" | PresetGroup | "universal";

interface ProviderPresetSelectorProps {
  selectedPresetId: string | null;
  presetEntries: PresetEntry[];
  /** The old category name table, kept for callers; v7 categories are derived from preset fields */
  presetCategoryLabels?: Record<string, string>;
  onPresetChange: (value: string) => void;
  onUniversalPresetSelect?: (preset: UniversalProviderPreset) => void;
  onManageUniversalProviders?: () => void;
  category?: ProviderCategory;
}

/**
 * Presets for adding a provider (v7 two steps): step 1 picks in the content
 * area of the add page (persistent search + categories on the left + two-column
 * list), and in step 2 only a "preset bar" remains at the top of the form;
 * clicking "Change" returns to step 1.
 */
export function ProviderPresetSelector({
  selectedPresetId,
  presetEntries,
  onPresetChange,
  onUniversalPresetSelect,
  onManageUniversalProviders,
}: Readonly<ProviderPresetSelectorProps>) {
  const step = usePresetStep();
  const registerSelector = step?.registerSelector;
  useEffect(() => registerSelector?.(), [registerSelector]);

  const pick = (id: string) => {
    onPresetChange(id);
    step?.setStep("form");
  };

  if (step?.step === "pick" && step.host) {
    return createPortal(
      <PresetPicker
        appId={step.appId}
        entries={presetEntries}
        onPick={pick}
        onUniversalPresetSelect={onUniversalPresetSelect}
        onManageUniversalProviders={onManageUniversalProviders}
      />,
      step.host,
    );
  }

  const entry =
    selectedPresetId && selectedPresetId !== "custom"
      ? presetEntries.find((item) => item.id === selectedPresetId)
      : undefined;

  if (!step) {
    // Without the two-step shell (a form rendered on its own): show the
    // selection list in place, with the version switcher below when a vendor
    // with multiple versions is selected
    const versions = entry ? presetVersions(presetEntries, entry) : [];
    return (
      <div className="space-y-3" data-preset-selector="">
        <div className="h-[420px] overflow-hidden rounded-panel border border-border">
          <PresetPicker
            entries={presetEntries}
            onPick={onPresetChange}
            selectedPresetId={selectedPresetId}
            onUniversalPresetSelect={onUniversalPresetSelect}
            onManageUniversalProviders={onManageUniversalProviders}
          />
        </div>
        {entry && versions.length > 1 && (
          <VersionSwitch
            entry={entry}
            versions={versions}
            onVersionChange={onPresetChange}
          />
        )}
      </div>
    );
  }

  return (
    <PresetBar
      appId={step.appId}
      entry={entry}
      versions={entry ? presetVersions(presetEntries, entry) : []}
      onChange={() => step.setStep("pick")}
      // Changing version = selecting another preset of the same vendor, and the
      // form is refilled from it
      onVersionChange={onPresetChange}
    />
  );
}

// ─── Icon block
// ─────────────────────────────────────────────────────────────────

function PresetIconBox({ preset }: { preset?: AnyPreset }) {
  const { t } = useTranslation();
  if (preset?.icon) {
    return (
      <ProviderIconBox
        icon={preset.icon}
        name={preset.name}
        color={preset.iconColor}
        className="bg-white text-neutral-900"
        iconClassName="shrink-0"
      />
    );
  }
  let inner: React.ReactNode;
  if (!preset) {
    inner = (
      <SlidersHorizontal className="h-4 w-4 text-fg-2" strokeWidth={1.5} />
    );
  } else if (preset.theme?.icon === "claude") {
    inner = <ClaudeIcon size={16} />;
  } else if (preset.theme?.icon === "codex") {
    inner = <CodexIcon size={16} />;
  } else if (preset.theme?.icon === "gemini") {
    inner = <GeminiIcon size={16} />;
  } else if (preset.theme?.icon === "generic") {
    inner = <Zap className="h-4 w-4 text-fg-2" strokeWidth={1.5} />;
  } else {
    inner = (
      <span className="text-caption font-semibold text-fg-2">
        {presetDisplayName(preset, t).slice(0, 1).toUpperCase()}
      </span>
    );
  }
  return (
    <span
      aria-hidden="true"
      className="flex h-8 w-8 shrink-0 items-center justify-center rounded-[8px] border border-border bg-surface"
    >
      {inner}
    </span>
  );
}

// ─── Step 2: preset bar
// ────────────────────────────────────────────────────────

function PresetBar({
  appId,
  entry,
  versions,
  onChange,
  onVersionChange,
}: {
  appId: AppId;
  entry?: PresetEntry;
  /** All versions of the same vendor (including the selected one); "Version" is not shown when there is only one */
  versions: PresetEntry[];
  onChange: () => void;
  onVersionChange: (id: string) => void;
}) {
  const { t } = useTranslation();
  const family = versions.length > 1 ? entry?.preset.family : undefined;
  const name = entry
    ? family
      ? familyDisplayName(family, t)
      : presetDisplayName(entry.preset, t)
    : "";
  const domain = entry ? presetDomain(entry.preset) : "";
  return (
    <div
      data-preset-selector=""
      className="flex flex-col gap-3 rounded-panel bg-subtle px-3.5 py-3"
    >
      <div className="flex items-center gap-3">
        <PresetIconBox preset={entry?.preset} />
        <div className="min-w-0 flex-1">
          {entry ? (
            <>
              <div className="flex min-w-0 items-center gap-1.5">
                <span className="truncate text-strong text-fg-1" title={name}>
                  {name}
                </span>
                {presetNeedsRouting(appId, entry) && <NeedsRouteBadge />}
              </div>
              {domain && (
                <div className="truncate text-caption text-fg-2">{domain}</div>
              )}
            </>
          ) : (
            <div className="truncate text-strong text-fg-1">
              {t("providerPreset.customBar")}
            </div>
          )}
        </div>
        <Button type="button" variant="quiet" size="compact" onClick={onChange}>
          {t("providerPreset.change")}
        </Button>
      </div>
      {entry && family && (
        <VersionSwitch
          entry={entry}
          versions={versions}
          onVersionChange={onVersionChange}
        />
      )}
    </div>
  );
}

/**
 * Whether the user has changed anything in the form by hand: only input /
 * change events within the form count. Preset filling changes values
 * programmatically and doesn't emit these events; the hidden controls
 * (aria-hidden) that Radix Select / Checkbox / Switch keep in sync with values
 * do emit them and must be excluded; the preset selector itself (search box,
 * version buttons) doesn't count either. Recomputed when `resetKey` changes
 * (the preset changed).
 */
function useFormEditedSince(
  anchor: React.RefObject<HTMLElement | null>,
  resetKey: string,
) {
  const edited = useRef(false);
  useEffect(() => {
    edited.current = false;
  }, [resetKey]);
  useEffect(() => {
    const node = anchor.current;
    const root = node?.closest("form") ?? node?.ownerDocument.body;
    if (!root) return;
    const onEdit = (event: Event) => {
      const target = event.target;
      if (!(target instanceof Element)) return;
      if (target.closest("[data-preset-selector]")) return;
      if (target.closest('[aria-hidden="true"]')) return;
      edited.current = true;
    };
    root.addEventListener("input", onEdit);
    root.addEventListener("change", onEdit);
    return () => {
      root.removeEventListener("input", onEdit);
      root.removeEventListener("change", onEdit);
    };
  }, [anchor]);
  return edited;
}

/**
 * Choose a version (changing version = selecting another preset of the same
 * vendor, and the form is refilled from it). Versions are laid out along the
 * two dimensions "plan × region":
 * only one dimension varies → one segmented control; both vary and form a
 * complete grid → one segmented control each for plan and region (switching one
 * keeps the other); not a grid → dropdown. See presetVersionLayout.
 * Confirm first when the user has already edited the form by hand (the
 * consequence is written in the dialog); otherwise switch directly.
 */
function VersionSwitch({
  entry,
  versions,
  onVersionChange,
}: {
  entry: PresetEntry;
  versions: PresetEntry[];
  onVersionChange: (id: string) => void;
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLDivElement>(null);
  const edited = useFormEditedSince(ref, entry.id);
  const [pending, setPending] = useState<PresetEntry | null>(null);
  const layout = presetVersionLayout(versions);

  const request = (id: string) => {
    if (id === entry.id) return;
    const next = versions.find((version) => version.id === id);
    if (!next) return;
    if (edited.current) {
      setPending(next);
    } else {
      onVersionChange(id);
    }
  };

  // Switching one dimension in the grid: the other keeps its current value
  const requestCell = (
    plan = entry.preset.planKey,
    region = entry.preset.regionKey,
  ) => {
    const next = versions.find(
      (version) =>
        version.preset.planKey === plan && version.preset.regionKey === region,
    );
    if (next) request(next.id);
  };

  const segmentClass =
    "h-auto min-w-0 flex-wrap gap-0.5 border border-border-strong bg-transparent p-0.5";

  return (
    <div
      ref={ref}
      className="grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-3 gap-y-2"
    >
      {layout.kind === "grid" ? (
        <>
          <DimensionLabel>{t("providerPreset.planLabel")}</DimensionLabel>
          <SegmentedControl
            aria-label={t("providerPreset.planLabel")}
            value={entry.preset.planKey ?? ""}
            onValueChange={(plan) =>
              requestCell(plan as typeof entry.preset.planKey)
            }
            items={layout.plans.map((plan) => ({
              value: plan,
              label: presetPlanLabel(plan, t),
              className: "h-[30px]",
            }))}
            className={cn(segmentClass, "justify-self-start")}
          />
          <DimensionLabel>{t("providerPreset.regionLabel")}</DimensionLabel>
          <SegmentedControl
            aria-label={t("providerPreset.regionLabel")}
            value={entry.preset.regionKey ?? ""}
            onValueChange={(region) =>
              requestCell(
                entry.preset.planKey,
                region as typeof entry.preset.regionKey,
              )
            }
            items={layout.regions.map((region) => ({
              value: region,
              label: presetRegionLabel(region, t),
              className: "h-[30px]",
            }))}
            className={cn(segmentClass, "justify-self-start")}
          />
        </>
      ) : layout.kind === "single" ? (
        <>
          <DimensionLabel>{t("providerPreset.versionLabel")}</DimensionLabel>
          <SegmentedControl
            aria-label={t("providerPreset.versionLabel")}
            value={entry.id}
            onValueChange={request}
            items={versions.map((version) => ({
              value: version.id,
              label: presetVersionShortLabel(version, layout.dimension, t),
              className: "h-[30px]",
            }))}
            className={cn(segmentClass, "justify-self-start")}
          />
        </>
      ) : (
        <>
          <DimensionLabel>{t("providerPreset.versionLabel")}</DimensionLabel>
          <Select value={entry.id} onValueChange={request}>
            <SelectTrigger
              aria-label={t("providerPreset.versionLabel")}
              className="h-9 w-auto min-w-[220px] max-w-full justify-self-start rounded-control text-body"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {versions.map((version) => (
                <SelectItem key={version.id} value={version.id}>
                  {presetVersionLabel(version, t)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </>
      )}
      <ConfirmDialog
        isOpen={pending !== null}
        title={t("providerPreset.switchVersionTitle", {
          version: pending ? presetVersionLabel(pending, t) : "",
        })}
        message={t("providerPreset.switchVersionMessage")}
        confirmText={t("providerPreset.switchVersionConfirm")}
        variant="info"
        onConfirm={() => {
          const next = pending;
          setPending(null);
          if (next) onVersionChange(next.id);
        }}
        onCancel={() => setPending(null)}
      />
    </div>
  );
}

/** The small label left of the version area (Version / Plan / Region), vertically centered with the first row of controls */
function DimensionLabel({ children }: { children: React.ReactNode }) {
  return (
    <span
      aria-hidden="true"
      className="min-w-8 whitespace-nowrap text-center text-caption leading-[36px] text-fg-2"
    >
      {children}
    </span>
  );
}

function NeedsRouteBadge() {
  const { t } = useTranslation();
  return (
    <span className="inline-flex h-[18px] shrink-0 items-center whitespace-nowrap rounded-full border border-border-strong px-1.5 text-badge text-fg-2">
      {t("providerCard.chip.needsRoute")}
    </span>
  );
}

// ─── Step 1: pick a preset
// ────────────────────────────────────────────────────────

interface PresetPickerProps {
  appId?: AppId;
  entries: PresetEntry[];
  selectedPresetId?: string | null;
  onPick: (id: string) => void;
  onUniversalPresetSelect?: (preset: UniversalProviderPreset) => void;
  onManageUniversalProviders?: () => void;
}

function PresetPicker({
  appId,
  entries,
  selectedPresetId,
  onPick,
  onUniversalPresetSelect,
  onManageUniversalProviders,
}: PresetPickerProps) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<PickerCategory>("all");
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const frame = requestAnimationFrame(() => searchRef.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, []);

  // ⌘F / Ctrl+F returns to the search box (capture phase, so the same shortcut
  // of the provider list behind doesn't get it)
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") {
        event.preventDefault();
        event.stopPropagation();
        searchRef.current?.focus();
      }
    };
    globalThis.addEventListener("keydown", onKeyDown, true);
    return () => globalThis.removeEventListener("keydown", onKeyDown, true);
  }, []);

  const groups = useMemo(() => {
    const byGroup = new Map<PresetGroup, PresetEntry[]>();
    for (const entry of entries) {
      const group = presetGroup(entry.preset);
      byGroup.set(group, [...(byGroup.get(group) ?? []), entry]);
    }
    return byGroup;
  }, [entries]);

  // Multiple versions of the same vendor are merged into one row, and counts
  // are by row too
  const matching = useMemo(
    () => getVisiblePresetRows(entries, { query, t }),
    [entries, query, t],
  );
  const matchingUniversal = useMemo(
    () =>
      onUniversalPresetSelect
        ? universalProviderPresets.filter((preset) =>
            preset.name.toLowerCase().includes(query.trim().toLowerCase()),
          )
        : [],
    [onUniversalPresetSelect, query],
  );

  const countFor = (key: PickerCategory) => {
    if (key === "universal") return matchingUniversal.length;
    // "Custom config" is fixed on the first row and not counted
    if (key === "all") return matching.length;
    return matching.filter((item) => presetRowGroup(item.row) === key).length;
  };

  const shown =
    category === "all"
      ? matching
      : category === "universal"
        ? []
        : matching.filter((item) => presetRowGroup(item.row) === category);

  const navItems: PickerCategory[] = [
    "all",
    ...PRESET_GROUP_ORDER.filter((group) => groups.has(group)),
  ];
  const searching = query.trim().length > 0;

  const customRow = (
    <PresetRow
      icon={<PresetIconBox />}
      name={t("providerPreset.custom")}
      detail={t("providerPreset.customDetail")}
      selected={selectedPresetId === "custom"}
      onClick={() => onPick("custom")}
    />
  );
  const renderRow = ({ row, hits }: VisiblePresetRow) => {
    const first = row.versions[0];
    // Select the version hit by the search, otherwise the first one
    const target = row.versions[hits[0] ?? 0];
    return (
      <PresetRow
        key={row.key}
        icon={<PresetIconBox preset={first.preset} />}
        name={presetRowName(row, t)}
        detail={presetRowDetail(appId, row, hits, t)}
        needsRoute={presetRowNeedsRouting(appId, row)}
        selected={row.versions.some((entry) => entry.id === selectedPresetId)}
        onClick={() => onPick(target.id)}
      />
    );
  };

  const nothing =
    searching &&
    matching.length === 0 &&
    (category !== "universal" || matchingUniversal.length === 0);

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="shrink-0 px-6 pb-3 pt-4">
        <div className="relative">
          <Search
            className="pointer-events-none absolute start-3 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-3"
            strokeWidth={1.5}
          />
          <Input
            ref={searchRef}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape" && query) {
                event.preventDefault();
                setQuery("");
              }
            }}
            placeholder={t("providerPreset.searchPlaceholder")}
            aria-label={t("providerPreset.searchAriaLabel")}
            className="pe-9 ps-9"
          />
          {query && (
            <button
              type="button"
              onClick={() => {
                setQuery("");
                searchRef.current?.focus();
              }}
              aria-label={t("providerPreset.clearSearch")}
              className="absolute end-2 top-1/2 flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded-control text-fg-3 hover:bg-subtle hover:text-fg-1"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>

      <div className="flex min-h-0 flex-1 gap-4 px-6 pb-4">
        <div
          role="group"
          aria-label={t("providerPreset.categoriesLabel")}
          className="flex w-[240px] shrink-0 flex-col gap-0.5 overflow-y-auto"
        >
          {navItems.map((key) => (
            <CategoryButton
              key={key}
              label={t(`providerPreset.group.${key}`)}
              count={countFor(key)}
              active={category === key}
              dim={searching && countFor(key) === 0}
              onClick={() => setCategory(key)}
            />
          ))}
          {onUniversalPresetSelect && (
            <>
              <div className="my-2 border-t border-border" />
              <div className="px-2 pb-1 text-badge text-fg-3">
                {t("providerPreset.crossApp")}
              </div>
              <CategoryButton
                label={t("providerPreset.group.universal")}
                count={countFor("universal")}
                active={category === "universal"}
                dim={searching && countFor("universal") === 0}
                onClick={() => setCategory("universal")}
              />
            </>
          )}
        </div>

        <div className="min-w-0 flex-1 overflow-y-auto">
          {category !== "all" && (
            <p className="mb-2 text-caption text-fg-2">
              {t(`providerPreset.groupHint.${category}`)}
            </p>
          )}

          {nothing ? (
            <div className="flex flex-col items-center gap-2 py-12 text-center">
              <p className="text-body text-fg-1">
                {t("providerPreset.noResults", { query: query.trim() })}
              </p>
              <p className="text-caption text-fg-2">
                {t("providerPreset.noResultsHint")}
              </p>
              <Button
                type="button"
                variant="neutral"
                size="compact"
                className="mt-1"
                onClick={() => onPick("custom")}
              >
                {t("providerPreset.useCustom")}
              </Button>
            </div>
          ) : category === "universal" ? (
            <div className="grid grid-cols-2 gap-2">
              {matchingUniversal.map((preset) => (
                <PresetRow
                  key={`universal-${preset.providerType}`}
                  icon={
                    <ProviderIconBox
                      icon={preset.icon}
                      name={preset.name}
                      className="bg-white text-neutral-900"
                      iconClassName="shrink-0"
                    />
                  }
                  name={preset.name}
                  detail={t("providerPreset.universalDetail")}
                  onClick={() => onUniversalPresetSelect?.(preset)}
                />
              ))}
              {onManageUniversalProviders && (
                <button
                  type="button"
                  onClick={onManageUniversalProviders}
                  className="col-span-2 justify-self-start text-caption text-fg-1 underline underline-offset-2 hover:text-fg-2"
                >
                  {t("providerPreset.manageUniversal")}
                </button>
              )}
            </div>
          ) : category === "all" ? (
            // "All" is sectioned by the left categories, sorted by name within
            // a section; custom config is fixed at the top
            <div className="flex flex-col gap-4">
              <div className="grid grid-cols-2 gap-2">{customRow}</div>
              {sectionPresetRows(shown).map((section) => (
                <section
                  key={section.group}
                  aria-labelledby={`preset-section-${section.group}`}
                  className="flex flex-col gap-2"
                >
                  <h3
                    id={`preset-section-${section.group}`}
                    className="px-0.5 text-caption font-medium text-fg-2"
                  >
                    {t(`providerPreset.group.${section.group}`)}
                  </h3>
                  <div className="grid grid-cols-2 gap-2">
                    {section.items.map(renderRow)}
                  </div>
                </section>
              ))}
            </div>
          ) : (
            <div className="grid grid-cols-2 gap-2">
              {customRow}
              {shown.map(renderRow)}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * Sub-line: when the search hits a version, write "Match: Volcano Coding Plan";
 * account-login ones describe the login; ones with multiple versions write
 * "kimi.com · 4 versions"; the rest write the domain.
 */
function presetRowDetail(
  appId: AppId | undefined,
  row: PresetRowItem,
  hits: number[],
  t: TFunction,
): string {
  const first = row.versions[0];
  if (hits.length > 0) {
    const name = presetDisplayName(row.versions[hits[0]].preset, t);
    return hits.length > 1
      ? t("providerPreset.matchedVersions", {
          name,
          n: hits.length,
          more: hits.length - 1,
        })
      : t("providerPreset.matchedVersion", { name });
  }
  if (presetRowGroup(row) === "login") {
    return t(
      `providerPreset.loginWith.${loginAccountKey(appId, first.preset)}`,
    );
  }
  if (row.family) {
    return t("providerPreset.versionCount", {
      domain: presetDomain(first.preset),
      n: row.versions.length,
    });
  }
  return presetDomain(first.preset);
}

function CategoryButton({
  label,
  count,
  active,
  dim,
  onClick,
}: {
  label: string;
  count: number;
  active: boolean;
  dim: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      aria-pressed={active}
      onClick={onClick}
      className={cn(
        "flex h-8 items-center justify-between gap-2 rounded-control px-2 text-start text-body transition-colors",
        active ? "bg-selected font-medium text-fg-1" : "hover:bg-subtle",
        !active && (dim ? "text-fg-3" : "text-fg-1"),
      )}
    >
      <span className="truncate">{label}</span>
      <span className="shrink-0 text-caption tabular-nums text-fg-3">
        {count}
      </span>
    </button>
  );
}

function PresetRow({
  icon,
  name,
  detail,
  needsRoute = false,
  selected = false,
  onClick,
}: {
  icon: React.ReactNode;
  name: string;
  detail?: string;
  needsRoute?: boolean;
  selected?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-current={selected || undefined}
      aria-label={name}
      aria-description={detail}
      className={cn(
        "flex h-[52px] min-w-0 items-center gap-2.5 rounded-panel border bg-surface px-2 text-start transition-colors hover:bg-subtle",
        selected ? "border-border-strong" : "border-border",
      )}
    >
      {icon}
      <span className="min-w-0 flex-1">
        <span
          className="block truncate text-body font-medium text-fg-1"
          title={name}
        >
          {name}
        </span>
        {/* The badge sits on the detail line: next to the name it squeezed the name out in longer languages.
            A detail that does not fit wraps out of the fixed height and is hidden */}
        {needsRoute ? (
          <span
            className="flex h-[18px] min-w-0 flex-wrap items-center gap-x-1.5 overflow-hidden"
            title={detail}
          >
            <NeedsRouteBadge />
            {detail && (
              <span className="whitespace-nowrap text-caption text-fg-2">
                {detail}
              </span>
            )}
          </span>
        ) : (
          detail && (
            <span
              className="block truncate text-caption text-fg-2"
              title={detail}
            >
              {detail}
            </span>
          )
        )}
      </span>
    </button>
  );
}

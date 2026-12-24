import type { AppId } from "@/lib/api";
import type { Provider } from "@/types";
import {
  PRESET_FAMILIES,
  PRESET_REGION_KEYS,
  type PresetFamilyId,
  type PresetFamilyInfo,
  type PresetPlanKey,
  type PresetRegionKey,
} from "@/config/presetFamilies";
import { PRESET_SEARCH_ALIASES } from "@/config/presetSearchAliases";
import { providerNeedsRouting } from "@/utils/providerCapabilities";
import type { AnyPreset, PresetEntry } from "./ProviderPresetSelector";

type Translate = (key: string) => unknown;

/**
 * Categories on the left when adding a provider (v7): derived from existing
 * preset fields only for display, without changing `category` (much behavior
 * depends on it).
 */
export type PresetGroup =
  | "login"
  | "vendor"
  | "thirdparty"
  | "cloud"
  | "plugin";

export const PRESET_GROUP_ORDER: PresetGroup[] = [
  "login",
  "vendor",
  "thirdparty",
  "cloud",
  "plugin",
];

type PresetFields = AnyPreset & {
  websiteUrl?: string;
  requiresOAuth?: boolean;
  providerType?: string;
  apiFormat?: string;
};

export function presetGroup(preset: AnyPreset): PresetGroup {
  const p = preset as PresetFields;
  if (p.category === "official" || p.requiresOAuth || p.providerType) {
    return "login";
  }
  switch (p.category) {
    case "cn_official":
      return "vendor";
    case "cloud_provider":
      return "cloud";
    case "omo":
    case "omo-slim":
      return "plugin";
    default:
      return "thirdparty";
  }
}

/** Host name of the URL (without www.) */
export function presetDomain(preset: AnyPreset): string {
  const url = (preset as PresetFields).websiteUrl;
  if (!url) return "";
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return "";
  }
}

const DOMAIN_PREFIXES =
  /^(www|api|platform|open|console|cloud|dashboard|app)\./;
const DOMAIN_SUFFIXES =
  /(\.(com|cn|ai|io|net|org|dev|app|top|xyz|cc|co|me|tech|site|pro|vip|us|hk|jp))+$/;

/** Main part of the domain: remove prefixes such as www/api and suffixes such as .com/.cn, so searching "com" or "api" doesn't match everything */
export function domainBody(domain: string): string {
  return domain.replace(DOMAIN_PREFIXES, "").replace(DOMAIN_SUFFIXES, "");
}

export function presetDisplayName(preset: AnyPreset, t: Translate): string {
  return preset.nameKey ? String(t(preset.nameKey)) : preset.name;
}

/**
 * Every word must appear in `texts`; words with a dot ("kimi.ai", "z.ai") can
 * also match the full domain.
 * Normally only the main part of the domain is compared, so "com" or "api"
 * don't match everything.
 */
function fieldsMatch(
  query: string,
  texts: string[],
  domains: string[] = [],
): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  const haystack = texts.join(" ").toLowerCase();
  const hosts = domains.filter(Boolean).map((domain) => domain.toLowerCase());
  return needle
    .split(/\s+/)
    .every(
      (part) =>
        part.length > 0 &&
        (haystack.includes(part) ||
          (part.includes(".") && hosts.some((host) => host.includes(part)))),
    );
}

export function presetMatches(
  entry: PresetEntry,
  query: string,
  t: Translate,
): boolean {
  const domain = presetDomain(entry.preset);
  return fieldsMatch(
    query,
    [
      presetDisplayName(entry.preset, t),
      entry.preset.name,
      domainBody(domain),
      PRESET_SEARCH_ALIASES[entry.preset.name] ?? "",
    ],
    [domain],
  );
}

// ─── Vendor / version: multiple versions of the same vendor are merged into
// one row in step 1 ────────────────────────────

/** One row of step 1: a preset, or several versions of the same vendor (in the order of the preset file) */
export interface PresetRowItem {
  key: string;
  /** Present only when there really are multiple versions */
  family?: PresetFamilyId;
  versions: PresetEntry[];
}

/** Merge presets of the same `family` into one row; ones with only one version left stay on their own row */
export function groupPresetRows(entries: PresetEntry[]): PresetRowItem[] {
  const byFamily = new Map<PresetFamilyId, PresetEntry[]>();
  for (const entry of entries) {
    const family = entry.preset.family;
    if (family) byFamily.set(family, [...(byFamily.get(family) ?? []), entry]);
  }
  const rows: PresetRowItem[] = [];
  const done = new Set<PresetFamilyId>();
  for (const entry of entries) {
    const family = entry.preset.family;
    const versions = family ? byFamily.get(family) : undefined;
    if (family && versions && versions.length > 1) {
      if (done.has(family)) continue;
      done.add(family);
      rows.push({
        key: `family:${family}`,
        family,
        versions: sortFamilyVersions(family, versions),
      });
    } else {
      rows.push({ key: entry.id, versions: [entry] });
    }
  }
  return rows;
}

/** The vendor of the selected preset (including itself); only itself when there are no other versions */
export function presetVersions(
  entries: PresetEntry[],
  entry: PresetEntry,
): PresetEntry[] {
  const family = entry.preset.family;
  if (!family) return [entry];
  const versions = entries.filter((item) => item.preset.family === family);
  return versions.length > 1 ? sortFamilyVersions(family, versions) : [entry];
}

/**
 * Order versions: first by plan (planOrder in PRESET_FAMILIES, unlisted ones by
 * first appearance in the file), then by region within the same plan (domestic
 * first, then overseas); ones with neither keep file order.
 */
function sortFamilyVersions(
  family: PresetFamilyId,
  versions: PresetEntry[],
): PresetEntry[] {
  const listed: readonly string[] =
    (PRESET_FAMILIES[family] as PresetFamilyInfo).planOrder ?? [];
  const plans: string[] = [...listed];
  for (const entry of versions) {
    const plan = entry.preset.planKey;
    if (plan && !plans.includes(plan)) plans.push(plan);
  }
  const planRank = (entry: PresetEntry) => {
    const plan = entry.preset.planKey;
    return plan ? plans.indexOf(plan) : plans.length;
  };
  const regionRank = (entry: PresetEntry) => {
    const region = entry.preset.regionKey;
    return region ? PRESET_REGION_KEYS.indexOf(region) : -1;
  };
  return [...versions].sort(
    (a, b) => planRank(a) - planRank(b) || regionRank(a) - regionRank(b),
  );
}

export function familyDisplayName(family: PresetFamilyId, t: Translate) {
  const info: PresetFamilyInfo = PRESET_FAMILIES[family];
  return info.nameKey ? String(t(info.nameKey)) : info.name;
}

export function presetRowName(row: PresetRowItem, t: Translate): string {
  return row.family
    ? familyDisplayName(row.family, t)
    : presetDisplayName(row.versions[0].preset, t);
}

export function presetPlanLabel(plan: PresetPlanKey, t: Translate): string {
  return String(t(`providerPreset.plan.${plan}`));
}

export function presetRegionLabel(
  region: PresetRegionKey,
  t: Translate,
): string {
  return String(t(`providerPreset.region.${region}`));
}

/** Version label "Plan · Region" ("Coding Plan · Domestic"); use the domain when neither is written */
export function presetVersionLabel(entry: PresetEntry, t: Translate): string {
  const { planKey, regionKey } = entry.preset;
  const parts = [
    planKey ? presetPlanLabel(planKey, t) : "",
    regionKey ? presetRegionLabel(regionKey, t) : "",
  ].filter(Boolean);
  if (parts.length > 0) return parts.join(" · ");
  return presetDomain(entry.preset) || presetDisplayName(entry.preset, t);
}

/**
 * How versions are chosen in step 2:
 * - `single`: versions differ in only one dimension (or have no dimensions
 *   written and are told apart by domain) → one segmented control, with buttons
 *   writing only the varying dimension (the full label when `dimension` is
 *   null);
 * - `grid`: both plan and region vary, and every plan × every region has
 *   exactly one preset → one segmented control each for plan and region;
 * - `list`: the rest (both vary but cells are missing, labels repeat, etc.) →
 *   dropdown listing "Plan · Region".
 */
export type PresetVersionLayout =
  | { kind: "single"; dimension: "plan" | "region" | null }
  | { kind: "grid"; plans: PresetPlanKey[]; regions: PresetRegionKey[] }
  | { kind: "list" };

function distinct<T>(values: T[]): T[] {
  return values.filter((value, index) => values.indexOf(value) === index);
}

/** `versions` must already be sorted (result of presetVersions / groupPresetRows) */
export function presetVersionLayout(
  versions: PresetEntry[],
): PresetVersionLayout {
  const planOf = versions.map((entry) => entry.preset.planKey);
  const regionOf = versions.map((entry) => entry.preset.regionKey);
  const plans = distinct(planOf);
  const regions = distinct(regionOf);
  const unique = (values: unknown[]) =>
    distinct(values).length === versions.length;

  if (plans.length > 1 && regions.length > 1) {
    const complete =
      !plans.includes(undefined) &&
      !regions.includes(undefined) &&
      plans.length * regions.length === versions.length &&
      unique(planOf.map((plan, i) => `${plan}|${regionOf[i]}`));
    if (!complete) return { kind: "list" };
    return {
      kind: "grid",
      plans: plans as PresetPlanKey[],
      regions: [...(regions as PresetRegionKey[])].sort(
        (a, b) => PRESET_REGION_KEYS.indexOf(a) - PRESET_REGION_KEYS.indexOf(b),
      ),
    };
  }
  if (plans.length > 1) {
    return !plans.includes(undefined) && unique(planOf)
      ? { kind: "single", dimension: "plan" }
      : { kind: "list" };
  }
  if (regions.length > 1) {
    return !regions.includes(undefined) && unique(regionOf)
      ? { kind: "single", dimension: "region" }
      : { kind: "list" };
  }
  // Neither dimension varies: tell them apart by domain (SudoCode); if even the
  // domains are the same, only a dropdown works
  return unique(versions.map((entry) => presetDomain(entry.preset)))
    ? { kind: "single", dimension: null }
    : { kind: "list" };
}

/** Text on the segmented control button: write only the varying dimension */
export function presetVersionShortLabel(
  entry: PresetEntry,
  dimension: "plan" | "region" | null,
  t: Translate,
): string {
  const { planKey, regionKey } = entry.preset;
  if (dimension === "plan" && planKey) return presetPlanLabel(planKey, t);
  if (dimension === "region" && regionKey) {
    return presetRegionLabel(regionKey, t);
  }
  return presetVersionLabel(entry, t);
}

/**
 * Search one row. Returns null for no match; `versions` are the indices of the
 * matching versions, and an empty array means the whole vendor matched.
 * Order follows the design board: a hit on the vendor name / main domain counts
 * as the whole vendor; otherwise compare each version's name, version label and
 * its own domain (domains such as kimi.ai and z.ai that belong only to the
 * overseas site fall on that version); if none hit, check the aliases, which
 * count as the whole vendor.
 */
export function matchPresetRow(
  row: PresetRowItem,
  query: string,
  t: Translate,
): { versions: number[] } | null {
  if (!query.trim()) return { versions: [] };
  if (!row.family) {
    return presetMatches(row.versions[0], query, t) ? { versions: [] } : null;
  }
  const mainDomain = presetDomain(row.versions[0].preset);
  if (
    fieldsMatch(
      query,
      [familyDisplayName(row.family, t), domainBody(mainDomain)],
      [mainDomain],
    )
  ) {
    return { versions: [] };
  }
  const hits: number[] = [];
  row.versions.forEach((entry, index) => {
    const domain = presetDomain(entry.preset);
    const ownDomain = domain && domain !== mainDomain ? domain : "";
    if (
      fieldsMatch(
        query,
        [
          presetDisplayName(entry.preset, t),
          entry.preset.name,
          presetVersionLabel(entry, t),
          domainBody(ownDomain),
        ],
        [ownDomain],
      )
    ) {
      hits.push(index);
    }
  });
  if (hits.length > 0) return { versions: hits };
  return row.versions.some((entry) => presetMatches(entry, query, t))
    ? { versions: [] }
    : null;
}

// ─── "All" sectioned by category
// ──────────────────────────────────────────────────────

/** Category of a row: merged rows go by the first version (versions of the same vendor share a category) */
export function presetRowGroup(row: PresetRowItem): PresetGroup {
  return presetGroup(row.versions[0].preset);
}

/**
 * "All" is sectioned by the left categories (account login → model vendors →
 * third-party platforms → cloud providers → plugin configs), keeping the given
 * order within a section (already sorted by name); empty sections don't appear.
 */
export function sectionPresetRows<T extends { row: PresetRowItem }>(
  items: T[],
): { group: PresetGroup; items: T[] }[] {
  return PRESET_GROUP_ORDER.map((group) => ({
    group,
    items: items.filter((item) => presetRowGroup(item.row) === group),
  })).filter((section) => section.items.length > 0);
}

// ─── Sort by name: Chinese names are inserted into alphabetical order by
// pinyin initial (Volcano Engine sorts under H) ────────────────────

const collator = new Intl.Collator(["zh-Hans-u-co-pinyin", "en"], {
  sensitivity: "base",
  numeric: true,
});
const PINYIN_LETTERS = "abcdefghjklmnopqrstwxyz";
const PINYIN_BOUNDARIES = "阿八嚓哒妸发旮哈讥咔垃痳拏噢妑七呥扨它穵夕丫帀";
const HAN = /[㐀-鿿]/;

function sortKey(name: string): string {
  const first = name.charAt(0);
  if (!HAN.test(first)) return name.toLowerCase();
  let letter = "z";
  for (let i = PINYIN_BOUNDARIES.length - 1; i >= 0; i -= 1) {
    if (collator.compare(PINYIN_BOUNDARIES[i], first) <= 0) {
      letter = PINYIN_LETTERS[i];
      break;
    }
  }
  return `${letter}${name}`;
}

function sortByName<T>(items: T[], nameOf: (item: T) => string): T[] {
  return items
    .map((item) => ({ item, key: sortKey(nameOf(item)) }))
    .sort((a, b) => collator.compare(a.key, b.key))
    .map(({ item }) => item);
}

export function sortPresetsByName(
  entries: PresetEntry[],
  t: Translate,
): PresetEntry[] {
  return sortByName(entries, (entry) => presetDisplayName(entry.preset, t));
}

export function sortPresetRowsByName<T extends { row: PresetRowItem }>(
  items: T[],
  t: Translate,
): T[] {
  return sortByName(items, (item) => presetRowName(item.row, t));
}

/** The preset can only be used through routing (managed OAuth, needs format conversion) */
export function presetNeedsRouting(
  appId: AppId | undefined,
  entry: PresetEntry,
): boolean {
  if (!appId) return false;
  const p = entry.preset as PresetFields;
  const provider = {
    id: entry.id,
    name: p.name,
    settingsConfig: (p as { settingsConfig?: Record<string, unknown> })
      .settingsConfig as Provider["settingsConfig"],
    category: p.category,
    meta: {
      ...(p.apiFormat ? { apiFormat: p.apiFormat } : {}),
      ...(p.providerType ? { providerType: p.providerType } : {}),
    },
  } as Provider;
  try {
    return providerNeedsRouting(appId, provider);
  } catch {
    return false;
  }
}

/** A merged row only carries "Routing required" when all versions require routing */
export function presetRowNeedsRouting(
  appId: AppId | undefined,
  row: PresetRowItem,
): boolean {
  return row.versions.every((entry) => presetNeedsRouting(appId, entry));
}

/** Sub-line of account-login ones: which vendor's account is used to log in */
export function loginAccountKey(
  appId: AppId | undefined,
  preset: AnyPreset,
): string {
  const type = (preset as PresetFields).providerType;
  if (type === "github_copilot") return "github";
  if (type === "codex_oauth") return "chatgpt";
  if (type === "xai_oauth") return "xai";
  switch (appId) {
    case "codex":
      return "chatgpt";
    case "gemini":
      return "google";
    case "grokbuild":
      return "xai";
    default:
      return "claude";
  }
}

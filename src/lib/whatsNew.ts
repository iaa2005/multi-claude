import { releaseUrl } from "@/config/project";
import { compareVersions } from "@/lib/version";

/**
 * Update summaries: one `src/whats-new/<version>.json` per version, packed into
 * the installer at build time. A new installer naturally carries the summaries
 * of itself and all previous versions, so the popup needs no network. See the
 * README in the same directory for the format.
 */

export const WHATS_NEW_ITEM_TYPES = ["new", "fix", "improve"] as const;
export type WhatsNewItemType = (typeof WHATS_NEW_ITEM_TYPES)[number];

export const WHATS_NEW_LANGUAGES = ["zh", "zh-TW", "en", "ja"] as const;
export type WhatsNewLanguage = (typeof WHATS_NEW_LANGUAGES)[number];

export type WhatsNewItem = { type: WhatsNewItemType } & Record<
  WhatsNewLanguage,
  string
>;

export interface WhatsNewEntry {
  version: string;
  /** Empty array = no popup for this version (pure build, CI-type versions) */
  items: WhatsNewItem[];
}

const modules = import.meta.glob<WhatsNewEntry>("../whats-new/*.json", {
  eager: true,
  import: "default",
});

/** Summaries of all versions, newest to oldest */
export const WHATS_NEW_ENTRIES: WhatsNewEntry[] = Object.values(modules).sort(
  (a, b) => compareVersions(b.version, a.version),
);

/** The current version is newer than the recorded seen version (or nothing was ever recorded): needs handling once */
export function isNewerThanSeen(
  current: string,
  seen: string | undefined,
): boolean {
  return !seen || compareVersions(current, seen) > 0;
}

/**
 * Versions to show in the startup popup: versions with content in `(seen,
 * current]`, newest to oldest. With no record (upgraded from a version without
 * this feature) the starting point is unknown, so show only the current
 * version.
 */
export function entriesSince(
  entries: WhatsNewEntry[],
  seen: string | undefined,
  current: string,
): WhatsNewEntry[] {
  return entries.filter((entry) => {
    if (entry.items.length === 0) return false;
    if (!seen) return entry.version === current;
    return (
      compareVersions(entry.version, seen) > 0 &&
      compareVersions(entry.version, current) <= 0
    );
  });
}

/** Manual viewing on the about page: versions not exceeding the current one and having content, newest to oldest */
export function entriesUpTo(
  entries: WhatsNewEntry[],
  current: string,
): WhatsNewEntry[] {
  return entries.filter(
    (entry) =>
      entry.items.length > 0 && compareVersions(entry.version, current) <= 0,
  );
}

/**
 * The version to record after viewing: only record upward. Do not lower the
 * record after a downgrade, so versions already seen do not reappear when
 * upgrading again.
 */
export function markSeen(
  seen: string | undefined,
  current: string | undefined,
): string | undefined {
  if (!current) return seen;
  return seen && compareVersions(seen, current) > 0 ? seen : current;
}

export function resolveWhatsNewLanguage(language: string): WhatsNewLanguage {
  return (WHATS_NEW_LANGUAGES as readonly string[]).includes(language)
    ? (language as WhatsNewLanguage)
    : "en";
}

/** MultiClaude's changelog is GitHub Releases: without a version it is the list page, with a version it is the page of that tag. */
export function changelogUrl(
  _language: WhatsNewLanguage,
  version?: string,
): string {
  return releaseUrl(version);
}

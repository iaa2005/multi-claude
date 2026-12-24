/**
 * Lightweight semver comparison, used to judge whether a tool version "has an
 * available update".
 *
 * Why not compare strings with `!==` directly: version numbers are a partial
 * order, and "not equal" does not mean "behind". When an early/prerelease
 * channel is installed locally (e.g. Claude Code's npm `next` tag, whose
 * version number is higher than `latest`), string `!==` misjudges "ahead" as
 * "needs update", causing a permanent false report (always says an update is
 * available, and clicking upgrade triggers the "version unchanged" warning, so
 * the notice never goes away).
 */

interface ParsedVersion {
  /** Three main version segments [major, minor, patch] */
  core: [number, number, number];
  /** Prerelease identifier segments, e.g. "2.1.156-beta.1" → ["beta", "1"]; empty array for releases */
  pre: string[];
}

/** Parses "2.1.156" / "2.1.156-beta.1"; returns null if it cannot be parsed. */
function parseVersion(v: string): ParsedVersion | null {
  const m = v.trim().match(/^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?/);
  if (!m) return null;
  return {
    core: [Number(m[1]), Number(m[2]), Number(m[3])],
    pre: m[4] ? m[4].split(".") : [],
  };
}

/**
 * Compares prerelease segments (following semver):
 * - neither has a prerelease → equal
 * - a version with prerelease < one without (release is higher)
 * - if both have one, compare segment by segment: numeric segments by value,
 *   numeric < non-numeric, non-numeric by ASCII, and with the same prefix more
 *   segments is greater
 */
function comparePre(a: string[], b: string[]): number {
  if (a.length === 0 && b.length === 0) return 0;
  if (a.length === 0) return 1;
  if (b.length === 0) return -1;
  const len = Math.min(a.length, b.length);
  for (let i = 0; i < len; i++) {
    const ai = a[i];
    const bi = b[i];
    const aNum = /^\d+$/.test(ai);
    const bNum = /^\d+$/.test(bi);
    if (aNum && bNum) {
      const d = Number(ai) - Number(bi);
      if (d !== 0) return d < 0 ? -1 : 1;
    } else if (aNum) {
      return -1;
    } else if (bNum) {
      return 1;
    } else if (ai !== bi) {
      return ai < bi ? -1 : 1;
    }
  }
  if (a.length === b.length) return 0;
  return a.length < b.length ? -1 : 1;
}

/**
 * Compares two version numbers.
 * @returns >0 means a is newer than b; <0 means a is older than b; 0 means
 * equal or undeterminable.
 *   Returns 0 when either cannot be parsed (conservative: treated as
 *   "difference undeterminable", no update notice triggered).
 */
export function compareVersions(a: string, b: string): number {
  const pa = parseVersion(a);
  const pb = parseVersion(b);
  if (!pa || !pb) return 0;
  for (let i = 0; i < 3; i++) {
    const d = pa.core[i] - pb.core[i];
    if (d !== 0) return d < 0 ? -1 : 1;
  }
  return comparePre(pa.pre, pb.pre);
}

/**
 * Whether an update is available: true only when `latest` is strictly higher
 * than `current`. Always false when the local version ≥ latest (including
 * early/prerelease versions overtaking latest).
 */
export function isUpdateAvailable(
  current: string | null | undefined,
  latest: string | null | undefined,
): boolean {
  if (!current || !latest) return false;
  return compareVersions(latest, current) > 0;
}

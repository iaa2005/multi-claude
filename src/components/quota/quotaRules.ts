import type { TFunction } from "i18next";
import type { QuotaTier, ResetCredits } from "@/types/subscription";

/**
 * Quota text and colors (v7 QuotaSpec): percentage-per-tier defaults to writing
 * "remaining", changeable to "used" in settings (see QuotaDisplay); balance,
 * Credits and reset counts always write what is left. Colors are always
 * computed from what remains and color only the value (see emphasis): normally
 * green; orange when any tier has less than 20% left (balance excluded, see
 * balanceLine); the whole sentence red when used up / expired / not found.
 * Cards show at most two lines: with more tiers, the first line is always the
 * tier with the shortest window and the rest are merged into one line (see
 * cardRows).
 */
/** Whether percentage-per-tier writes remaining or used (setting `quotaDisplay`, #8024) */
export type QuotaDisplay = "left" | "used";

/** plain: the value doesn't indicate how good the quota is ("used $3.20"), no color */
export type QuotaTone = "normal" | "warning" | "danger" | "muted" | "plain";

export interface QuotaLine {
  key: string;
  text: string;
  /** Value without the tier name ("remaining 62%"); in quota bars the tier name has its own column */
  value?: string;
  tone: QuotaTone;
  /** The value part of the sentence colored by tone ("62%", "¥82.10"), with the rest staying gray; when absent, color the whole sentence */
  emphasis?: string;
  /** Remaining percentage; a balance without a total is Infinity, failure / expired is negative (sorted first) */
  left: number;
  /** How long the quota bar is drawn (0–100); when not given, drawn by what remains (see barPercent) */
  bar?: number;
  /** An extra sentence shown on hover (plan name, failure reason); reset time isn't written here, see resetsAt */
  detail?: string;
  /** Tier name ("5 hours"), placed before the reset countdown in the hover note */
  label?: string;
  /** The time of this tier's next reset; the countdown is computed at render time from the current time (resetText / lineHint) */
  resetsAt?: string | null;
  /** Form used when merged into a card's merged line ("Weekly 64%"); only per-tier quota lines have it */
  short?: string;
  /** Order of tier window lengths, smaller is shorter (see TIER_WINDOW_ORDER) */
  window?: number;
  /** When there is no ratio to draw, this sentence is written in the quota bar's place (reset counts write the earliest expiry date) */
  caption?: string;
  /** Details that don't fit on one line, listed one by one when the quota line is opened (reset counts grouped by expiry date) */
  breakdown?: QuotaBreakdown;
}

export interface QuotaBreakdown {
  title: string;
  /** Accessible name of the open button */
  openLabel: string;
  items: QuotaBreakdownItem[];
  /** Items listed separately below the divider (when opening reset counts on a card, the Credits balance is included) */
  footer?: QuotaBreakdownItem[];
}

export interface QuotaBreakdownItem {
  key: string;
  /** "Oct 12" / "Won't expire" */
  label: string;
  /** "in 8d3h" */
  hint?: string;
  /** "2 times" */
  value: string;
  tone: QuotaTone;
}

export const WARN_BELOW_PERCENT = 20;

export function toneForLeft(left: number): QuotaTone {
  if (left <= 0) return "danger";
  if (left < WARN_BELOW_PERCENT) return "warning";
  return "normal";
}

/** In Chinese, when the tier name ends in a letter or digit ("每周 Opus" (Weekly Opus)), separate it from the following "剩余" (remaining) with a space */
function labelParams(label: string) {
  return {
    label,
    labelSp: /[A-Za-z0-9]$/.test(label) ? `${label} ` : label,
  };
}

/** Pure time strings for computing countdowns, such as "2h30m", "3d12h" */
export function countdownStr(
  resetsAt: string | null | undefined,
  now = Date.now(),
) {
  if (!resetsAt) return null;
  const diffMs = new Date(resetsAt).getTime() - now;
  if (!Number.isFinite(diffMs) || diffMs <= 0) return null;
  const hours = Math.floor(diffMs / (1000 * 60 * 60));
  const minutes = Math.floor((diffMs % (1000 * 60 * 60)) / (1000 * 60));
  if (hours > 24) return `${Math.floor(hours / 24)}d${hours % 24}h`;
  if (hours > 0) return `${hours}h${minutes}m`;
  return `${minutes}m`;
}

/** Tier window length: the first card line writes the shortest tier; unknown tiers sort last */
const TIER_WINDOW_ORDER: Record<string, number> = {
  five_hour: 0,
  gemini_pro: 1,
  gemini_flash: 1,
  gemini_flash_lite: 1,
  seven_day: 2,
  seven_day_fable: 2,
  seven_day_opus: 2,
  seven_day_sonnet: 2,
  weekly_limit: 2,
  "30_day": 3,
  monthly: 3,
  credits: 3,
  premium: 3,
};
const UNKNOWN_WINDOW = 9;

/**
 * One tier of quota → a quota line. Only with `short` given can it be merged
 * into a card's merged line (English and Japanese use short tier names that fit
 * the 136px column); when `display` is used, both the value and the bar are
 * written as used, while color and which tiers are picked still go by remaining
 */
export function tierLine(
  t: TFunction,
  tier: Pick<QuotaTier, "name" | "utilization" | "resetsAt">,
  label: string,
  { short, display = "left" }: { short?: string; display?: QuotaDisplay } = {},
): QuotaLine {
  const left = Math.max(0, Math.round(100 - (tier.utilization ?? 0)));
  const used = display === "used";
  const shown = used ? 100 - left : left;
  const params = labelParams(label);
  return {
    key: tier.name,
    left,
    bar: shown,
    tone: toneForLeft(left),
    emphasis: left <= 0 ? undefined : `${shown}%`,
    text:
      left <= 0
        ? t("quota.tierUsedUp", params)
        : t(used ? "quota.tierUsed" : "quota.tierLeft", {
            ...params,
            value: shown,
          }),
    value:
      left <= 0
        ? t("quota.usedUp")
        : t(used ? "quota.used" : "quota.left", { value: shown }),
    label,
    resetsAt: tier.resetsAt,
    short:
      short === undefined
        ? undefined
        : t("quota.tierShort", { label: short, value: shown }),
    window: TIER_WINDOW_ORDER[tier.name] ?? UNKNOWN_WINDOW,
  };
}

/** Quota bar length (0–100): per-tier lines follow the display mode, others go by remaining; those without a ratio (balance without total) are drawn full */
export function barPercent(line: Pick<QuotaLine, "bar" | "left">): number {
  const value = line.bar ?? line.left;
  return Number.isFinite(value) ? Math.max(0, Math.min(100, value)) : 100;
}

/** "resets in 2h30m"; null when there is no reset time or it has passed */
export function resetText(
  t: TFunction,
  line: Pick<QuotaLine, "resetsAt">,
  now = Date.now(),
): string | null {
  const countdown = countdownStr(line.resetsAt, now);
  return countdown ? t("subscription.resetsIn", { time: countdown }) : null;
}

/** Hover note of a quota line: extra note + "tier name · resets in x"; when there is neither, it is the line itself */
export function lineHint(t: TFunction, line: QuotaLine, now = Date.now()) {
  const reset = resetText(t, line, now);
  return (
    [line.detail, reset && (line.label ? `${line.label} · ${reset}` : reset)]
      .filter(Boolean)
      .join(" · ") || line.text
  );
}

/** Emphasize the reminder when the earliest reset expires within three days */
export const RESET_EXPIRING_SOON_MS = 3 * 24 * 60 * 60 * 1000;

/** Sorted after all tiers: in card merging it follows the weekly tier ("Weekly 64% · Reset 1 time") */
const RESET_CREDITS_WINDOW = UNKNOWN_WINDOW + 1;

function shortDate(iso: string, locale: string): string {
  const date = new Date(iso);
  const sameYear = date.getFullYear() === new Date().getFullYear();
  try {
    return new Intl.DateTimeFormat(
      locale,
      sameYear
        ? { month: "short", day: "numeric" }
        : { year: "numeric", month: "short", day: "numeric" },
    ).format(date);
  } catch {
    return date.toLocaleDateString();
  }
}

/**
 * Stored limit resets of a ChatGPT subscription → a quota line; not shown when
 * there are none (null).
 * Ones that expired after the query are also removed here (quota is cached for
 * a while).
 */
export function resetCreditsLine(
  t: TFunction,
  credits: ResetCredits | null | undefined,
  {
    now = Date.now(),
    locale,
    footer,
  }: { now?: number; locale: string; footer?: QuotaBreakdownItem[] },
): QuotaLine | null {
  const expiries = (credits?.expiresAt ?? []).filter((at) => {
    if (!at) return true;
    const ms = Date.parse(at);
    return !Number.isFinite(ms) || ms > now;
  });
  const count = expiries.length;
  if (count === 0) return null;

  // The backend has already sorted by expiry, with non-expiring ones last
  const first = expiries[0];
  const firstMs = first ? Date.parse(first) : NaN;
  const date =
    first && Number.isFinite(firstMs) ? shortDate(first, locale) : null;
  const expiringSoon =
    Number.isFinite(firstMs) && firstMs - now < RESET_EXPIRING_SOON_MS;

  return {
    key: "reset_credits",
    left: Infinity,
    tone: expiringSoon ? "warning" : "normal",
    emphasis: String(count),
    text: t("quota.resetCredits.left", { count }),
    value: t("quota.resetCredits.value", { count }),
    short: t("quota.resetCredits.short", { count }),
    caption: date
      ? t("quota.resetCredits.expiresOn", { date })
      : t("quota.resetCredits.noExpiry"),
    detail: date
      ? t("quota.resetCredits.detail", { count, date })
      : t("quota.resetCredits.detailNoExpiry", { count }),
    window: RESET_CREDITS_WINDOW,
    // With only one, the line already says everything, no need to open; unless
    // something else is attached (footer)
    breakdown:
      count > 1 || footer?.length
        ? {
            title: t("quota.resetCredits.title"),
            openLabel: t("quota.resetCredits.showAll", { count }),
            items: resetCreditGroups(t, expiries, { now, locale }),
            footer: footer?.length ? footer : undefined,
          }
        : undefined,
  };
}

/**
 * Codex Credits are metered at API price: the official price list's Credits per
 * million tokens = API dollar price × 25 (GPT-6 Astra input 250 Credits ↔ $10,
 * Sol and Luna likewise), i.e. 1 Credit = $0.04.
 * The API doesn't provide this ratio; change it only here when OpenAI changes
 * prices
 */
export const CODEX_USD_PER_CREDIT = 0.04;

/** Sorted after reset counts */
const CREDITS_WINDOW = RESET_CREDITS_WINDOW + 1;

/**
 * Codex Credits balance bought with a ChatGPT subscription → a quota line; not
 * shown when there is none (null).
 * When expanded, the quota bar slot shows the Credits count and the value shows
 * the approximate dollars (money last); cards only use dollars (short / text)
 */
export function creditsLine(
  t: TFunction,
  balance: number | null | undefined,
  { locale }: { locale: string },
): QuotaLine | null {
  if (typeof balance !== "number" || !Number.isFinite(balance) || balance <= 0)
    return null;
  const usd = Math.round(balance * CODEX_USD_PER_CREDIT);
  // Dollars rounded to integers without thousands separators ("about $2500");
  // write "< $1" when under $1
  const dollars = usd >= 1 ? `$${usd}` : "<$1";
  let count: string;
  try {
    count = new Intl.NumberFormat(locale, { maximumFractionDigits: 2 }).format(
      balance,
    );
  } catch {
    count = String(balance);
  }
  return {
    key: "credits_balance",
    left: Infinity,
    tone: "normal",
    emphasis: dollars,
    text: t("quota.credits.text", { usd: dollars }),
    value: t("quota.credits.usd", { usd: dollars }),
    short: dollars,
    caption: count,
    detail: t("quota.credits.detail", { balance: count, usd: dollars }),
    window: CREDITS_WINDOW,
  };
}

/** The Credits balance written as one dropdown item ("Credits  62,500  about $2500"), money last */
export function creditsBreakdownItem(
  t: TFunction,
  line: QuotaLine,
): QuotaBreakdownItem {
  return {
    key: line.key,
    label: t("quota.credits.label"),
    hint: line.caption,
    value: line.value ?? line.text,
    tone: line.tone,
  };
}

/** Same-day expiries are merged into one item ("Oct 12 · in 8d3h · 2 times"), non-expiring ones last */
function resetCreditGroups(
  t: TFunction,
  expiries: (string | null)[],
  { now, locale }: { now: number; locale: string },
): QuotaBreakdownItem[] {
  // An unparseable expiry time is treated as non-expiring, same as the backend
  const groups = new Map<string, { at: string | null; count: number }>();
  for (const at of expiries) {
    const known = at && Number.isFinite(Date.parse(at)) ? at : null;
    const key = known ? shortDate(known, locale) : "no_expiry";
    const group = groups.get(key);
    if (group) group.count += 1;
    else groups.set(key, { at: known, count: 1 });
  }
  return [...groups].map(([key, { at, count }]) => {
    const countdown = countdownStr(at, now);
    return {
      key,
      label: at ? key : t("quota.resetCredits.noExpiry"),
      hint: countdown
        ? t("quota.resetCredits.inTime", { time: countdown })
        : undefined,
      value: t("quota.resetCredits.times", { count }),
      tone:
        at && Date.parse(at) - now < RESET_EXPIRING_SOON_MS
          ? "warning"
          : "normal",
    };
  });
}

/**
 * Balance is always gray and only turns red when used up: no "almost used up"
 * emphasis. Different shades of balance on several cards read like something
 * went wrong rather than "almost used up" (decided by Jason on 10-04). left is
 * still computed from the total and is still used for bar length when expanded
 * and for choosing which lines when there are many
 */
export function balanceLine(
  t: TFunction,
  {
    key = "balance",
    remaining,
    total,
    unit,
    detail,
  }: {
    key?: string;
    remaining: number;
    total?: number | null;
    unit?: string | null;
    detail?: string;
  },
): QuotaLine {
  const hasTotal = typeof total === "number" && total > 0;
  const left =
    remaining <= 0 ? 0 : hasTotal ? (remaining / total) * 100 : Infinity;
  const value = `${remaining.toFixed(2)}${unit ? ` ${unit}` : ""}`;
  return {
    key,
    left,
    tone: remaining <= 0 ? "danger" : "normal",
    emphasis: remaining <= 0 ? undefined : value,
    text:
      remaining <= 0 ? t("quota.balanceUsedUp") : t("quota.balance", { value }),
    detail,
  };
}

export function expiredLine(
  t: TFunction,
  detail?: string,
  key = "expired",
): QuotaLine {
  return {
    key,
    left: -1,
    tone: "danger",
    text: t("quota.planExpired"),
    detail,
  };
}

/** Key of the query-failure line: the quota column uses it to judge whether this requery succeeded */
export const FAILED_LINE_KEY = "failed";

/** Query failed: the first line in red, the second in gray with the reason */
export function failedLines(t: TFunction, reason?: string | null): QuotaLine[] {
  const lines: QuotaLine[] = [
    {
      key: FAILED_LINE_KEY,
      left: -2,
      tone: "danger",
      text: t("quota.failed"),
    },
  ];
  const text = reason?.trim();
  if (text) lines.push({ key: "reason", left: -2, tone: "muted", text });
  return lines;
}

/** Maximum lines kept on a card: keep those with the least remaining, then restore the original order */
export function pickLines(lines: QuotaLine[], max = 2): QuotaLine[] {
  if (lines.length <= max) return lines;
  return lines
    .map((line, index) => ({ line, index }))
    .sort((a, b) => a.line.left - b.line.left)
    .slice(0, max)
    .sort((a, b) => a.index - b.index)
    .map(({ line }) => line);
}

/** Maximum segments in a merged line, more won't fit */
const MERGED_MAX = 2;

/**
 * The lines on a card, each with one or several segments. If they fit, one tier
 * per line; if not, for per-tier quota the first line is always the tier with
 * the shortest window (position doesn't jump with usage), the rest are merged
 * into one line (when more than two segments, keep the least remaining); other
 * quota lines (balance, failure) still keep the few with the least remaining
 */
export function cardRows(lines: QuotaLine[], max = 2): QuotaLine[][] {
  if (lines.length <= max) return lines.map((line) => [line]);
  if (max < 2 || !lines.every((line) => line.short)) {
    return pickLines(lines, max).map((line) => [line]);
  }
  const heads = lines
    .map((line, index) => ({ line, index }))
    .sort(
      (a, b) =>
        (a.line.window ?? UNKNOWN_WINDOW) - (b.line.window ?? UNKNOWN_WINDOW) ||
        a.index - b.index,
    )
    .slice(0, max - 1)
    .map(({ line }) => line);
  const rest = lines.filter((line) => !heads.includes(line));
  return [...heads.map((line) => [line]), pickLines(rest, MERGED_MAX)];
}

/** Relative time ("3 minutes ago") */
export function formatRelativeTime(
  timestamp: number,
  now: number,
  t: TFunction,
): string {
  const diff = Math.floor((now - timestamp) / 1000);
  if (diff < 60) return t("usage.justNow");
  if (diff < 3600)
    return t("usage.minutesAgo", { count: Math.floor(diff / 60) });
  if (diff < 86400)
    return t("usage.hoursAgo", { count: Math.floor(diff / 3600) });
  return t("usage.daysAgo", { count: Math.floor(diff / 86400) });
}

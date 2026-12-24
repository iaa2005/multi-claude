export function parseFiniteNumber(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }

  if (typeof value === "string") {
    const parsed = Number.parseFloat(value);
    return Number.isFinite(parsed) ? parsed : null;
  }

  return null;
}

export function fmtInt(
  value: unknown,
  locale?: string,
  fallback: string = "--",
): string {
  const num = parseFiniteNumber(value);
  if (num == null) return fallback;
  return new Intl.NumberFormat(locale).format(Math.trunc(num));
}

export function fmtUsd(
  value: unknown,
  digits: number,
  fallback: string = "--",
): string {
  const num = parseFiniteNumber(value);
  if (num == null) return fallback;
  return `$${num.toFixed(digits)}`;
}

/** Requests with fewer output tokens than this (tool calls and the like) get no speed: returning 15 tokens in 0.1 seconds would compute an absurd number. */
export const SPEED_MIN_OUTPUT_TOKENS = 100;

interface OutputTokensPerSecondInput {
  outputTokens: unknown;
  latencyMs: unknown;
  firstTokenMs?: unknown;
  dataSource?: unknown;
}

/**
 * Generation time of a request (milliseconds) = duration − first token time.
 * Returns null when the duration or first token time is missing, or the
 * difference is not greater than 0. Only counts requests recorded by the
 * routing service: the duration and first token time of session logs are
 * estimated from timestamps and do not count as precise speed (session logs
 * have a separate estimate, see [getEstimatedTokensPerSecond]); non-streaming
 * requests have no first token.
 */
export function getGenerationMs(
  log: OutputTokensPerSecondInput,
): number | null {
  if (isSessionLogRequest(log)) return null;
  const latencyMs = parseFiniteNumber(log.latencyMs);
  const firstTokenMs = parseFiniteNumber(log.firstTokenMs);
  if (latencyMs == null || firstTokenMs == null) return null;
  const generationMs = latencyMs - firstTokenMs;
  return generationMs > 0 ? generationMs : null;
}

// No speed is computed when the generation window is shorter than this: when a
// relay buffers and spits everything out at once, or a short reply falls
// entirely in the same network packet, the window is only a few milliseconds,
// and what would be computed is the transfer burst rather than the generation
// speed.
export const SPEED_MIN_GENERATION_MS = 100;

/** Whether a speed can be computed for this request: output of at least 100 tokens, and a generation time of at least 100 milliseconds. */
export function isSpeedEligible(log: OutputTokensPerSecondInput): boolean {
  const outputTokens = parseFiniteNumber(log.outputTokens);
  const generationMs = getGenerationMs(log);
  return (
    outputTokens != null &&
    outputTokens >= SPEED_MIN_OUTPUT_TOKENS &&
    generationMs != null &&
    generationMs >= SPEED_MIN_GENERATION_MS
  );
}

/** Speed of a single request (tok/s) = output tokens ÷ ((duration − first token time) / 1000); returns null when the conditions are not met. */
export function getOutputTokensPerSecond(
  log: OutputTokensPerSecondInput,
): number | null {
  if (!isSpeedEligible(log)) return null;
  const outputTokens = parseFiniteNumber(log.outputTokens) as number;
  const generationMs = getGenerationMs(log) as number;
  const tps = outputTokens / (generationMs / 1000);
  return Number.isFinite(tps) && tps > 0 ? tps : null;
}

/**
 * Output threshold for estimated speed. Requests imported from session logs
 * have no first token timing; the duration is estimated from log timestamps and
 * includes the wait for the first token; the less output, the larger the share
 * of that wait and the lower the result, so the threshold is higher than for
 * the precise definition.
 */
export const SPEED_ESTIMATE_MIN_OUTPUT_TOKENS = 200;

/** No speed is estimated when the estimated duration is shorter than this: 200 or more output tokens in under 1 second most likely means the start point was taken too late. */
export const SPEED_ESTIMATE_MIN_DURATION_MS = 1000;

/** Whether this request was imported from a session log (not recorded by the routing service). */
export function isSessionLogRequest(log: { dataSource?: unknown }): boolean {
  return (
    typeof log.dataSource === "string" &&
    log.dataSource !== "" &&
    log.dataSource !== "proxy"
  );
}

/**
 * Whether a speed can be estimated for this request (the same definition as the
 * backend's `speed_estimate_eligible_sql`): imported from a session log, at
 * least 200 output tokens, and an estimated duration of at least 1 second.
 * Those with a derived first token time are still computed over the whole
 * duration.
 */
export function isSpeedEstimateEligible(
  log: OutputTokensPerSecondInput,
): boolean {
  const outputTokens = parseFiniteNumber(log.outputTokens);
  const latencyMs = parseFiniteNumber(log.latencyMs);
  return (
    isSessionLogRequest(log) &&
    outputTokens != null &&
    outputTokens >= SPEED_ESTIMATE_MIN_OUTPUT_TOKENS &&
    latencyMs != null &&
    latencyMs >= SPEED_ESTIMATE_MIN_DURATION_MS
  );
}

/** Estimated speed of a single request (tok/s) = output tokens ÷ (estimated duration / 1000), including the wait for the first token; returns null when the conditions are not met. */
export function getEstimatedTokensPerSecond(
  log: OutputTokensPerSecondInput,
): number | null {
  if (!isSpeedEstimateEligible(log)) return null;
  const outputTokens = parseFiniteNumber(log.outputTokens) as number;
  const latencyMs = parseFiniteNumber(log.latencyMs) as number;
  const tps = outputTokens / (latencyMs / 1000);
  return Number.isFinite(tps) && tps > 0 ? tps : null;
}

/**
 * Aggregate speed = Σoutput ÷ Σgeneration time (only requests meeting the
 * conditions), not a per-request average: a per-request average would be skewed
 * by short requests. Both numerator and denominator come from the backend
 * aggregation (or [sumSpeedTotals]).
 */
export function getAggregateTokensPerSecond(
  outputTokens: unknown,
  generationMs: unknown,
): number | null {
  const output = parseFiniteNumber(outputTokens);
  const ms = parseFiniteNumber(generationMs);
  if (output == null || ms == null || output <= 0 || ms <= 0) return null;
  const tps = output / (ms / 1000);
  return Number.isFinite(tps) && tps > 0 ? tps : null;
}

/** Aggregation when the frontend already has the details: only requests meeting the conditions are accumulated. */
export function sumSpeedTotals(logs: readonly OutputTokensPerSecondInput[]): {
  outputTokens: number;
  generationMs: number;
} {
  let outputTokens = 0;
  let generationMs = 0;
  for (const log of logs) {
    if (!isSpeedEligible(log)) continue;
    outputTokens += parseFiniteNumber(log.outputTokens) as number;
    generationMs += getGenerationMs(log) as number;
  }
  return { outputTokens, generationMs };
}

/** Display of tok/s: rounded to an integer when ≥ 1, otherwise one decimal; null is returned as is (the UI shows "—"). */
export function formatTokensPerSecond(tps: number | null): string | null {
  if (tps == null) return null;
  return tps >= 1 ? Math.round(tps).toString() : tps.toFixed(1);
}

/** Display of first token time: milliseconds converted to seconds, one decimal; returns null when there is no value (the UI shows "—"). */
export function formatFirstTokenSeconds(ms: unknown): string | null {
  const value = parseFiniteNumber(ms);
  if (value == null || value < 0) return null;
  return `${(value / 1000).toFixed(1)}s`;
}

export function formatOutputTokensPerSecond(
  log: OutputTokensPerSecondInput,
): string | null {
  return formatTokensPerSecond(getOutputTokensPerSecond(log));
}

export function formatEstimatedTokensPerSecond(
  log: OutputTokensPerSecondInput,
): string | null {
  return formatTokensPerSecond(getEstimatedTokensPerSecond(log));
}

/**
 * Token counts in tables and metric cards: written in full below 10,000 (with
 * thousands separators), compressed to at most 3 significant digits above that
 * (48.2K, 189K, 18.2M), with the exact value in title. All four languages use
 * K/M/B, consistent with the design board.
 */
export function formatTokensCompact(value: unknown, locale?: string): string {
  const num = parseFiniteNumber(value);
  if (num == null) return "--";
  const abs = Math.abs(num);
  if (abs < 10_000) {
    return new Intl.NumberFormat(locale).format(Math.round(num));
  }
  const units: Array<[number, string]> = [
    [1e9, "B"],
    [1e6, "M"],
    [1e3, "K"],
  ];
  for (let i = 0; i < units.length; i++) {
    const [size, suffix] = units[i];
    if (abs >= size) {
      const scaled = Number((num / size).toPrecision(3));
      // When 999.95K rounds up to 1000K, switch to the next larger unit
      if (Math.abs(scaled) >= 1000 && i > 0) {
        const [biggerSize, biggerSuffix] = units[i - 1];
        return `${Number((num / biggerSize).toPrecision(3))}${biggerSuffix}`;
      }
      return `${scaled}${suffix}`;
    }
  }
  return String(num);
}

function normalizeLanguageTag(language: string): string {
  return language.toLowerCase().replace(/_/g, "-");
}

function isTraditionalChineseLanguage(normalizedLanguage: string): boolean {
  return (
    normalizedLanguage === "zh-tw" ||
    normalizedLanguage.startsWith("zh-hant") ||
    normalizedLanguage.startsWith("zh-hk") ||
    normalizedLanguage.startsWith("zh-mo")
  );
}

export function getLocaleFromLanguage(language: string): string {
  if (!language) return "en-US";
  const normalized = normalizeLanguageTag(language);
  if (normalized === "zh") return "zh-CN";
  if (isTraditionalChineseLanguage(normalized)) {
    return "zh-TW";
  }
  if (normalized.startsWith("zh")) return "zh-CN";
  if (normalized.startsWith("ja")) return "ja-JP";
  if (normalized.startsWith("tr")) return "tr-TR";
  if (normalized.startsWith("ru")) return "ru-RU";
  return "en-US";
}

interface I18nLike {
  resolvedLanguage?: string;
  language?: string;
}

export function getResolvedLang(i18n: I18nLike): string {
  return i18n.resolvedLanguage || i18n.language || "en";
}

function isCjkLanguage(lang: string): boolean {
  const normalized = normalizeLanguageTag(lang);
  return normalized.startsWith("zh") || normalized.startsWith("ja");
}

/** Names in a list: Chinese and Japanese use `、` (the ideographic comma), other languages use a comma. */
export function joinNames(items: readonly string[], lang: string): string {
  return items.join(isCjkLanguage(lang) ? "、" : ", ");
}

/** Clauses in a list: Chinese and Japanese use the full-width semicolon, other languages use a semicolon. */
export function joinClauses(items: readonly string[], lang: string): string {
  return items.join(isCjkLanguage(lang) ? "；" : "; ");
}

/**
 * Compact display of Token counts.
 *
 * Why: Chinese and Japanese users expect the `亿/万` (hundred million / ten
 * thousand) scale; English users expect K/M/B. Sharing the same formatting
 * logic avoids the Hero card and the per-app cards displaying inconsistently.
 * `compactDecimals=2` is used for the subtitle of the Hero large number (more
 * precise), and the default of 1 decimal for card secondary fields.
 */
export function formatTokensShort(
  value: number,
  lang: string,
  compactDecimals: 1 | 2 = 1,
): string {
  if (!Number.isFinite(value) || value <= 0) return "0";
  const decimals = compactDecimals;
  const normalizedLang = normalizeLanguageTag(lang);
  if (isTraditionalChineseLanguage(normalizedLang)) {
    if (value >= 1e8) return `${(value / 1e8).toFixed(2)} 億`;
    if (value >= 1e4) return `${(value / 1e4).toFixed(decimals)} 萬`;
    return value.toLocaleString("zh-TW");
  }
  if (normalizedLang.startsWith("zh") || normalizedLang.startsWith("ja")) {
    if (value >= 1e8) return `${(value / 1e8).toFixed(2)} 亿`;
    if (value >= 1e4) return `${(value / 1e4).toFixed(decimals)} 万`;
    return value.toLocaleString();
  }
  if (value >= 1e9) return `${(value / 1e9).toFixed(2)}B`;
  if (value >= 1e6) return `${(value / 1e6).toFixed(2)}M`;
  if (value >= 1e3) return `${(value / 1e3).toFixed(decimals)}K`;
  return value.toLocaleString();
}

/** 「刚刚」 (just now), 「N 分钟前」 (N minutes ago), 「N 小时前」 (N hours ago), 「N 天前」 (N days ago) */
export function formatRelativeTime(
  timestampMs: number,
  t: (key: string, options?: { count?: number }) => string,
  nowMs: number = Date.now(),
): string {
  const diffMinutes = Math.max(0, Math.floor((nowMs - timestampMs) / 60_000));
  if (diffMinutes < 1) return t("usage.justNow");
  if (diffMinutes < 60) return t("usage.minutesAgo", { count: diffMinutes });
  const hours = Math.floor(diffMinutes / 60);
  if (hours < 24) return t("usage.hoursAgo", { count: hours });
  return t("usage.daysAgo", { count: Math.floor(hours / 24) });
}

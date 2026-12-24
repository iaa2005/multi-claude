import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useRequestLogs } from "@/lib/query/usage";
import { TablePagination } from "./TablePagination";
import { HelpTip } from "@/components/ui/help-tip";
import { AppGlyph, APP_DISPLAY_NAME } from "@/components/shell/AppGlyph";
import type { AppId } from "@/lib/api";
import {
  getFreshInputTokens,
  isUnpricedUsage,
  type LogFilters,
  type RequestLog,
  type UsageRangeSelection,
} from "@/types/usage";
import { cn } from "@/lib/utils";
import {
  fmtInt,
  fmtUsd,
  formatEstimatedTokensPerSecond,
  formatFirstTokenSeconds,
  formatOutputTokensPerSecond,
  formatTokensCompact,
  getLocaleFromLanguage,
  isSessionLogRequest,
  parseFiniteNumber,
} from "./format";
import { usageTable } from "./usageTable";
import { getUsageProviderLabel, usageProviderTitle } from "./providerLabel";

interface RequestLogTableProps {
  range: UsageRangeSelection;
  /** Old interface kept; the time range is controlled by the filter at the top of the page */
  rangeLabel?: string;
  appType?: string;
  providerName?: string;
  model?: string;
  /** Status code filter (dropdown on the right of the tab row) */
  statusCode?: number;
  refreshIntervalMs: number;
  /** Click a row to open the request details */
  onOpenDetail?: (requestId: string) => void;
}

const pad2 = (value: number) => String(value).padStart(2, "0");

const isSameLocalDay = (a: Date, b: Date) =>
  a.getFullYear() === b.getFullYear() &&
  a.getMonth() === b.getMonth() &&
  a.getDate() === b.getDate();

/**
 * Time in the table: today (local time zone) shows only the time "14:32:05",
 * other days show "09-30 14:21". The full time is in the hover tip and the
 * details drawer.
 */
export function formatLogTime(createdAt: number, now = new Date()): string {
  const date = new Date(createdAt * 1000);
  const clock = `${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
  if (isSameLocalDay(date, now)) {
    return `${clock}:${pad2(date.getSeconds())}`;
  }
  return `${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ${clock}`;
}

/** "2026-09-30 14:21:05": the full local time seen on hover. */
export function formatLogFullTime(createdAt: number): string {
  const date = new Date(createdAt * 1000);
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(
    date.getDate(),
  )} ${pad2(date.getHours())}:${pad2(date.getMinutes())}:${pad2(
    date.getSeconds(),
  )}`;
}

export function isKnownAppId(appType: string): appType is AppId {
  return appType in APP_DISPLAY_NAME;
}

export function appDisplayName(appType: string): string {
  return isKnownAppId(appType) ? APP_DISPLAY_NAME[appType] : appType;
}

/**
 * Short names for the "App" column of the request log: the icon already
 * distinguishes the brand (Claude Code / Desktop by a corner badge), so the
 * column keeps only the shortest recognizable name and gives the width to the
 * provider column. The full name is in the hover tip.
 */
const APP_SHORT_NAME: Record<AppId, string> = {
  claude: "Claude",
  "claude-desktop": "Desktop",
  "claude-science": "Science",
  codex: "Codex",
  gemini: "Gemini",
  grokbuild: "Grok",
  opencode: "OpenCode",
  openclaw: "OpenClaw",
  hermes: "Hermes",
  pi: "Pi",
  mcode: "MiniMax",
};

export function appShortName(appType: string): string {
  return isKnownAppId(appType) ? APP_SHORT_NAME[appType] : appType;
}

const isSuccessStatus = (code: number) => code >= 200 && code < 300;

export function RequestLogTable({
  range,
  appType: dashboardAppType,
  providerName,
  model,
  statusCode,
  refreshIntervalMs,
  onOpenDetail,
}: RequestLogTableProps) {
  const { t, i18n } = useTranslation();
  const [page, setPage] = useState(0);
  const pageSize = 20;

  const effectiveFilters: LogFilters = {
    appType:
      dashboardAppType && dashboardAppType !== "all"
        ? dashboardAppType
        : undefined,
    providerName,
    model,
    statusCode,
  };

  const { data: result, isLoading } = useRequestLogs({
    filters: effectiveFilters,
    range,
    page,
    pageSize,
    options: {
      refetchInterval: refreshIntervalMs > 0 ? refreshIntervalMs : false,
    },
  });

  const logs = result?.data ?? [];
  const total = result?.total ?? 0;
  const totalPages = Math.max(1, Math.ceil(total / pageSize));

  useEffect(() => {
    setPage(0);
  }, [
    dashboardAppType,
    providerName,
    model,
    statusCode,
    range.customEndDate,
    range.customStartDate,
    range.preset,
  ]);

  const language = i18n.resolvedLanguage || i18n.language || "en";
  const locale = getLocaleFromLanguage(language);
  // "Today" is judged in the local time zone; the current time is taken once
  // per render (including auto refresh)
  const now = new Date();

  if (isLoading) {
    return <div className={usageTable.skeleton} />;
  }

  const renderRow = (log: RequestLog) => {
    const unpriced = isUnpricedUsage(log);
    const freshInput = getFreshInputTokens(log);
    const isCacheInclusive = log.inputTokens !== freshInput;
    const time = formatLogTime(log.createdAt, now);
    const fullTime = formatLogFullTime(log.createdAt);
    const providerLabel = getUsageProviderLabel(log.providerName, t);
    const provider = providerLabel.shortLabel;
    const exactTps = formatOutputTokensPerSecond(log);
    // Requests imported from session logs have no first token timing; the speed
    // is estimated from log timestamps and prefixed with ≈
    const estimatedTps =
      exactTps == null ? formatEstimatedTokensPerSecond(log) : null;
    const tps = exactTps ?? estimatedTps;
    const latency = parseFiniteNumber(log.latencyMs);
    const firstToken = parseFiniteNumber(log.firstTokenMs);
    const firstTokenText = formatFirstTokenSeconds(firstToken);
    // The duration and first token time of session logs are both estimated from
    // timestamps, marked with ≈
    const isSession = isSessionLogRequest(log);
    const timing =
      latency != null && latency > 0
        ? {
            duration: (latency / 1000).toFixed(1),
            ttft: firstToken != null ? (firstToken / 1000).toFixed(1) : null,
          }
        : null;
    const timingTip =
      timing == null
        ? undefined
        : !isSession
          ? timing.ttft != null
            ? t("usage.timingTip", timing)
            : undefined
          : timing.ttft != null
            ? t("usage.estimatedTimingTipWithFirstToken", timing)
            : estimatedTps != null
              ? t("usage.estimatedTimingTip", timing)
              : undefined;
    const multiplier = parseFiniteNumber(log.costMultiplier);
    const modelTitle =
      log.requestModel && log.requestModel !== log.model
        ? `${log.requestModel} → ${log.model}`
        : log.model;
    const hasCache = log.cacheReadTokens > 0;

    return (
      <tr
        key={log.requestId}
        className={onOpenDetail ? usageTable.rowInteractive : usageTable.row}
        onClick={() => onOpenDetail?.(log.requestId)}
      >
        {/* The time and app columns are tightened to content width (w-px), leaving the extra width to the numeric columns that follow */}
        <td className={cn(usageTable.td, "w-px")}>
          <button
            type="button"
            className="rounded-[4px] text-start tabular-nums focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            title={fullTime}
            aria-label={t("usage.openRequestDetail", {
              time: fullTime,
              provider,
            })}
            onClick={(event) => {
              event.stopPropagation();
              onOpenDetail?.(log.requestId);
            }}
          >
            {time}
          </button>
          {!isSuccessStatus(log.statusCode) && (
            <span
              className="ms-1.5 rounded-[4px] bg-danger-soft px-1 text-badge text-danger-text"
              title={log.errorMessage || undefined}
            >
              {log.statusCode}
            </span>
          )}
        </td>
        <td className={cn(usageTable.td, "w-px")}>
          <span
            className="flex max-w-[88px] items-center gap-1.5"
            title={appDisplayName(log.appType)}
          >
            {isKnownAppId(log.appType) && (
              <AppGlyph
                app={log.appType}
                size={14}
                badgeClassName="bg-surface"
              />
            )}
            <span className="truncate" aria-hidden="true">
              {appShortName(log.appType)}
            </span>
            <span className="sr-only">{appDisplayName(log.appType)}</span>
          </span>
        </td>
        {/*
         * The provider and model columns take width proportionally (max-w-0
         * makes the percentage width take effect and the content truncate); the
         * proportions total 32%: at 40% the numeric columns are left with only
         * their content width at common window sizes, loose on the left and
         * cramped on the right. Model names are usually longer than provider
         * names; what does not fit is truncated, and hovering shows the full
         * name
         */}
        <td className={cn(usageTable.td, "w-[14%] max-w-0")}>
          <span
            className="block truncate"
            title={usageProviderTitle(providerLabel)}
          >
            {provider}
          </span>
        </td>
        <td className={cn(usageTable.td, usageTable.mono, "w-[18%] max-w-0")}>
          <span className="block truncate" title={modelTitle}>
            {log.model}
          </span>
        </td>
        <td
          className={usageTable.td}
          title={
            isCacheInclusive
              ? `${fmtInt(freshInput, locale)} (${t("usage.rawInputLabel")}: ${fmtInt(log.inputTokens, locale)})`
              : fmtInt(freshInput, locale)
          }
        >
          {formatTokensCompact(freshInput, locale)}
        </td>
        <td className={usageTable.td} title={fmtInt(log.outputTokens, locale)}>
          {formatTokensCompact(log.outputTokens, locale)}
        </td>
        <td
          className={cn(usageTable.td, !hasCache && usageTable.muted)}
          title={t("usage.cacheTip", {
            read: fmtInt(log.cacheReadTokens, locale),
            write: fmtInt(log.cacheCreationTokens, locale),
          })}
        >
          {hasCache ? formatTokensCompact(log.cacheReadTokens, locale) : "—"}
        </td>
        <td
          className={cn(
            usageTable.td,
            "font-medium",
            unpriced && "font-normal text-fg-3",
          )}
          title={
            multiplier != null && multiplier !== 1
              ? `${t("usage.costMultiplier")} ×${multiplier.toFixed(2)}`
              : undefined
          }
        >
          {unpriced ? t("usage.unpriced") : fmtUsd(log.totalCostUsd, 4)}
        </td>
        <td
          className={cn(usageTable.td, tps == null && usageTable.muted)}
          title={timingTip}
        >
          {tps == null ? (
            "—"
          ) : (
            <>
              {estimatedTps != null && "≈"}
              {tps}
              <span className="ms-0.5 text-badge font-normal text-fg-3">
                tok/s
              </span>
            </>
          )}
        </td>
        <td
          className={cn(
            usageTable.td,
            firstTokenText == null && usageTable.muted,
          )}
          title={timingTip}
        >
          {isSession && firstTokenText != null && "≈"}
          {firstTokenText ?? "—"}
        </td>
      </tr>
    );
  };

  return (
    <div className="flex flex-col">
      <div className={usageTable.scroller}>
        {/* At the minimum window (900) with the sidebar expanded, the table area is only 644px: with a minimum width beyond it, the rightmost speed column gets pushed out of sight into horizontal scrolling */}
        <table
          className={cn(usageTable.table, "min-w-[620px]")}
          aria-label={t("usage.requestLogs")}
        >
          <thead>
            <tr className={usageTable.headRow}>
              <th className={usageTable.th}>{t("usage.time")}</th>
              <th className={usageTable.th}>{t("usage.app")}</th>
              <th className={usageTable.th}>{t("usage.provider")}</th>
              <th className={usageTable.th}>{t("usage.model")}</th>
              <th className={usageTable.th}>{t("usage.freshInput")}</th>
              <th className={usageTable.th}>{t("usage.outputTokens")}</th>
              <th className={usageTable.th}>{t("usage.cacheReadTokens")}</th>
              <th className={usageTable.th}>{t("usage.cost")}</th>
              <th className={usageTable.th}>
                <span className="inline-flex items-center gap-0.5">
                  {t("usage.speed")}
                  <HelpTip title={t("usage.speedHelpTitle")} align="end">
                    {t("usage.speedHelp")}
                  </HelpTip>
                </span>
              </th>
              <th className={usageTable.th}>
                <span className="inline-flex items-center gap-0.5">
                  {t("usage.firstToken")}
                  <HelpTip title={t("usage.firstTokenHelpTitle")} align="end">
                    {t("usage.firstTokenHelp")}
                  </HelpTip>
                </span>
              </th>
            </tr>
          </thead>
          <tbody>
            {logs.length === 0 ? (
              <tr>
                <td colSpan={10} className={usageTable.empty}>
                  {t("usage.noData")}
                </td>
              </tr>
            ) : (
              logs.map(renderRow)
            )}
          </tbody>
        </table>
      </div>

      <TablePagination
        page={page}
        totalPages={totalPages}
        total={total}
        onPageChange={setPage}
      />
    </div>
  );
}

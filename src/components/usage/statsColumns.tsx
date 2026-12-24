import { useTranslation } from "react-i18next";
import { HelpTip } from "@/components/ui/help-tip";
import { cn } from "@/lib/utils";
import {
  formatFirstTokenSeconds,
  formatTokensPerSecond,
  getAggregateTokensPerSecond,
} from "./format";
import { usageTable } from "./usageTable";

/** Speed numerator and denominator and median first token time shared by provider / model statistics rows (the backend only counts detail requests meeting the conditions). */
export interface SpeedTotals {
  speedOutputTokens?: number;
  speedGenerationMs?: number;
  estSpeedOutputTokens?: number;
  estSpeedDurationMs?: number;
  firstTokenMedianMs?: number | null;
  estFirstTokenMedianMs?: number | null;
}

/** Aggregate speed of a row: Σoutput ÷ Σgeneration time. */
export function getStatsSpeed(stat: SpeedTotals): string | null {
  return formatTokensPerSecond(
    getAggregateTokensPerSecond(stat.speedOutputTokens, stat.speedGenerationMs),
  );
}

/**
 * Aggregate estimated speed of requests imported from session logs: Σoutput ÷
 * Σestimated duration (including the wait for the first token). Used in place
 * only when there is no precise speed, and displayed with a ≈ prefix.
 */
export function getStatsEstimatedSpeed(stat: SpeedTotals): string | null {
  return formatTokensPerSecond(
    getAggregateTokensPerSecond(
      stat.estSpeedOutputTokens,
      stat.estSpeedDurationMs,
    ),
  );
}

/** Headers of the three columns 「成功率」 (Success rate), 「速度」 (Speed) and 「首字」 (First token), shared by provider and model statistics. */
export function PerformanceHeaders() {
  const { t } = useTranslation();
  return (
    <>
      <th className={usageTable.th}>{t("usage.successRate")}</th>
      <th className={usageTable.th}>
        <span className="inline-flex items-center gap-0.5">
          {t("usage.speed")}
          <HelpTip title={t("usage.speedSumHelpTitle")} align="end">
            {t("usage.speedSumHelp")}
          </HelpTip>
        </span>
      </th>
      <th className={usageTable.th}>
        <span className="inline-flex items-center gap-0.5">
          {t("usage.firstToken")}
          <HelpTip title={t("usage.firstTokenSumHelpTitle")} align="end">
            {t("usage.firstTokenSumHelp")}
          </HelpTip>
        </span>
      </th>
    </>
  );
}

/** Cells of the three columns 「成功率」 (Success rate), 「速度」 (Speed) and 「首字」 (First token); when the precise value is missing, the estimate from session logs is used, marked with ≈. */
export function PerformanceCells({
  stat,
}: {
  stat: SpeedTotals & { successRate: number };
}) {
  const exactSpeed = getStatsSpeed(stat);
  const estimatedSpeed =
    exactSpeed == null ? getStatsEstimatedSpeed(stat) : null;
  const speed = exactSpeed ?? estimatedSpeed;
  const exactFirstToken = formatFirstTokenSeconds(stat.firstTokenMedianMs);
  const estimatedFirstToken =
    exactFirstToken == null
      ? formatFirstTokenSeconds(stat.estFirstTokenMedianMs)
      : null;
  const firstToken = exactFirstToken ?? estimatedFirstToken;
  return (
    <>
      <td className={usageTable.td}>
        {stat.successRate.toFixed(stat.successRate >= 99.95 ? 0 : 1)}%
      </td>
      <td className={cn(usageTable.td, speed == null && usageTable.muted)}>
        {speed == null ? (
          "—"
        ) : (
          <>
            {estimatedSpeed != null && "≈"}
            {speed}
            <span className="ms-0.5 text-badge font-normal text-fg-3">
              tok/s
            </span>
          </>
        )}
      </td>
      <td className={cn(usageTable.td, firstToken == null && usageTable.muted)}>
        {estimatedFirstToken != null && "≈"}
        {firstToken ?? "—"}
      </td>
    </>
  );
}

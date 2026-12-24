import { useId, type ReactNode } from "react";
import type { TFunction } from "i18next";
import { RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "@/lib/utils";
import { HoverTip } from "@/components/ui/hover-tip";
import {
  ResetSlot,
  TONE_FILL,
  TONE_TEXT,
  TonedText,
  useNow,
} from "@/components/quota/QuotaLines";
import { useQuotaDisplay } from "@/components/quota/useQuotaDisplay";
import {
  QuotaBreakdownChevron,
  QuotaBreakdownRow,
} from "@/components/quota/QuotaBreakdown";
import {
  barPercent,
  countdownStr,
  formatRelativeTime,
  lineHint,
  tierLine,
  type QuotaDisplay,
  type QuotaLine,
} from "@/components/quota/quotaRules";
import {
  quotaFailureReason,
  quotaRows,
} from "@/components/SubscriptionQuotaFooter";
import type { SubscriptionQuota } from "@/types/subscription";
import { useCopilotQuota } from "@/lib/query/copilot";
import { useXaiOauthQuotaByAccountId } from "@/lib/query/subscription";
import { extractErrorMessage } from "@/utils/errorUtils";

export interface AccountQuotaRow {
  label: string;
  line: QuotaLine;
}

/** What the quota column draws: on success a bar per tier; on query failure "额度没查到" (quota not retrieved) + reason; null means show nothing */
export type AccountQuotaState =
  | { kind: "rows"; rows: AccountQuotaRow[] }
  | { kind: "failed"; reason: string }
  | { kind: "loading" }
  | null;

interface AccountQuotaColumnProps {
  /** Account name, composed into the refresh button's accessible name */
  login: string;
  state: AccountQuotaState;
  queriedAt?: number | null;
  loading: boolean;
  onRefresh: () => void;
}

/**
 * Quota on the right of an account row in the Auth center (v7 Auth artboard): a
 * 212-wide quota bar (the bar and numbers show remaining or used per settings,
 * normally --chart-1; below 20% switch to warning, switch to danger when used
 * up) + an 84-wide "x 分钟前 ↻" (x minutes ago ↻). Queried once when the page
 * opens, no polling; ↻ rechecks manually.
 */
export function AccountQuotaColumn({
  login,
  state,
  queriedAt,
  loading,
  onRefresh,
}: AccountQuotaColumnProps) {
  const { t } = useTranslation();
  const now = useNow(
    Boolean(queriedAt) ||
      (state?.kind === "rows" && state.rows.some(({ line }) => line.resetsAt)),
  );
  const agoId = useId();
  if (!state) return null;
  // If one tier has a reset time, leave the countdown slot after the value in
  // every row (aligning the rows) and widen the whole column
  const showReset =
    state.kind === "rows" &&
    state.rows.some(({ line }) => countdownStr(line.resetsAt, now));
  const resetCell = (line: QuotaLine) =>
    showReset ? (
      <ResetSlot countdown={countdownStr(line.resetsAt, now)} className="" />
    ) : null;

  const ago = queriedAt ? formatRelativeTime(queriedAt, now, t) : "";
  const agoText = loading
    ? t("authCenter.quota.updating", { defaultValue: "更新中…" })
    : ago;

  return (
    <>
      <div
        className={cn(
          "flex shrink-0 flex-col gap-0.5",
          showReset ? "w-[272px]" : "w-[212px]",
        )}
      >
        {state.kind === "rows" &&
          state.rows.map(({ label, line }) =>
            line.breakdown ? (
              <QuotaBreakdownRow
                key={line.key}
                line={line}
                breakdown={line.breakdown}
                className={ROW_CLASS}
              >
                <QuotaRowCells
                  label={label}
                  line={line}
                  trailing={<QuotaBreakdownChevron />}
                />
                {resetCell(line)}
              </QuotaBreakdownRow>
            ) : (
              <div
                key={line.key}
                title={lineHint(t, line, now)}
                className={ROW_CLASS}
              >
                <QuotaRowCells label={label} line={line} />
                {resetCell(line)}
              </div>
            ),
          )}
        {state.kind === "failed" && (
          <>
            <span className="h-[18px] text-caption font-medium text-danger-text">
              {t("quota.failed", { defaultValue: "额度没查到" })}
            </span>
            <span
              className="truncate text-caption text-fg-3"
              title={state.reason}
            >
              {state.reason}
            </span>
          </>
        )}
        {state.kind === "loading" && (
          <span className="text-caption text-fg-3">
            {t("authCenter.quota.loading", { defaultValue: "正在查询额度…" })}
          </span>
        )}
      </div>
      <div className="flex w-[84px] shrink-0 items-center justify-end gap-0.5 whitespace-nowrap text-caption text-fg-3">
        <span id={agoId} className="truncate">
          {agoText}
        </span>
        <HoverTip
          content={t("authCenter.quota.refresh", { defaultValue: "刷新额度" })}
        >
          <button
            type="button"
            aria-label={t("authCenter.quota.refreshAria", {
              defaultValue: "刷新 {{login}} 的额度",
              login,
            })}
            aria-disabled={loading}
            aria-describedby={loading ? agoId : undefined}
            onClick={() => {
              if (!loading) onRefresh();
            }}
            className="flex h-6 w-6 shrink-0 items-center justify-center rounded-control text-fg-2 transition-colors hover:bg-subtle hover:text-fg-1 aria-disabled:opacity-45 aria-disabled:hover:bg-transparent"
          >
            <RefreshCw
              className={cn(
                "h-[13px] w-[13px]",
                loading && "motion-safe:animate-spin",
              )}
              strokeWidth={1.5}
            />
          </button>
        </HoverTip>
      </div>
    </>
  );
}

const ROW_CLASS = "flex h-[18px] items-center gap-2 text-caption";

/** One row of quota: tier name + quota bar (or one line of explanation) + remaining */
function QuotaRowCells({
  label,
  line,
  trailing,
}: {
  label: string;
  line: QuotaLine;
  /** Small icon following the explanation text (used for clickable rows) */
  trailing?: ReactNode;
}) {
  const width = barPercent(line);
  const value = line.value ?? line.text;
  return (
    <>
      <span className="min-w-[52px] shrink-0 whitespace-nowrap text-fg-2">
        {label}
      </span>
      {line.caption ? (
        <span className="flex min-w-0 flex-1 items-center gap-0.5 text-fg-3">
          <span className="truncate">{line.caption}</span>
          {trailing}
        </span>
      ) : (
        <span
          role="meter"
          aria-label={`${label}: ${value}`}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(width)}
          className="relative h-1 min-w-0 flex-1 overflow-hidden rounded-full bg-chart-grid"
        >
          <span
            className={cn(
              "absolute inset-y-0 start-0 rounded-full",
              TONE_FILL[line.tone],
            )}
            style={{ width: `${width}%` }}
          />
        </span>
      )}
      {/* There is already a quota bar next to it, so values aren't colored when normal */}
      <span className="w-14 shrink-0 whitespace-nowrap text-end tabular-nums text-fg-1">
        <TonedText
          text={value}
          line={line}
          className={line.tone === "normal" ? "" : TONE_TEXT[line.tone]}
        />
      </span>
    </>
  );
}

/** SubscriptionQuota (subscription quota of ChatGPT / xAI accounts) → quota column state */
export function subscriptionQuotaState(
  t: TFunction,
  quota: SubscriptionQuota | undefined,
  loading: boolean,
  locale: string,
  display: QuotaDisplay = "left",
): AccountQuotaState {
  if (!quota) return loading ? { kind: "loading" } : null;
  // No credentials / credential parsing failed: show nothing, same as the
  // provider card
  if (
    quota.credentialStatus === "not_found" ||
    quota.credentialStatus === "parse_error"
  ) {
    return null;
  }
  if (!quota.success) {
    return {
      kind: "failed",
      reason: quotaFailureReason(t, quota),
    };
  }
  const rows = quotaRows(t, quota, locale, { display });
  return rows.length > 0 ? { kind: "rows", rows } : null;
}

/** Premium request quota of a GitHub Copilot account (copilot_get_usage_for_account) */
export function CopilotAccountQuota({
  accountId,
  login,
}: {
  accountId: string;
  login: string;
}) {
  const { t } = useTranslation();
  const display = useQuotaDisplay();
  const query = useCopilotQuota(accountId, { enabled: true, autoQuery: false });
  const { data: quota, isFetching: loading } = query;

  let state: AccountQuotaState;
  if (quota?.success) {
    const label = t("subscription.copilotPremium");
    state =
      quota.tiers.length > 0
        ? {
            kind: "rows",
            rows: quota.tiers.map((tier) => ({
              label,
              line: tierLine(t, tier, label, { display }),
            })),
          }
        : null;
  } else if (quota) {
    state = {
      kind: "failed",
      reason: quota.error || t("subscription.queryFailed"),
    };
  } else if (query.isError) {
    state = {
      kind: "failed",
      reason: extractErrorMessage(query.error) || t("subscription.queryFailed"),
    };
  } else {
    state = loading ? { kind: "loading" } : null;
  }

  return (
    <AccountQuotaColumn
      login={login}
      state={state}
      queriedAt={quota?.queriedAt ?? null}
      loading={loading}
      onRefresh={() => void query.refetch()}
    />
  );
}

/** Subscription quota of an xAI account (get_xai_oauth_quota(accountId)) */
export function XaiAccountQuota({
  accountId,
  login,
}: {
  accountId: string;
  login: string;
}) {
  const { t, i18n } = useTranslation();
  const display = useQuotaDisplay();
  const {
    data: quota,
    isFetching: loading,
    refetch,
  } = useXaiOauthQuotaByAccountId(accountId, {
    enabled: true,
    autoQuery: false,
  });
  return (
    <AccountQuotaColumn
      login={login}
      state={subscriptionQuotaState(t, quota, loading, i18n.language, display)}
      queriedAt={quota?.queriedAt ?? null}
      loading={loading}
      onRefresh={() => void refetch()}
    />
  );
}

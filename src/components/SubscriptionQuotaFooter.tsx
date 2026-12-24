import React from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import type { AppId } from "@/lib/api";
import { useSubscriptionQuota } from "@/lib/query/subscription";
import type { QuotaTier, SubscriptionQuota } from "@/types/subscription";
import { QuotaBars, QuotaLines } from "@/components/quota/QuotaLines";
import { useQuotaDisplay } from "@/components/quota/useQuotaDisplay";
import {
  creditsBreakdownItem,
  creditsLine,
  failedLines,
  resetCreditsLine,
  tierLine,
  type QuotaDisplay,
  type QuotaLine,
} from "@/components/quota/quotaRules";

export { countdownStr } from "@/components/quota/quotaRules";

interface SubscriptionQuotaFooterProps {
  appId: AppId;
  inline?: boolean;
  isCurrent?: boolean;
  autoQueryInterval?: number;
}

interface SubscriptionQuotaViewProps {
  quota: SubscriptionQuota | undefined;
  loading: boolean;
  /** Pass refetch as is: the quota column relies on the result it returns to judge whether a click to re-query succeeded */
  refetch: () => unknown;
  /** Used for the {tool} interpolation of `subscription.expiredHint`; decoupled from the hook's appId */
  appIdForExpiredHint: string;
  inline?: boolean;
  /** Write remaining or used per tier; passed in by the outer layer according to settings, not read here (see useQuotaDisplay) */
  display?: QuotaDisplay;
}

/** Display mapping of known tier names (shared by official subscriptions + Token Plan) */
export const TIER_I18N_KEYS: Record<string, string> = {
  five_hour: "subscription.fiveHour",
  seven_day: "subscription.sevenDay",
  seven_day_fable: "subscription.sevenDayFable",
  seven_day_opus: "subscription.sevenDayOpus",
  seven_day_sonnet: "subscription.sevenDaySonnet",
  // The secondary window of the Codex free plan is 30 days (7 days for paid
  // plans)
  "30_day": "subscription.thirtyDay",
  // Gemini model categories
  gemini_pro: "subscription.geminiPro",
  gemini_flash: "subscription.geminiFlash",
  gemini_flash_lite: "subscription.geminiFlashLite",
  // Token Plan (five_hour is already in the official mapping above)
  weekly_limit: "subscription.sevenDay",
  // Monthly window of Volcengine Ark Agent Plan / Coding Plan
  monthly: "subscription.monthly",
  // Fallback window for Grok credit quota (classified as weekly_limit/monthly
  // when the reset distance is recognizable)
  credits: "subscription.credits",
  // GitHub Copilot
  premium: "subscription.copilotPremium",
};

/** Tiers not shown on the card (still listed when expanded) */
const HIDDEN_INLINE_TIERS = new Set(["seven_day_sonnet"]);

export function tierLabel(t: TFunction, name: string): string {
  return TIER_I18N_KEYS[name] ? t(TIER_I18N_KEYS[name]) : name;
}

/** Short tier names in the card's combined line (`subscription.short.*`, abbreviations for English and Japanese) */
export function tierShortLabel(t: TFunction, name: string): string {
  const key = TIER_I18N_KEYS[name];
  return key ? t(key.replace("subscription.", "subscription.short.")) : name;
}

/** Known tiers → quota rows */
export function tierLines(
  t: TFunction,
  tiers: QuotaTier[],
  {
    inline = false,
    display = "left",
  }: { inline?: boolean; display?: QuotaDisplay } = {},
): { label: string; line: QuotaLine }[] {
  return tiers
    .filter((tier) => tier.name in TIER_I18N_KEYS)
    .filter((tier) => !inline || !HIDDEN_INLINE_TIERS.has(tier.name))
    .map((tier) => {
      const label = tierLabel(t, tier.name);
      return {
        label,
        line: tierLine(t, tier, label, {
          short: tierShortLabel(t, tier.name),
          display,
        }),
      };
    });
}

/**
 * The rows to draw for a successfully queried subscription quota: each tier,
 * plus the stored reset count and Credits balance (only ChatGPT subscriptions
 * have them).
 * Credits are only deducted after the quota is used up, so normally they take
 * no space on the card (visible by opening the reset count); they appear once
 * some tier is used up, ordered before the reset count:
 * when the card's combined line can't fit, segments are picked by remaining,
 * and neither of these two has a ratio, so whichever comes first is kept (see
 * pickLines)
 */
export function quotaRows(
  t: TFunction,
  quota: SubscriptionQuota,
  locale: string,
  {
    inline = false,
    display = "left",
  }: { inline?: boolean; display?: QuotaDisplay } = {},
): { label: string; line: QuotaLine }[] {
  const rows = tierLines(t, quota.tiers || [], { inline, display });
  // When there is no tier at all the whole quota block is hidden, and the reset
  // count and balance don't appear on their own either
  if (rows.length === 0) return rows;
  const balance = creditsLine(t, quota.creditsBalance, { locale });
  // Opening the reset count on the card also shows the balance (when expanded
  // the balance has its own row, so it isn't repeated)
  const resets = resetCreditsLine(t, quota.resetCredits, {
    locale,
    footer: inline && balance ? [creditsBreakdownItem(t, balance)] : undefined,
  });
  const credits =
    inline && !rows.some((row) => row.line.left <= 0) ? null : balance;
  const resetsRow = resets && {
    label: t("quota.resetCredits.label"),
    line: resets,
  };
  const creditsRow = credits && {
    label: t("quota.credits.label"),
    line: credits,
  };
  const extras = inline ? [creditsRow, resetsRow] : [resetsRow, creditsRow];
  return [
    ...rows,
    ...extras.filter((row): row is NonNullable<typeof row> => Boolean(row)),
  ];
}

/** Reason the quota couldn't be obtained: login expired / token pending refresh get fixed text, the rest show the error given by the backend */
export function quotaFailureReason(
  t: TFunction,
  quota: SubscriptionQuota,
): string {
  if (quota.credentialStatus === "expired") {
    return t("quota.reason.loginExpired");
  }
  if (quota.credentialStatus === "refresh_pending") {
    return t("quota.reason.tokenRefreshPending");
  }
  return quota.error || t("subscription.queryFailed");
}

/**
 * Pure display component: renders the states of SubscriptionQuota (not_found /
 * parse_error not shown; login expired / token pending refresh / query failure
 * write "额度没查到" (quota not obtained) + reason; success writes remaining or used
 * per tier), supporting both card (inline) and expanded layouts.
 *
 * The data source is injected by the caller's hook, so different quota backends
 * can reuse the same rendering logic:
 * - `SubscriptionQuotaFooter` (CLI credential path, by appId)
 * - `CodexOauthQuotaFooter` (cc-switch managed OAuth path, by ChatGPT account)
 */
export const SubscriptionQuotaView: React.FC<SubscriptionQuotaViewProps> = ({
  quota,
  loading,
  refetch,
  appIdForExpiredHint,
  inline = false,
  display = "left",
}) => {
  const { t, i18n } = useTranslation();

  // No credentials / credential parse error → not shown (silent)
  if (!quota || quota.credentialStatus === "not_found") return null;
  if (quota.credentialStatus === "parse_error") return null;

  if (!quota.success) {
    // Login expired and token pending refresh can both be solved by running the
    // CLI once, so give the same hint when expanded
    const expired =
      quota.credentialStatus === "expired" ||
      quota.credentialStatus === "refresh_pending";
    const reason = quotaFailureReason(t, quota);
    const lines = failedLines(t, reason);
    if (inline) {
      return (
        <QuotaLines
          lines={lines}
          queriedAt={quota.queriedAt}
          loading={loading}
          onRefresh={refetch}
        />
      );
    }
    return (
      <QuotaBars
        className="mt-3"
        title={t("subscription.title")}
        rows={[]}
        loading={loading}
        onRefresh={refetch}
        footer={
          <p className="text-caption">
            <span className="font-medium text-danger-text">
              {t("quota.failed")}
            </span>{" "}
            <span className="text-fg-3">
              {expired
                ? t("subscription.expiredHint", { tool: appIdForExpiredHint })
                : reason}
            </span>
          </p>
        }
      />
    );
  }

  const rows = quotaRows(t, quota, i18n.language, { inline, display });
  if (rows.length === 0) return null;

  if (inline) {
    return (
      <QuotaLines
        lines={rows.map((row) => row.line)}
        queriedAt={quota.queriedAt}
        loading={loading}
        onRefresh={refetch}
      />
    );
  }

  const extra = quota.extraUsage;
  return (
    <QuotaBars
      className="mt-3"
      title={t("subscription.title", { defaultValue: "Subscription Quota" })}
      rows={rows}
      queriedAt={quota.queriedAt}
      loading={loading}
      onRefresh={refetch}
      footer={
        extra?.isEnabled ? (
          <div className="mt-2 border-t border-border pt-2 text-caption text-fg-2">
            <span className="font-medium">
              {t("subscription.extraUsage")}:{" "}
            </span>
            <span className="tabular-nums">
              {extra.currency === "USD" ? "$" : ""}
              {(extra.usedCredits ?? 0).toFixed(2)}
              {extra.monthlyLimit != null && (
                <>
                  {" "}
                  / {extra.currency === "USD" ? "$" : ""}
                  {extra.monthlyLimit.toFixed(2)}
                </>
              )}
            </span>
          </div>
        ) : null
      }
    />
  );
};

/**
 * Thin wrapper for the CLI credential path: fetches its own data via
 * useSubscriptionQuota(appId) and forwards it to SubscriptionQuotaView.
 */
const SubscriptionQuotaFooter: React.FC<SubscriptionQuotaFooterProps> = ({
  appId,
  inline = false,
  isCurrent = false,
  autoQueryInterval = 5,
}) => {
  const display = useQuotaDisplay();
  const {
    data: quota,
    isFetching: loading,
    refetch,
  } = useSubscriptionQuota(
    appId,
    isCurrent,
    isCurrent && autoQueryInterval > 0,
    autoQueryInterval,
  );

  if (!isCurrent) return null;

  return (
    <SubscriptionQuotaView
      quota={quota}
      loading={loading}
      refetch={refetch}
      // {tool} in expiredHint is the CLI command name: Grok's command is `grok`
      // rather than the appId
      appIdForExpiredHint={appId === "grokbuild" ? "grok" : appId}
      inline={inline}
      display={display}
    />
  );
};

export default SubscriptionQuotaFooter;

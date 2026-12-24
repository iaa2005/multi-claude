import React from "react";
import { useTranslation } from "react-i18next";
import { useCodexOauthQuotaByAccountId } from "@/lib/query/subscription";
import {
  AccountQuotaColumn,
  subscriptionQuotaState,
} from "@/components/settings/auth/AccountQuota";
import { useQuotaDisplay } from "@/components/quota/useQuotaDisplay";

interface CodexOauthAccountQuotaProps {
  /** ChatGPT account ID managed by cc-switch itself */
  accountId: string;
  /** Account name, spliced into the accessible name of the refresh button */
  login?: string;
}

/**
 * Quota of a single ChatGPT (Codex OAuth) account in the auth center: a quota
 * bar on the right of the account row + "x minutes ago ↻".
 *
 * Looks up the subscription quota of the OAuth token managed by cc-switch by
 * accountId (shared cache with the provider card bound to the same account);
 * queried once when the page opens, no polling; click ↻ to query again
 * manually.
 */
const CodexOauthAccountQuota: React.FC<CodexOauthAccountQuotaProps> = ({
  accountId,
  login = "",
}) => {
  const { t, i18n } = useTranslation();
  const display = useQuotaDisplay();
  const {
    data: quota,
    isFetching: loading,
    refetch,
  } = useCodexOauthQuotaByAccountId(accountId, {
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
};

export default CodexOauthAccountQuota;

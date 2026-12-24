import React from "react";
import type { ProviderMeta } from "@/types";
import { useXaiOauthQuota } from "@/lib/query/subscription";
import { SubscriptionQuotaView } from "@/components/SubscriptionQuotaFooter";
import { useQuotaDisplay } from "@/components/quota/useQuotaDisplay";

interface XaiOauthQuotaFooterProps {
  meta?: ProviderMeta;
  inline?: boolean;
  /** Whether it is the currently active provider */
  isCurrent?: boolean;
}

/**
 * xAI OAuth (SuperGrok reverse proxy) subscription quota footer
 *
 * Reuses all the rendering logic of SubscriptionQuotaView (5 states ×
 * inline/expanded).
 * The data source is the xAI OAuth token managed by cc-switch; it queries the
 * same grok.com billing endpoint as the Grok Build section's path reading Grok
 * CLI credentials, and shows the same subscription quota.
 */
const XaiOauthQuotaFooter: React.FC<XaiOauthQuotaFooterProps> = ({
  meta,
  inline = false,
  isCurrent = false,
}) => {
  const display = useQuotaDisplay();
  const {
    data: quota,
    isFetching: loading,
    refetch,
  } = useXaiOauthQuota(meta, { enabled: true, autoQuery: isCurrent });

  return (
    <SubscriptionQuotaView
      quota={quota}
      loading={loading}
      refetch={refetch}
      appIdForExpiredHint="xai_oauth"
      inline={inline}
      display={display}
    />
  );
};

export default XaiOauthQuotaFooter;

import { useState } from "react";
import { RotateCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Notice } from "@/components/ui/notice";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import {
  useAcknowledgeCodexStaleClients,
  useRestartCodexAppServerDaemon,
} from "@/lib/query/proxy";
import type { CodexStaleClients } from "@/types/proxy";

interface CodexStaleClientsNoticeProps {
  staleClients: CodexStaleClients;
  onDismiss?: () => void;
}

/**
 * Codex clients may cache an old account or model list (the model catalog is
 * read only at startup, and it changes after switching account or between
 * direct, routing and aggregation modes). The daemon connected by the command
 * line can be restarted with one click after confirmation; the desktop app and
 * editor extensions only ask the user to quit completely and reopen. The
 * restart interrupts tasks running in the daemon, and the confirmation dialog
 * stays open during execution. When desktop app and editor extension processes
 * cannot be seen (Windows), we can only say "may", and when the notice is
 * closed the backend records the current state, not warning again for the same
 * one.
 */
export function CodexStaleClientsNotice({
  staleClients,
  onDismiss,
}: CodexStaleClientsNoticeProps) {
  const { t } = useTranslation();
  const [confirming, setConfirming] = useState(false);
  const restart = useRestartCodexAppServerDaemon();
  const acknowledge = useAcknowledgeCodexStaleClients();
  const dismiss = () => {
    if (staleClients.unverified) acknowledge.mutate();
    onDismiss?.();
  };

  return (
    <>
      <Notice
        tone="warning"
        title={t(
          staleClients.unverified
            ? "proxy.stackMode.codexStale.unverifiedTitle"
            : staleClients.auth
              ? "proxy.stackMode.codexStale.authTitle"
              : "proxy.stackMode.codexStale.title",
        )}
        onDismiss={onDismiss || staleClients.unverified ? dismiss : undefined}
        dismissLabel={t("common.close")}
        actions={
          staleClients.daemon ? (
            <Button
              variant="neutral"
              size="compact"
              disabled={restart.isPending}
              onClick={() => setConfirming(true)}
            >
              <RotateCw
                className={`h-3.5 w-3.5 ${restart.isPending ? "animate-spin" : ""}`}
              />
              {t("proxy.stackMode.codexStale.restart")}
            </Button>
          ) : undefined
        }
      >
        {staleClients.daemon && (
          <span className="block">
            {t("proxy.stackMode.codexStale.daemon")}
          </span>
        )}
        {staleClients.others && (
          <span className="block">
            {t("proxy.stackMode.codexStale.others")}
          </span>
        )}
        {staleClients.unverified && (
          <span className="block">
            {t("proxy.stackMode.codexStale.unverifiedHint")}
          </span>
        )}
      </Notice>
      <ConfirmDialog
        isOpen={confirming}
        title={t("proxy.stackMode.codexStale.confirmTitle")}
        message={t("proxy.stackMode.codexStale.confirmMessage")}
        confirmText={t("proxy.stackMode.codexStale.confirm")}
        pending={restart.isPending}
        onConfirm={() =>
          restart.mutate(undefined, {
            onSettled: () => setConfirming(false),
          })
        }
        onCancel={() => setConfirming(false)}
      />
    </>
  );
}

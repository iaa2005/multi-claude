import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "@/lib/toast";
import type { SettingsFormState } from "@/hooks/useSettings";
import { SettingsSwitchRow } from "@/components/settings/SettingsLayout";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { settingsApi } from "@/lib/api";
import { formatBytes } from "@/components/settings/BackupStorageSection";

interface CodexAuthSettingsProps {
  settings: SettingsFormState;
  /** Returning false (or resolving to false) means the save failed; any other return value counts as success */
  onChange: (
    updates: Partial<SettingsFormState>,
  ) => void | boolean | Promise<void | boolean>;
  /** The saved Codex config directory override (not the draft in the input box): when it changes, reread the session compression state */
  codexConfigDir?: string;
}

export function CodexAuthSettings({
  settings,
  onChange,
  codexConfigDir,
}: CodexAuthSettingsProps) {
  const { t } = useTranslation();
  const [showEnableConfirm, setShowEnableConfirm] = useState(false);
  const [showDisableConfirm, setShowDisableConfirm] = useState(false);
  const [hasUnifyBackup, setHasUnifyBackup] = useState(false);
  const classicSubagents = settings.codexStackClassicSubagents ?? false;
  // When config.toml forces the new tools with [features] multi_agent_v2, the
  // switch has no effect
  const [forcesMultiAgentV2, setForcesMultiAgentV2] = useState(false);
  // The session compression switch follows config.toml and doesn't go through
  // the settings form's auto save
  const [sessionCompression, setSessionCompression] = useState(false);
  const [sessionCompressionSaving, setSessionCompressionSaving] =
    useState(false);
  const [sessionsBytes, setSessionsBytes] = useState<number | null>(null);

  // The backend reads and writes config.toml in the saved directory, so after
  // saving a new directory on the same page it must be reread
  useEffect(() => {
    let cancelled = false;
    setSessionsBytes(null);
    void settingsApi
      .getCodexSessionCompression()
      .catch(() => false)
      .then((enabled) => {
        if (!cancelled) setSessionCompression(enabled);
      });
    void settingsApi
      .getCodexSessionsDiskUsage()
      .catch(() => null)
      .then((bytes) => {
        if (!cancelled) setSessionsBytes(bytes);
      });
    return () => {
      cancelled = true;
    };
  }, [codexConfigDir]);

  const handleSessionCompressionChange = async (checked: boolean) => {
    setSessionCompressionSaving(true);
    try {
      setSessionCompression(
        await settingsApi.setCodexSessionCompression(checked),
      );
    } catch (error) {
      console.error("Failed to toggle codex session compression:", error);
      toast.error(t("settings.codexSessionCompressionFailed"));
    } finally {
      setSessionCompressionSaving(false);
    }
  };

  useEffect(() => {
    if (!classicSubagents) {
      setForcesMultiAgentV2(false);
      return;
    }
    let cancelled = false;
    void settingsApi
      .codexForcesMultiAgentV2()
      .catch(() => false)
      .then((forced) => {
        if (!cancelled) setForcesMultiAgentV2(forced);
      });
    return () => {
      cancelled = true;
    };
  }, [classicSubagents]);

  const handleUnifyHistoryChange = (checked: boolean) => {
    if (checked) {
      setShowEnableConfirm(true);
      return;
    }
    // First probe whether there is a migration backup, to decide whether the
    // turn-off dialog offers the "恢复备份" (Restore backup) checkbox
    void settingsApi
      .hasCodexUnifyHistoryBackup()
      .catch(() => false)
      .then((hasBackup) => {
        setHasUnifyBackup(hasBackup);
        setShowDisableConfirm(true);
      });
  };

  const handleEnableConfirm = (migrateExisting: boolean) => {
    setShowEnableConfirm(false);
    void onChange({
      unifyCodexSessionHistory: true,
      unifyCodexMigrateExisting: migrateExisting,
    });
  };

  // Backup probing may lag behind a migration running in the background
  // (ticking migrate in and turning off right away, before the backup is
  // produced). As long as "迁入既有会话" (Migrate existing sessions) was ticked this
  // round, a restore entry must be offered; whether there actually is a ledger
  // is decided by the skippedReason of the backend restore.
  const showRestoreOption =
    hasUnifyBackup || (settings.unifyCodexMigrateExisting ?? false);

  const handleDisableConfirm = async (restoreBackup: boolean) => {
    setShowDisableConfirm(false);
    const saved = await onChange({
      unifyCodexSessionHistory: false,
      unifyCodexMigrateExisting: false,
    });
    // Never restore when saving the turn-off fails: otherwise the switch stays
    // on (live still routes unified) while the migrated sessions are flipped
    // back to the openai bucket, splitting history in two.
    if (saved === false) return;
    // No longer short-circuit on the probe result: the restore command queues
    // on the migration lock and gets the complete ledger after the migration is
    // written to disk; when there really is no ledger, skippedReason says so.
    if (!restoreBackup) return;
    try {
      const result = await settingsApi.restoreCodexUnifiedHistory();
      if (result.skippedReason) {
        // unify_toggle_on: the switch was turned back on while the restore was
        // queued, and the backend refuses to restore
        toast.info(
          result.skippedReason === "unify_toggle_on"
            ? t("settings.unifyCodexHistoryRestoreSkippedToggleOn")
            : t("settings.unifyCodexHistoryRestoreNothing"),
        );
        return;
      }
      toast.success(
        t("settings.unifyCodexHistoryRestoreCompleted", {
          files: result.restoredJsonlFiles,
          rows: result.restoredStateRows,
        }),
      );
    } catch (error) {
      console.error("Failed to restore codex unified history:", error);
      toast.error(t("settings.unifyCodexHistoryRestoreFailed"));
    }
  };

  // The four rows in the Settings → App config → Codex card
  return (
    <>
      <SettingsSwitchRow
        label={t("settings.preserveCodexOfficialAuthOnSwitch")}
        help={{
          title: t("settings.preserveCodexOfficialAuthOnSwitch"),
          body: t("settings.preserveCodexOfficialAuthOnSwitchDescription"),
        }}
        checked={settings.preserveCodexOfficialAuthOnSwitch ?? false}
        onCheckedChange={(value) =>
          onChange({ preserveCodexOfficialAuthOnSwitch: value })
        }
      />

      <SettingsSwitchRow
        label={t("settings.unifyCodexSessionHistory")}
        help={{
          title: t("settings.unifyCodexSessionHistory"),
          body: t("settings.unifyCodexSessionHistoryDescription"),
        }}
        checked={settings.unifyCodexSessionHistory ?? false}
        onCheckedChange={handleUnifyHistoryChange}
      />

      <SettingsSwitchRow
        label={t("settings.codexStackClassicSubagents")}
        help={{
          title: t("settings.codexStackClassicSubagents"),
          body: t("settings.codexStackClassicSubagentsDescription"),
        }}
        description={
          forcesMultiAgentV2 ? (
            <span className="text-warning-text">
              {t("settings.codexStackClassicSubagentsForcedV2")}
            </span>
          ) : undefined
        }
        checked={classicSubagents}
        onCheckedChange={(value) =>
          onChange({ codexStackClassicSubagents: value })
        }
      />

      <SettingsSwitchRow
        label={t("settings.codexSessionCompression")}
        help={{
          title: t("settings.codexSessionCompression"),
          body: t("settings.codexSessionCompressionDescription"),
        }}
        description={
          sessionsBytes === null
            ? undefined
            : t("settings.codexSessionCompressionUsage", {
                size: formatBytes(sessionsBytes),
              })
        }
        checked={sessionCompression}
        disabled={sessionCompressionSaving}
        onCheckedChange={(value) => void handleSessionCompressionChange(value)}
      />

      <ConfirmDialog
        isOpen={showEnableConfirm}
        title={t("confirm.unifyCodexHistory.title")}
        message={t("confirm.unifyCodexHistory.message")}
        checkboxLabel={t("confirm.unifyCodexHistory.migrateExisting")}
        confirmText={t("confirm.unifyCodexHistory.confirm")}
        variant="info"
        onConfirm={handleEnableConfirm}
        onCancel={() => setShowEnableConfirm(false)}
      />

      <ConfirmDialog
        isOpen={showDisableConfirm}
        title={t("confirm.unifyCodexHistoryOff.title")}
        message={t("confirm.unifyCodexHistoryOff.message")}
        checkboxLabel={
          showRestoreOption
            ? t("confirm.unifyCodexHistoryOff.restoreBackup")
            : undefined
        }
        checkboxDefaultChecked
        confirmText={t("confirm.unifyCodexHistoryOff.confirm")}
        variant="info"
        onConfirm={(restoreBackup) => void handleDisableConfirm(restoreBackup)}
        onCancel={() => setShowDisableConfirm(false)}
      />
    </>
  );
}

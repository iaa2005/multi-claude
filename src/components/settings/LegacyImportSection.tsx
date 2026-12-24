import { useTranslation } from "react-i18next";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Loader2 } from "lucide-react";
import { toast } from "@/lib/toast";
import { Button } from "@/components/ui/button";
import { legacyImportApi, type LegacyImportReport } from "@/lib/api/settings";
import { extractErrorMessage } from "@/utils/errorUtils";
import { SettingsBlock, SettingsCard, SettingsRow } from "./SettingsLayout";

const PREVIEW_KEY = ["legacy-import-preview"];

function counts(report: LegacyImportReport) {
  return {
    providers: report.providers,
    logs: report.requestLogs,
    rollups: report.rollups,
    other: report.otherRows,
    skills: report.skillFolders,
    backups: report.backups,
  };
}

function pendingTotal(report: LegacyImportReport) {
  return Object.values(counts(report)).reduce((sum, n) => sum + n, 0);
}

/**
 * Fill in the data this app lacks from the official CC Switch's ~/.cc-switch:
 * add only, never modify, and back up the database before importing. The whole
 * block isn't shown on machines without ~/.cc-switch.
 */
export function LegacyImportSection() {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const { data: preview } = useQuery({
    queryKey: PREVIEW_KEY,
    queryFn: () => legacyImportApi.preview(),
  });

  const importMutation = useMutation({
    mutationFn: () => legacyImportApi.apply(),
    onSuccess: async (report) => {
      toast.success(t("settings.data.legacy.done", counts(report)));
      // Providers, usage, prompts, MCP and skills may all have changed
      await queryClient.invalidateQueries();
    },
    onError: (error) => {
      toast.error(
        t("settings.data.legacy.failed", {
          detail: extractErrorMessage(error) || t("common.unknown"),
        }),
      );
    },
  });

  if (!preview?.found) return null;
  const pending = pendingTotal(preview);

  return (
    <SettingsBlock
      title={t("settings.data.legacy.title")}
      help={{
        title: t("settings.data.legacy.title"),
        body: t("settings.data.legacy.description", { path: preview.path }),
      }}
    >
      <SettingsCard>
        <SettingsRow
          label={preview.path}
          description={
            pending > 0
              ? t("settings.data.legacy.pending", counts(preview))
              : t("settings.data.legacy.upToDate")
          }
          control={
            <Button
              variant="solid"
              size="compact"
              disabled={pending === 0 || importMutation.isPending}
              onClick={() => importMutation.mutate()}
            >
              {importMutation.isPending && (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              )}
              {importMutation.isPending
                ? t("settings.data.legacy.importing")
                : t("settings.data.legacy.import")}
            </Button>
          }
        />
      </SettingsCard>
    </SettingsBlock>
  );
}

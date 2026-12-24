import { Download, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import type { AppId } from "@/lib/api/types";

interface ProviderEmptyStateProps {
  appId: AppId;
  onCreate?: () => void;
  onImport?: () => void;
}

/**
 * Provider page empty state (v7 PANELS_BRIEF empty state rule): centered in the
 * list area, title 15/600 + a 13px --text-2 paragraph + buttons. The header
 * already has a solid "添加供应商" (Add provider), so these are all outlined.
 */
export function ProviderEmptyState({
  appId,
  onCreate,
  onImport,
}: ProviderEmptyStateProps) {
  const { t } = useTranslation();
  // The "current provider" of Pi / MiniMax Code may be a built-in account
  // managed by the native app (not in the manageable live nodes), with nothing
  // to import, and the list offers no import button either, so the generic
  // "please click to import the current config" text cannot be reused.
  const emptyCopyNs = appId === "pi" || appId === "mcode" ? appId : null;
  const showKeyFieldsHint =
    appId === "claude" ||
    appId === "codex" ||
    appId === "gemini" ||
    appId === "grokbuild";

  return (
    <div className="flex flex-col items-center justify-center px-6 py-16 text-center">
      <h2 className="text-section text-fg-1">
        {emptyCopyNs
          ? t(`${emptyCopyNs}.empty.title`)
          : t("provider.noProviders")}
      </h2>
      <p className="mt-2 max-w-lg text-body text-fg-2">
        {emptyCopyNs
          ? t(`${emptyCopyNs}.empty.description`)
          : t("provider.noProvidersDescription")}
      </p>
      {(onImport || onCreate) && (
        <div className="mt-5 flex flex-wrap items-center justify-center gap-2">
          {onImport && (
            <Button variant="neutral" size="regular" onClick={onImport}>
              <Download className="h-4 w-4" />
              {appId === "claude-desktop"
                ? t("provider.importFromClaude")
                : t("provider.importCurrent")}
            </Button>
          )}
          {onCreate && (
            <Button variant="neutral" size="regular" onClick={onCreate}>
              <Plus className="h-4 w-4" />
              {t("provider.addProvider")}
            </Button>
          )}
        </div>
      )}
      {showKeyFieldsHint && (
        <p className="mt-4 max-w-lg text-caption text-fg-3">
          {t("provider.noProvidersDescriptionKeyFields")}
        </p>
      )}
    </div>
  );
}

import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { getVersion } from "@tauri-apps/api/app";
import { Sparkles } from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { APP_IDS } from "@/config/appConfig";
import { providersApi, settingsApi } from "@/lib/api";
import { useSettingsQuery } from "@/lib/query";
import { markSeen } from "@/lib/whatsNew";
import type { Settings } from "@/types";

import { releaseUrl } from "@/config/project";

/** Any app's database already has providers (stop once one is found) */
async function hasAnyProvider(): Promise<boolean> {
  for (const app of APP_IDS) {
    try {
      const providers = await providersApi.getAll(app);
      if (Object.keys(providers).length > 0) return true;
    } catch {
      // A read failure of one app doesn't affect the others
    }
  }
  return false;
}

/**
 * Whether the "界面改版了" (The interface has been redesigned) dialog will appear
 * this time: true yes, false no, undefined still checking providers.
 * - The first-launch welcome dialog must already have been confirmed. On a
 *   fresh install the backend first imports the current config and then seeds
 *   the official providers, so "are there providers" alone can't tell new users
 *   from old; when a new user clicks "我知道了" (Got it) on the welcome dialog,
 *   this field is written true along with it, and they won't see this again.
 * - The database already has providers (any app).
 * The update summary dialog also reads it and queues after this dialog.
 */
export function useNewLayoutNoticePending(
  settings: Settings | undefined,
): boolean | undefined {
  const eligible =
    settings != null &&
    settings.firstRunNoticeConfirmed === true &&
    settings.newLayoutNoticeConfirmed !== true;

  const { data: hasProviders } = useQuery({
    queryKey: ["new-layout-notice", "has-providers"],
    queryFn: hasAnyProvider,
    enabled: eligible,
    staleTime: Infinity,
  });

  return eligible ? hasProviders : false;
}

/**
 * One-time "界面改版了" (The interface has been redesigned) dialog: shown only to
 * old users who upgraded, writing newLayoutNoticeConfirmed after confirmation.
 * The dialog covers the page and takes no layout space, so appearing a bit late
 * doesn't push the content area.
 */
export function NewLayoutDialog() {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const { data: settings } = useSettingsQuery();
  // Close on click first, without waiting for the save to return
  const [closed, setClosed] = useState(false);
  const pending = useNewLayoutNoticePending(settings);

  const isOpen = !closed && pending === true;

  const handleAcknowledge = async () => {
    setClosed(true);
    if (!settings) return;
    try {
      const { webdavSync: _, ...rest } = settings;
      // Also mark the update summary as seen, so a second dialog doesn't
      // follow. Users who see this upgraded from 3.x, had no record before, and
      // the summary would only show the current version anyway; its few items
      // are changes relative to the previous 4.x preview and are less useful to
      // them than this dialog and "查看更新说明" (View release notes) (the stable
      // release page has the full 4.0 notes).
      const version = await getVersion().catch(() => undefined);
      await settingsApi.save({
        ...rest,
        newLayoutNoticeConfirmed: true,
        whatsNewSeenVersion: markSeen(settings.whatsNewSeenVersion, version),
      });
      await queryClient.invalidateQueries({ queryKey: ["settings"] });
    } catch (error) {
      console.error("Failed to save newLayoutNoticeConfirmed:", error);
    }
  };

  const handleViewReleaseNotes = async () => {
    try {
      const version = await getVersion();
      await settingsApi.openExternal(releaseUrl(version));
    } catch (error) {
      console.error("Failed to open release notes:", error);
    }
    await handleAcknowledge();
  };

  return (
    <Dialog
      open={isOpen}
      onOpenChange={(open) => {
        if (!open) void handleAcknowledge();
      }}
    >
      <DialogContent className="max-w-md" zIndex="top">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Sparkles className="h-5 w-5 text-fg-1" />
            {t("newLayoutNotice.title")}
          </DialogTitle>
        </DialogHeader>
        <div className="px-6 py-5">
          <DialogDescription className="whitespace-pre-line leading-relaxed">
            {t("newLayoutNotice.body")}
          </DialogDescription>
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={handleViewReleaseNotes}>
            {t("newLayoutNotice.viewReleaseNotes")}
          </Button>
          <Button onClick={handleAcknowledge}>
            {t("newLayoutNotice.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { AppId } from "@/lib/api/types";
import { APP_IDS } from "@/config/appConfig";
import { SETTINGS_SECTIONS, type SettingsSection } from "@/lib/navigation";

/** The place the tray sends the main UI to (backend `tray::TrayNavigation`). */
export interface TrayNavigation {
  app?: AppId;
  section?: SettingsSection;
  /** `needsRoute`: show the "需要路由" (routing required) dialog; `add`: start adding a provider */
  intent?: "needsRoute" | "add";
  providerId?: string;
}

interface RawTrayNavigation {
  app?: string;
  section?: string;
  intent?: string;
  providerId?: string;
}

export function parseTrayNavigation(
  raw: RawTrayNavigation | null | undefined,
): TrayNavigation | null {
  if (!raw) return null;
  const section = SETTINGS_SECTIONS.find((s) => s === raw.section);
  if (section) return { section };
  const app = APP_IDS.find((id) => id === raw.app);
  if (!app) return null;
  const intent =
    raw.intent === "needsRoute" || raw.intent === "add"
      ? raw.intent
      : undefined;
  if (intent === "needsRoute" && !raw.providerId) return { app };
  return { app, intent, providerId: raw.providerId };
}

/**
 * Clicking "打开 X 页面" (Open page X), "（需要路由）…" (routing required), "添加供应商…" (Add
 * provider) or the problem section in the tray: the backend opens the main
 * window first, leaves a navigation and then emits `tray-navigate`. In
 * lightweight mode the window is newly created and the event may come before
 * the listener, so it is also fetched once on mount.
 */
export function useTrayNavigation(
  onNavigate: (navigation: TrayNavigation) => void,
): void {
  const handlerRef = useRef(onNavigate);
  handlerRef.current = onNavigate;

  useEffect(() => {
    let disposed = false;
    let unlisten: UnlistenFn | undefined;

    const take = async () => {
      try {
        const raw = await invoke<RawTrayNavigation | null>(
          "take_tray_navigation",
        );
        const navigation = parseTrayNavigation(raw);
        if (navigation && !disposed) handlerRef.current(navigation);
      } catch (error) {
        console.error("Failed to take tray navigation", error);
      }
    };

    void (async () => {
      try {
        const off = await listen("tray-navigate", () => void take());
        if (disposed) {
          off();
          return;
        }
        unlisten = off;
      } catch (error) {
        console.error("Failed to subscribe tray-navigate event", error);
      }
      await take();
    })();

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);
}

/**
 * The main UI is showing an app's provider page: tell the tray that this app's
 * problem row has been handled (spec: "打开过对应页面", has opened the corresponding
 * page).
 * Reported once each when switching to this page and when the window regains
 * focus; `app` being null means this is not an app page.
 */
export function useTrayAppPageSeen(app: AppId | null): void {
  useEffect(() => {
    if (!app) return;
    const report = () => {
      invoke("tray_app_page_seen", { appType: app }).catch((error) =>
        console.error("Failed to report app page to tray", error),
      );
    };
    report();
    window.addEventListener("focus", report);
    return () => window.removeEventListener("focus", report);
  }, [app]);
}

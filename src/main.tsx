import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { DatabaseUpgrade } from "./components/DatabaseUpgrade";
import { UpdateProvider } from "./contexts/UpdateContext";
import "./index.css";
// Import the internationalization config
import i18n, { syncLanguageFromSettings } from "./i18n";
import { QueryClientProvider } from "@tanstack/react-query";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { MotionConfig } from "framer-motion";
import { queryClient } from "@/lib/query";
import { settingsApi } from "@/lib/api";
import { Toaster } from "@/components/ui/sonner";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { message } from "@tauri-apps/plugin-dialog";
import { exit } from "@tauri-apps/plugin-process";
import { FrontendErrorBoundary } from "./components/FrontendErrorBoundary";
import {
  installGlobalErrorHandlers,
  reportFrontendError,
} from "./lib/frontendLogger";
import {
  MODELS_DEV_SYNC_CONFIG_QUERY_KEY,
  syncModelsDevPricingOnStartup,
} from "./lib/modelsDevAutoSync";
import { initializeWindowActivity } from "@/lib/windowActivity";
import { initializeInputModality } from "@/lib/inputModality";

installGlobalErrorHandlers();

// Add a body class by platform, for platform-specific styles
try {
  const ua = navigator.userAgent || "";
  const plat = (navigator.platform || "").toLowerCase();
  const isMac = /mac/i.test(ua) || plat.includes("mac");
  if (isMac) {
    document.body.classList.add("is-mac");
  }
} catch {
  // Ignore platform detection failures
}

// Config load error payload type
interface ConfigLoadErrorPayload {
  path?: string;
  error?: string;
  /** "db_version_too_new" means the database version is too new; render the in-app upgrade recovery screen */
  kind?: string;
}

/**
 * Handle config load failure: show an error message and force quit the app. No
 * "cancel" option for the user, because the app cannot run properly with a
 * corrupted config
 */
async function handleConfigLoadError(
  payload: ConfigLoadErrorPayload | null,
): Promise<void> {
  const path = payload?.path ?? "~/.multiclaude/config.json";
  const detail = payload?.error ?? "Unknown error";

  await message(
    i18n.t("errors.configLoadFailedMessage", {
      path,
      detail,
      defaultValue:
        "无法读取配置文件：\n{{path}}\n\n错误详情：\n{{detail}}\n\n请手动检查 JSON 是否有效，或从同目录的备份文件（如 config.json.bak）恢复。\n\n应用将退出以便您进行修复。",
    }),
    {
      title: i18n.t("errors.configLoadFailedTitle", {
        defaultValue: "配置加载失败",
      }),
      kind: "error",
    },
  );

  await exit(1);
}

// Listen for the backend's config load error event: only notify the user and
// force quit, without modifying any config file
try {
  void listen("configLoadError", async (evt) => {
    await handleConfigLoadError(evt.payload as ConfigLoadErrorPayload | null);
  });
} catch (e) {
  // Ignore event subscription exceptions (e.g. in non-Tauri environments)
  reportFrontendError("config_load_error_listener", e);
}

async function bootstrap() {
  // Query backend initialization errors actively early in startup, avoiding an
  // event race
  try {
    const initError = (await invoke(
      "get_init_error",
    )) as ConfigLoadErrorPayload | null;
    if (initError && initError.kind === "db_version_too_new") {
      // Database version too new: render the in-app "upgrade the app" recovery
      // screen and do not enter the normal App
      ReactDOM.createRoot(document.getElementById("root")!).render(
        <React.StrictMode>
          <FrontendErrorBoundary>
            <ThemeProvider defaultTheme="system" storageKey="cc-switch-theme">
              <DatabaseUpgrade payload={initError} />
              <Toaster />
            </ThemeProvider>
          </FrontendErrorBoundary>
        </React.StrictMode>,
      );
      return;
    }
    if (initError && (initError.path || initError.error)) {
      await handleConfigLoadError(initError);
      // Note: execution never reaches here, because exit(1) terminates the
      // process
      return;
    }
  } catch (e) {
    // Ignore fetch errors and continue rendering
    reportFrontendError("get_init_error", e);
  }

  initializeWindowActivity();
  initializeInputModality();

  // The first-screen language comes from the localStorage cache; correct it
  // once after getting the language saved by the backend. Shares the
  // ["settings"] cache with useSettingsQuery, so entering the settings page
  // does not fetch again.
  void queryClient
    .fetchQuery({ queryKey: ["settings"], queryFn: () => settingsApi.get() })
    .then((settings) => syncLanguageFromSettings(settings.language))
    .catch((error) => reportFrontendError("startup_language_sync", error));

  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <FrontendErrorBoundary>
        <QueryClientProvider client={queryClient}>
          <ThemeProvider defaultTheme="system" storageKey="cc-switch-theme">
            <UpdateProvider>
              {/* When "reduce motion" is on in the system, framer-motion movement animations are all skipped */}
              <MotionConfig reducedMotion="user">
                {/* Global hover hints: appear immediately on hover (HoverTip) */}
                <TooltipProvider delayDuration={0} skipDelayDuration={0}>
                  <App />
                </TooltipProvider>
              </MotionConfig>
              <Toaster />
            </UpdateProvider>
          </ThemeProvider>
        </QueryClientProvider>
      </FrontendErrorBoundary>
    </React.StrictMode>,
  );

  void syncModelsDevPricingOnStartup()
    .then((result) => {
      if (!result.skipped) {
        return Promise.all([
          queryClient.invalidateQueries({ queryKey: ["usage"] }),
          queryClient.invalidateQueries({
            queryKey: MODELS_DEV_SYNC_CONFIG_QUERY_KEY,
          }),
        ]);
      }
    })
    .catch((error) => {
      // Being offline or models.dev temporarily unavailable should not block
      // app startup.
      reportFrontendError("models_dev_startup_sync", error);
      void queryClient.invalidateQueries({
        queryKey: MODELS_DEV_SYNC_CONFIG_QUERY_KEY,
      });
    });
}

void bootstrap();

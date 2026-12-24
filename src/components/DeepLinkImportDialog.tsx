import { useState, useEffect, useMemo, useRef } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  DeepLinkImportRequest,
  PendingDeepLink,
  deeplinkApi,
} from "@/lib/api/deeplink";
import { providersApi } from "@/lib/api";
import { parseDeepLinkConfigPreview } from "@/utils/deepLinkConfigPreview";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { toast } from "@/lib/toast";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import { PromptConfirmation } from "./deeplink/PromptConfirmation";
import { McpConfirmation } from "./deeplink/McpConfirmation";
import { SkillConfirmation } from "./deeplink/SkillConfirmation";
import { ProviderIcon } from "./ProviderIcon";
import {
  classifyEndpoint,
  classifyEnvKey,
  decodeDeeplinkPayload,
  maskValue,
  riskI18nKey,
} from "@/utils/deeplinkRisk";
import { decodeBase64Utf8 } from "@/lib/utils/base64";
import { Switch } from "@/components/ui/switch";
import { getAppLabel, isAdditiveAppId } from "@/config/appConfig";
import { normalizeIconDataUri } from "@/utils/customIcon";
import {
  CODING_PLAN_PROVIDERS,
  detectCodingPlanProvider,
} from "@/config/codingPlanProviders";

const API_FORMAT_LABELS: Record<
  NonNullable<DeepLinkImportRequest["apiFormat"]>,
  string
> = {
  anthropic: "Anthropic Messages",
  openai_chat: "OpenAI Chat Completions",
  openai_responses: "OpenAI Responses",
  gemini_native: "Gemini",
};

/**
 * Download the `iconUrl` in the link and re-encode it as a 96×96 PNG following
 * the uploaded icon flow.
 * Failure at any step returns undefined, and the confirmation dialog falls back
 * to the built-in icon in the link or the initial letter, without telling the
 * user.
 */
async function loadLinkIcon(url: string): Promise<string | undefined> {
  try {
    const dataUri = await deeplinkApi.fetchDeeplinkIcon(url);
    return dataUri ? await normalizeIconDataUri(dataUri) : undefined;
  } catch (error) {
    console.warn("Failed to load the deep link icon", error);
    return undefined;
  }
}

/**
 * Initial value of the "导入后立即生效" (take effect immediately after import) switch:
 * `enabled` in the link is only a suggestion; on import the switch decides.
 *
 * For additive apps (OpenCode, OpenClaw, Hermes, Pi) the switch decides whether
 * it is written into the app config; old links without it were always written,
 * so the initial value stays on; switching apps and prompts default to off.
 */
function initialActivation(request: DeepLinkImportRequest): boolean {
  if (
    request.resource === "provider" &&
    request.app &&
    isAdditiveAppId(request.app)
  ) {
    return request.enabled ?? true;
  }
  return request.enabled === true;
}

export function DeepLinkImportDialog() {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const [request, setRequest] = useState<DeepLinkImportRequest | null>(null);
  const [isImporting, setIsImporting] = useState(false);
  const [isOpen, setIsOpen] = useState(false);
  const [activateAfterImport, setActivateAfterImport] = useState(false);

  // When the link has an iconUrl, download the icon and preview it directly as
  // soon as the confirmation dialog opens, without asking separately; on
  // import, wait for this download to finish (a few seconds at most), and the
  // obtained icon is handed to the backend with the request, where the backend
  // fully validates it again on save
  const [linkIcon, setLinkIcon] = useState<string>();
  const linkIconTaskRef = useRef<Promise<string | undefined>>();
  useEffect(() => {
    setLinkIcon(undefined);
    const url = request?.resource === "provider" ? request.iconUrl : undefined;
    if (!url) {
      linkIconTaskRef.current = undefined;
      return;
    }
    let stale = false;
    linkIconTaskRef.current = loadLinkIcon(url).then((icon) => {
      if (!stale) setLinkIcon(icon);
      return icon;
    });
    return () => {
      stale = true;
    };
  }, [request]);

  // Fault-tolerant check: the MCP import result may lack the type field
  const isMcpImportResult = (
    value: unknown,
  ): value is {
    importedCount: number;
    importedIds: string[];
    failed: Array<{ id: string; error: string }>;
    type?: "mcp";
  } => {
    if (!value || typeof value !== "object") return false;
    const v = value as Record<string, unknown>;
    return (
      typeof v.importedCount === "number" &&
      Array.isArray(v.importedIds) &&
      Array.isArray(v.failed)
    );
  };

  // The effect runs only on mount / unmount and must not depend on t: language
  // correction at startup replaces t, and once the effect is rebuilt the link
  // being processed is dropped. The translation function reads the latest value
  // from a ref.
  const tRef = useRef(t);
  useEffect(() => {
    tRef.current = t;
  }, [t]);
  // Link numbers already shown: repeated notifications for the same link open
  // the dialog only once
  const shownIdRef = useRef<number | null>(null);

  useEffect(() => {
    let disposed = false;
    // Serial processing: only one read is in progress at a time; notifications
    // arriving meanwhile are just noted, and another read is done after
    // processing. With concurrent reads, a late old result would overwrite a
    // new link already shown and cleared, and the new link could never be
    // retrieved again
    let running = false;
    let rerun = false;

    // Returns whether it was actually shown; returns false when interrupted by
    // unmount, and the link stays in the backend for the next read
    const showPending = async (pending: PendingDeepLink): Promise<boolean> => {
      if (pending.kind === "error") {
        if (disposed) return false;
        console.error("Deep link error:", pending);
        toast.error(tRef.current("deeplink.parseError"), {
          description: pending.error,
        });
        return true;
      }

      const incoming = pending.request;
      let next = incoming;
      // If config is present, merge it to get the complete configuration
      if (incoming.config) {
        try {
          next = await deeplinkApi.mergeDeeplinkConfig(incoming);
        } catch (error) {
          console.error("Failed to merge config:", error);
          toast.error(tRef.current("deeplink.configMergeError"), {
            description: error instanceof Error ? error.message : String(error),
          });
        }
      }
      if (disposed) return false;
      // Initialize together with the request, to avoid the dialog showing the
      // old switch state first and then being updated by an effect.
      setActivateAfterImport(initialActivation(next));
      setRequest(next);
      setIsOpen(true);
      return true;
    };

    // Reading doesn't clear; only after showing is it confirmed and cleared by
    // number: if interrupted after reading and before showing, the link isn't
    // lost
    const processOnce = async () => {
      try {
        const entry = await deeplinkApi.peekPendingDeeplink();
        if (!entry || disposed) return;
        if (entry.id === shownIdRef.current) {
          // Shown, but the last confirmation wasn't delivered
          await deeplinkApi.ackPendingDeeplink(entry.id);
          return;
        }
        if (!(await showPending(entry.link))) return;
        shownIdRef.current = entry.id;
        // If a new link arrives during processing, the backend number has
        // changed, so this confirmation won't clear it and the next read round
        // will show it
        await deeplinkApi.ackPendingDeeplink(entry.id);
      } catch (error) {
        console.error("Failed to process pending deep link:", error);
      }
    };

    const processPending = async () => {
      if (disposed) return;
      if (running) {
        rerun = true;
        return;
      }
      running = true;
      try {
        do {
          rerun = false;
          await processOnce();
        } while (rerun && !disposed);
      } finally {
        running = false;
      }
    };

    const unlisten = listen("deeplink-pending", () => {
      void processPending();
    });
    // On cold start or window rebuild the link arrives before this component
    // mounts, so actively read once after mounting
    void unlisten.then(() => processPending());

    return () => {
      disposed = true;
      unlisten.then((fn) => fn());
    };
  }, []);

  // The tray lists providers and the current item, so it must be rebuilt after
  // import (and the switch when the toggle is on)
  const refreshTrayMenu = async () => {
    try {
      await providersApi.updateTrayMenu();
    } catch (trayError) {
      console.error(
        "Failed to update tray menu after deep link import",
        trayError,
      );
    }
  };

  const handleImport = async () => {
    if (!request) return;

    setIsImporting(true);

    try {
      // "立即生效" (take effect immediately) for providers and prompts is decided
      // by the user in the confirmation dialog, overriding the value in the
      // link
      let payload: DeepLinkImportRequest =
        request.resource === "provider" || request.resource === "prompt"
          ? { ...request, enabled: activateAfterImport }
          : request;
      if (request.resource === "provider" && request.iconUrl) {
        const icon = await linkIconTaskRef.current;
        payload = {
          ...payload,
          icon: icon ?? request.icon,
          iconUrl: undefined,
        };
      }
      const result = await deeplinkApi.importFromDeeplink(payload);
      const refreshMcp = async (summary: {
        importedCount: number;
        importedIds: string[];
        failed: Array<{ id: string; error: string }>;
      }) => {
        // Force-refresh MCP related caches, so the management page reloads from
        // the database
        await queryClient.invalidateQueries({
          queryKey: ["mcp", "all"],
          refetchType: "all",
        });
        await queryClient.refetchQueries({
          queryKey: ["mcp", "all"],
          type: "all",
        });

        if (summary.failed.length > 0) {
          toast.warning(t("deeplink.mcpPartialSuccess"), {
            description: t("deeplink.mcpPartialSuccessDescription", {
              success: summary.importedCount,
              failed: summary.failed.length,
            }),
          });
        } else {
          toast.success(t("deeplink.mcpImportSuccess"), {
            description: t("deeplink.mcpImportSuccessDescription", {
              count: summary.importedCount,
            }),
            closeButton: true,
          });
        }
      };

      // Handle different result types
      if ("type" in result) {
        if (result.type === "provider") {
          await queryClient.invalidateQueries({
            queryKey: ["providers", request.app],
          });
          await refreshTrayMenu();
          toast.success(t("deeplink.importSuccess"), {
            description: t("deeplink.importSuccessDescription", {
              name: request.name,
            }),
            closeButton: true,
          });
        } else if (result.type === "prompt") {
          // Prompts don't use React Query, trigger a custom event for refresh
          window.dispatchEvent(
            new CustomEvent("prompt-imported", {
              detail: { app: request.app },
            }),
          );
          toast.success(t("deeplink.promptImportSuccess"), {
            description: t("deeplink.promptImportSuccessDescription", {
              name: request.name,
            }),
            closeButton: true,
          });
        } else if (result.type === "mcp") {
          await refreshMcp(result);
        } else if (result.type === "skill") {
          // Refresh Skills with aggressive strategy
          queryClient.invalidateQueries({
            queryKey: ["skills"],
            refetchType: "all",
          });
          await queryClient.refetchQueries({
            queryKey: ["skills"],
            type: "all",
          });
          toast.success(t("deeplink.skillImportSuccess"), {
            description: t("deeplink.skillImportSuccessDescription", {
              repo: request.repo,
            }),
            closeButton: true,
          });
        }
      } else if (isMcpImportResult(result)) {
        // Fallback handling: an old backend version may not return the type
        // field
        await refreshMcp(result);
      } else {
        // Legacy return type (string ID) - assume provider
        await queryClient.invalidateQueries({
          queryKey: ["providers", request.app],
        });
        await refreshTrayMenu();
        toast.success(t("deeplink.importSuccess"), {
          description: t("deeplink.importSuccessDescription", {
            name: request.name,
          }),
          closeButton: true,
        });
      }

      // Close dialog after all refreshes complete
      setIsOpen(false);
    } catch (error) {
      console.error("Failed to import from deep link:", error);
      toast.error(t("deeplink.importError"), {
        description: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setIsImporting(false);
    }
  };

  const handleCancel = () => {
    setIsOpen(false);
  };

  // Mask API key for display (show first 4 chars + ***)
  const maskedApiKey =
    request?.apiKey && request.apiKey.length > 4
      ? `${request.apiKey.substring(0, 4)}${"*".repeat(20)}`
      : "****";

  // When the primary address is a plan address and the link carries no script,
  // query the plan quota (consistent with the backend's
  // `link_coding_plan_provider`: all apps recognize it, only ZenMux is limited
  // to Claude)
  const detectedCodingPlan = detectCodingPlanProvider(
    request?.endpoint?.split(",")[0]?.trim(),
  );
  const codingPlan =
    !request?.usageScript &&
    detectedCodingPlan &&
    (detectedCodingPlan !== "zenmux" || request?.app === "claude")
      ? CODING_PLAN_PROVIDERS.find((cp) => cp.id === detectedCodingPlan)
      : undefined;

  // Whether usage query is enabled after import: follow the link's usageEnabled
  // if written; if not, enabled when there is a script or a plan address
  // (consistent with the backend)
  const usageWillBeEnabled =
    request?.usageEnabled ??
    (Boolean(request?.usageScript) || Boolean(codingPlan));

  // Check if config file is present
  const hasConfigFile = !!(request?.config || request?.configUrl);
  const configSource = request?.config
    ? "base64"
    : request?.configUrl
      ? "url"
      : null;

  const parsedConfig = useMemo(
    () => (request ? parseDeepLinkConfigPreview(request) : null),
    [request],
  );

  /**
   * env rows: values are masked with `maskValue`, and keys matching loader
   * control variables are flagged.
   *
   * `break-all` rather than `truncate`: a truncated value is as good as not
   * shown.
   */
  const EnvRow = ({ envKey, value }: { envKey: string; value: string }) => {
    const risk = classifyEnvKey(envKey);
    return (
      <div className="grid grid-cols-2 gap-2 text-xs">
        <span
          className={`font-mono break-all ${
            risk ? "text-warning-text font-semibold" : "text-fg-2"
          }`}
        >
          {risk && <span aria-hidden="true">⚠ </span>}
          {envKey}
        </span>
        <span className="font-mono break-all">{maskValue(envKey, value)}</span>
      </div>
    );
  };

  const getTitle = () => {
    if (!request) return t("deeplink.confirmImport");
    switch (request.resource) {
      case "prompt":
        return t("deeplink.importPrompt");
      case "mcp":
        return t("deeplink.importMcp");
      case "skill":
        return t("deeplink.importSkill");
      default:
        return t("deeplink.confirmImport");
    }
  };

  const getDescription = () => {
    if (!request) return t("deeplink.confirmImportDescription");
    switch (request.resource) {
      case "prompt":
        return t("deeplink.importPromptDescription");
      case "mcp":
        return t("deeplink.importMcpDescription");
      case "skill":
        return t("deeplink.importSkillDescription");
      default:
        return t("deeplink.confirmImportDescription");
    }
  };

  return (
    <Dialog open={isOpen && !!request} onOpenChange={setIsOpen}>
      <DialogContent className="sm:max-w-[500px]" zIndex="top">
        {request && (
          <>
            {/* The title is explicitly left-aligned, to avoid the effect of the default centered style */}
            <DialogHeader className="text-left sm:text-left">
              <DialogTitle>{getTitle()}</DialogTitle>
              <DialogDescription>{getDescription()}</DialogDescription>
            </DialogHeader>

            {/* Shift the body content right as a whole, slightly more than the title padding, so the content doesn't look stuck to the edge */}
            <div className="space-y-4 px-8 py-4 max-h-[60vh] overflow-y-auto [scrollbar-width:thin] [&::-webkit-scrollbar]:w-1.5 [&::-webkit-scrollbar]:block [&::-webkit-scrollbar-thumb]:rounded-full [&::-webkit-scrollbar-thumb]:bg-subtle">
              {request.resource === "prompt" && (
                <PromptConfirmation
                  request={request}
                  enableAfterImport={activateAfterImport}
                  onEnableAfterImportChange={setActivateAfterImport}
                />
              )}
              {request.resource === "mcp" && (
                <McpConfirmation request={request} />
              )}
              {request.resource === "skill" && (
                <SkillConfirmation request={request} />
              )}

              {/* Legacy Provider View */}
              {(request.resource === "provider" || !request.resource) && (
                <>
                  {/* Provider Icon - enlarge and center near the top */}
                  {(request.icon || request.iconUrl) && (
                    <div className="flex justify-center pt-2 pb-1">
                      {/* Show the built-in icon or initial letter while downloading or when the download fails */}
                      <ProviderIcon
                        icon={linkIcon ?? request.icon}
                        name={request.name || request.icon || ""}
                        size={80}
                        className="drop-shadow-sm"
                      />
                    </div>
                  )}

                  {/* App Type */}
                  <div className="grid grid-cols-3 items-center gap-4">
                    <div className="font-medium text-sm text-fg-2">
                      {t("deeplink.app")}
                    </div>
                    <div className="col-span-2 text-sm font-medium capitalize">
                      {request.app}
                    </div>
                  </div>

                  {/* Provider Name */}
                  <div className="grid grid-cols-3 items-center gap-4">
                    <div className="font-medium text-sm text-fg-2">
                      {t("deeplink.providerName")}
                    </div>
                    <div className="col-span-2 text-sm font-medium">
                      {request.name}
                    </div>
                  </div>

                  {/* Homepage */}
                  <div className="grid grid-cols-3 items-center gap-4">
                    <div className="font-medium text-sm text-fg-2">
                      {t("deeplink.homepage")}
                    </div>
                    <div className="col-span-2 text-sm break-all text-fg-1">
                      {request.homepage}
                    </div>
                  </div>

                  {/* API Endpoint */}
                  <div className="grid grid-cols-3 items-start gap-4">
                    <div className="font-medium text-sm text-fg-2 pt-0.5">
                      {t("deeplink.endpoint")}
                    </div>
                    <div className="col-span-2 text-sm break-all space-y-1">
                      {request.endpoint?.split(",").map((ep, idx) => {
                        const endpointRisk = classifyEndpoint(ep.trim());
                        return (
                          <div
                            key={idx}
                            className={
                              endpointRisk
                                ? "text-warning-text font-semibold"
                                : idx === 0
                                  ? "font-medium"
                                  : "text-fg-2"
                            }
                          >
                            {idx === 0 ? "🔹 " : "└ "}
                            {endpointRisk && (
                              <span aria-hidden="true">⚠ </span>
                            )}
                            {ep.trim()}
                            {idx === 0 && request.endpoint?.includes(",") && (
                              <span className="text-xs text-fg-2 ml-2">
                                ({t("deeplink.primaryEndpoint")})
                              </span>
                            )}
                            {endpointRisk && (
                              <div className="text-xs font-normal mt-0.5">
                                {t(riskI18nKey(endpointRisk))}
                              </div>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  </div>

                  {/* API Key (masked) */}
                  <div className="grid grid-cols-3 items-center gap-4">
                    <div className="font-medium text-sm text-fg-2">
                      {t("deeplink.apiKey")}
                    </div>
                    <div className="col-span-2 text-sm font-mono text-fg-2">
                      {maskedApiKey}
                    </div>
                  </div>

                  {/* Model Fields - show different model fields by app type */}
                  {request.app === "claude" ? (
                    <>
                      {/* Claude's four model fields */}
                      {request.haikuModel && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.haikuModel")}
                          </div>
                          <div className="col-span-2 text-sm font-mono">
                            {request.haikuModel}
                          </div>
                        </div>
                      )}
                      {request.sonnetModel && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.sonnetModel")}
                          </div>
                          <div className="col-span-2 text-sm font-mono">
                            {request.sonnetModel}
                          </div>
                        </div>
                      )}
                      {request.opusModel && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.opusModel")}
                          </div>
                          <div className="col-span-2 text-sm font-mono">
                            {request.opusModel}
                          </div>
                        </div>
                      )}
                      {request.model && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.multiModel")}
                          </div>
                          <div className="col-span-2 text-sm font-mono">
                            {request.model}
                          </div>
                        </div>
                      )}
                    </>
                  ) : (
                    <>
                      {/* Codex and Gemini use the generic model field */}
                      {request.model && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.model")}
                          </div>
                          <div className="col-span-2 text-sm font-mono">
                            {request.model}
                          </div>
                        </div>
                      )}
                    </>
                  )}

                  {request.apiFormat && (
                    <div className="grid grid-cols-3 items-center gap-4">
                      <div className="font-medium text-sm text-fg-2">
                        {t("deeplink.apiFormat")}
                      </div>
                      <div className="col-span-2 text-sm">
                        {API_FORMAT_LABELS[request.apiFormat] ??
                          request.apiFormat}
                      </div>
                    </div>
                  )}

                  {/* Notes (if present) */}
                  {request.notes && (
                    <div className="grid grid-cols-3 items-start gap-4">
                      <div className="font-medium text-sm text-fg-2">
                        {t("deeplink.notes")}
                      </div>
                      <div className="col-span-2 text-sm text-fg-2">
                        {request.notes}
                      </div>
                    </div>
                  )}

                  {/* Config File Details (v3.8+) */}
                  {hasConfigFile && (
                    <div className="space-y-3 pt-2 border-t border-border">
                      <div className="grid grid-cols-3 items-center gap-4">
                        <div className="font-medium text-sm text-fg-2">
                          {t("deeplink.configSource")}
                        </div>
                        <div className="col-span-2 text-sm">
                          <span className="inline-flex items-center px-2 py-0.5 rounded-md bg-subtle text-fg-1 text-xs font-medium">
                            {configSource === "base64"
                              ? t("deeplink.configEmbedded")
                              : t("deeplink.configRemote")}
                          </span>
                          {request.configFormat && (
                            <span className="ml-2 text-xs text-fg-2 uppercase">
                              {request.configFormat}
                            </span>
                          )}
                        </div>
                      </div>

                      {/* Parsed Config Details */}
                      {parsedConfig && (
                        <div className="rounded-lg bg-subtle p-3 space-y-2">
                          <div className="text-xs font-medium text-fg-2 uppercase tracking-wide">
                            {t("deeplink.configDetails")}
                          </div>

                          {/* Claude config */}
                          {parsedConfig.type === "claude" &&
                            parsedConfig.env && (
                              <div className="space-y-1.5">
                                {Object.entries(parsedConfig.env).map(
                                  ([key, value]) => (
                                    <EnvRow
                                      key={key}
                                      envKey={key}
                                      value={String(value)}
                                    />
                                  ),
                                )}
                              </div>
                            )}

                          {/* Codex config */}
                          {(parsedConfig.type === "codex" ||
                            parsedConfig.type === "grokbuild") && (
                            <div className="space-y-2">
                              {parsedConfig.type === "codex" &&
                                parsedConfig.auth &&
                                Object.keys(parsedConfig.auth).length > 0 && (
                                  <div className="space-y-1.5">
                                    <div className="text-xs text-fg-2">
                                      Auth:
                                    </div>
                                    <div className="pl-2 space-y-1.5">
                                      {Object.entries(parsedConfig.auth).map(
                                        ([key, value]) => (
                                          <EnvRow
                                            key={key}
                                            envKey={key}
                                            value={String(value)}
                                          />
                                        ),
                                      )}
                                    </div>
                                  </div>
                                )}
                              {parsedConfig.tomlConfig && (
                                <div className="space-y-1">
                                  <div className="text-xs text-fg-2">
                                    TOML Config:
                                  </div>
                                  <pre className="text-xs font-mono bg-surface p-2 rounded overflow-auto max-h-24 whitespace-pre-wrap break-all">
                                    {parsedConfig.tomlConfig}
                                  </pre>
                                  {/* The backend accepts by allowlist (deeplink/codex_link.rs, grok_link.rs); the original text is not imported wholesale */}
                                  <p className="text-xs text-fg-2">
                                    {parsedConfig.type === "codex"
                                      ? t("deeplink.codexConfigScopeHint")
                                      : t("deeplink.grokConfigScopeHint")}
                                  </p>
                                </div>
                              )}
                            </div>
                          )}

                          {/* Gemini config */}
                          {parsedConfig.type === "gemini" &&
                            parsedConfig.env && (
                              <div className="space-y-1.5">
                                {Object.entries(parsedConfig.env).map(
                                  ([key, value]) => (
                                    <EnvRow
                                      key={key}
                                      envKey={key}
                                      value={String(value)}
                                    />
                                  ),
                                )}
                              </div>
                            )}
                        </div>
                      )}

                      {/* Config URL (if remote) */}
                      {request.configUrl && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.configUrl")}
                          </div>
                          <div className="col-span-2 text-sm font-mono text-fg-2 break-all">
                            {request.configUrl}
                          </div>
                        </div>
                      )}
                    </div>
                  )}

                  {/*
                   * Usage Script Configuration (v3.9+)
                   * The section's gating condition must match the persistence
                   * condition of the backend's `build_provider_meta`:
                   * if any usage field exists, it is saved to the database. If
                   * the section opened only on usageScript, a link carrying
                   * only fields such as usageAccessToken/usageUserId would
                   * write credentials into the provider config with nothing
                   * shown in the dialog; showing them is a load-bearing part of
                   * the user consent mechanism.
                   */}
                  {(request.usageScript ||
                    codingPlan ||
                    request.usageEnabled !== undefined ||
                    request.usageApiKey ||
                    request.usageBaseUrl ||
                    request.usageAccessToken ||
                    request.usageUserId ||
                    request.usageAutoInterval !== undefined) && (
                    <div className="space-y-3 pt-2 border-t border-border">
                      {(request.usageScript ||
                        codingPlan ||
                        request.usageEnabled !== undefined) && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.usageScript", {
                              defaultValue: "用量查询",
                            })}
                          </div>
                          <div className="col-span-2 text-sm">
                            {/*
                             * Strictly aligned with the backend's
                             * `build_provider_meta`: follow the link if it
                             * says, and if not, enabled when there is a script
                             * or a plan address. The badge must show what will
                             * actually happen, and be neither more optimistic
                             * nor more conservative than the backend.
                             */}
                            <span
                              className={`inline-flex items-center px-2 py-0.5 rounded-md text-xs font-medium ${
                                usageWillBeEnabled
                                  ? "bg-success-soft text-success-text"
                                  : "bg-subtle text-fg-2"
                              }`}
                            >
                              {usageWillBeEnabled
                                ? t("deeplink.usageScriptEnabled", {
                                    defaultValue: "已启用",
                                  })
                                : t("deeplink.usageScriptDisabled", {
                                    defaultValue: "未启用",
                                  })}
                            </span>
                            {codingPlan && (
                              <span className="ml-2 text-xs text-fg-2">
                                {t("deeplink.usageCodingPlan", {
                                  name: codingPlan.label,
                                  defaultValue: "套餐额度：{{name}}",
                                })}
                              </span>
                            )}
                          </div>
                        </div>
                      )}

                      {request.usageScript && (
                        <>
                          {/*
                           * The script body must be shown in full. This is
                           * JavaScript that will be executed, and the payload
                           * often hides entirely in the middle:
                           * `whitespace-pre-wrap break-all` + a scrollable
                           * container, no truncate, and no character may be
                           * hidden by CSS.
                           */}
                          <div className="space-y-1">
                            <div className="font-medium text-sm text-fg-2">
                              {t("deeplink.usageScriptCode")}
                            </div>
                            <pre className="max-h-48 overflow-auto rounded border border-border bg-subtle p-2 text-xs font-mono whitespace-pre-wrap break-all">
                              {decodeDeeplinkPayload(
                                request.usageScript,
                                decodeBase64Utf8,
                              )}
                            </pre>
                          </div>

                          {/*
                           * Shown unconditionally, regardless of
                           * `usageEnabled`: the code is written into the
                           * provider config whether or not it is enabled, and
                           * the user can turn it on with one click later in the
                           * app. Attaching a condition would let an attacker
                           * turn off this warning just by omitting a parameter.
                           */}
                          <div className="text-warning-text text-sm flex items-start gap-2">
                            <span aria-hidden="true">⚠️</span>
                            <span>{t("deeplink.usageScriptWarning")}</span>
                          </div>
                        </>
                      )}

                      {/* Usage API Key (if different from provider) */}
                      {request.usageApiKey &&
                        request.usageApiKey !== request.apiKey && (
                          <div className="grid grid-cols-3 items-center gap-4">
                            <div className="font-medium text-sm text-fg-2">
                              {t("deeplink.usageApiKey", {
                                defaultValue: "用量 API Key",
                              })}
                            </div>
                            <div className="col-span-2 text-sm font-mono text-fg-2">
                              {request.usageApiKey.length > 4
                                ? `${request.usageApiKey.substring(0, 4)}${"*".repeat(12)}`
                                : "****"}
                            </div>
                          </div>
                        )}

                      {/* Usage Base URL (if different from provider) */}
                      {request.usageBaseUrl &&
                        request.usageBaseUrl !== request.endpoint && (
                          <div className="grid grid-cols-3 items-center gap-4">
                            <div className="font-medium text-sm text-fg-2">
                              {t("deeplink.usageBaseUrl", {
                                defaultValue: "用量查询地址",
                              })}
                            </div>
                            <div className="col-span-2 text-sm break-all">
                              {request.usageBaseUrl}
                            </div>
                          </div>
                        )}

                      {/* Usage Access Token (if present) */}
                      {request.usageAccessToken && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.usageAccessToken", {
                              defaultValue: "用量访问令牌",
                            })}
                          </div>
                          <div className="col-span-2 text-sm font-mono text-fg-2">
                            {request.usageAccessToken.length > 4
                              ? `${request.usageAccessToken.substring(0, 4)}${"*".repeat(12)}`
                              : "****"}
                          </div>
                        </div>
                      )}

                      {/* Usage User ID (if present) */}
                      {request.usageUserId && (
                        <div className="grid grid-cols-3 items-center gap-4">
                          <div className="font-medium text-sm text-fg-2">
                            {t("deeplink.usageUserId", {
                              defaultValue: "用量用户 ID",
                            })}
                          </div>
                          <div className="col-span-2 text-sm font-mono break-all">
                            {request.usageUserId}
                          </div>
                        </div>
                      )}

                      {/* Auto Query Interval */}
                      {request.usageAutoInterval &&
                        request.usageAutoInterval > 0 && (
                          <div className="grid grid-cols-3 items-center gap-4">
                            <div className="font-medium text-sm text-fg-2">
                              {t("deeplink.usageAutoInterval", {
                                defaultValue: "自动查询",
                              })}
                            </div>
                            <div className="col-span-2 text-sm">
                              {t("deeplink.usageAutoIntervalValue", {
                                defaultValue: "每 {{minutes}} 分钟",
                                minutes: request.usageAutoInterval,
                              })}
                            </div>
                          </div>
                        )}
                    </div>
                  )}

                  {/*
                   * Whether it takes effect immediately after import is the
                   * user's decision; enabled in the link is only the initial
                   * value. Turning it on for a switching app switches to this
                   * provider immediately, and client traffic then goes to the
                   * address in the link, so a notice must be shown when turning
                   * it on.
                   */}
                  <div className="flex items-center justify-between gap-4 pt-2 border-t border-border">
                    <label
                      htmlFor="deeplink-activate-after-import"
                      className="text-sm font-medium"
                    >
                      {request.app && isAdditiveAppId(request.app)
                        ? request.app === "pi"
                          ? t("deeplink.enableInPiAfterImport")
                          : t("deeplink.addToAppAfterImport", {
                              app: getAppLabel(request.app),
                            })
                        : t("deeplink.switchAfterImport")}
                    </label>
                    <Switch
                      id="deeplink-activate-after-import"
                      checked={activateAfterImport}
                      onCheckedChange={setActivateAfterImport}
                    />
                  </div>
                  {activateAfterImport &&
                    !(request.app && isAdditiveAppId(request.app)) && (
                      <div className="text-warning-text text-sm flex items-start gap-2">
                        <span aria-hidden="true">⚠️</span>
                        <span>{t("deeplink.providerEnabledWarning")}</span>
                      </div>
                    )}

                  {/* Warning */}
                  <div className="rounded-lg bg-warning-soft p-3 text-sm text-warning-text">
                    {t("deeplink.warning")}
                  </div>
                </>
              )}
            </div>

            <DialogFooter>
              <Button
                variant="outline"
                onClick={handleCancel}
                disabled={isImporting}
              >
                {t("common.cancel")}
              </Button>
              <Button onClick={handleImport} disabled={isImporting}>
                {isImporting ? t("deeplink.importing") : t("deeplink.import")}
              </Button>
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}

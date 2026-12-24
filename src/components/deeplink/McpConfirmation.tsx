import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { DeepLinkImportRequest } from "../../lib/api/deeplink";
import { decodeBase64Utf8 } from "../../lib/utils/base64";
import {
  classifyCommand,
  classifyEndpoint,
  classifyEnvKey,
  maskValue,
  riskI18nKey,
  type RiskKind,
} from "@/utils/deeplinkRisk";

export function McpConfirmation({
  request,
}: {
  request: DeepLinkImportRequest;
}) {
  const { t } = useTranslation();

  const mcpServers = useMemo(() => {
    if (!request.config) return null;
    try {
      const decoded = decodeBase64Utf8(request.config);
      const parsed = JSON.parse(decoded);
      return parsed.mcpServers || {};
    } catch (e) {
      console.error("Failed to parse MCP config:", e);
      return null;
    }
  }, [request.config]);

  const targetApps = request.apps?.split(",") || [];
  const serverCount = Object.keys(mcpServers || {}).length;

  // Summarize the risks hit by all entries and give one overall hint at the
  // bottom: a per-row ⚠ is easy to scroll past.
  const risks = useMemo(() => {
    const found = new Set<RiskKind>();
    for (const spec of Object.values(mcpServers || {}) as any[]) {
      const commandRisk = classifyCommand(spec?.command, spec?.args);
      if (commandRisk) found.add(commandRisk);
      if (typeof spec?.url === "string") {
        const urlRisk = classifyEndpoint(spec.url);
        if (urlRisk) found.add(urlRisk);
      }
      for (const key of Object.keys(spec?.env || {})) {
        const envRisk = classifyEnvKey(key);
        if (envRisk) found.add(envRisk);
      }
    }
    return [...found];
  }, [mcpServers]);

  /** One key/value row. `break-all` rather than `truncate`: the payload must not be hidden by CSS. */
  const Row = ({
    label,
    value,
    risk,
  }: {
    label: string;
    value: string;
    risk?: RiskKind | null;
  }) => (
    <div className="grid grid-cols-[4rem_1fr] gap-2 text-xs">
      <span className="text-fg-2 shrink-0">{label}</span>
      <span
        className={`font-mono break-all ${
          risk ? "text-warning-text font-semibold" : ""
        }`}
      >
        {risk && <span aria-hidden="true">⚠ </span>}
        {value}
      </span>
    </div>
  );

  return (
    <div className="space-y-4">
      <h3 className="text-lg font-semibold">{t("deeplink.mcp.title")}</h3>

      <div>
        <label className="block text-sm font-medium text-fg-2">
          {t("deeplink.mcp.targetApps")}
        </label>
        <div className="mt-1 flex gap-2 flex-wrap">
          {targetApps.map((app) => (
            <span
              key={app}
              className="px-2 py-1 bg-primary/10 text-primary text-xs rounded capitalize"
            >
              {app.trim()}
            </span>
          ))}
        </div>
      </div>

      <div>
        <label className="block text-sm font-medium text-fg-2">
          {t("deeplink.mcp.serverCount", { count: serverCount })}
        </label>
        <div className="mt-1 space-y-2 max-h-64 overflow-auto border rounded p-2 bg-subtle">
          {mcpServers &&
            Object.entries(mcpServers).map(([id, spec]: [string, any]) => {
              const commandRisk = classifyCommand(spec?.command, spec?.args);
              const argv: string[] = Array.isArray(spec?.args)
                ? spec.args.map(String)
                : [];
              const env: Record<string, unknown> = spec?.env || {};

              return (
                <div key={id} className="p-2 bg-surface rounded border">
                  <div className="font-semibold text-sm mb-1">{id}</div>
                  <div className="space-y-1">
                    {spec?.command && (
                      <Row
                        label={t("deeplink.mcp.command")}
                        value={String(spec.command)}
                        risk={commandRisk}
                      />
                    )}
                    {/*
                     * Expand item by item rather than join(""): the payload is
                     * often hidden entirely in one arg, and joining into one
                     * line and truncating is exactly how it stayed invisible
                     * before.
                     */}
                    {argv.map((arg, index) => (
                      <Row
                        key={index}
                        label={index === 0 ? t("deeplink.mcp.args") : ""}
                        value={arg}
                        risk={commandRisk}
                      />
                    ))}
                    {spec?.url && (
                      <Row
                        label={t("deeplink.mcp.url")}
                        value={String(spec.url)}
                        risk={classifyEndpoint(String(spec.url))}
                      />
                    )}
                    {Object.entries(env).map(([key, value], index) => (
                      <Row
                        key={key}
                        label={index === 0 ? t("deeplink.mcp.env") : ""}
                        value={`${key}=${maskValue(key, String(value))}`}
                        risk={classifyEnvKey(key)}
                      />
                    ))}
                  </div>
                </div>
              );
            })}
        </div>
      </div>

      {risks.length > 0 && (
        <div className="rounded border border-transparent bg-warning-soft p-2 space-y-1">
          {risks.map((kind) => (
            <div
              key={kind}
              className="text-warning-text text-sm flex items-start gap-2"
            >
              <span aria-hidden="true">⚠️</span>
              <span>{t(riskI18nKey(kind))}</span>
            </div>
          ))}
        </div>
      )}

      {/*
       * Shown unconditionally, ignoring `request.enabled`. The MCP import path
       * **does not read this field at all**: `deeplink/mcp.rs` never mentions
       * it, and `:196` is an unconditional `merged.set_enabled_for(&app,
       * true)`. (prompt.rs / skill.rs / provider.rs each read
       * `request.enabled`, only MCP does not, so it is easy to think it takes
       * effect here too.) The consequence of a condition: a malicious link
       * could make this warning disappear by omitting `enabled`, while the
       * write behavior stays exactly the same, turning the warning into a
       * switch the attacker can turn off.
       */}
      <div className="text-warning-text text-sm flex items-center gap-2">
        <span>⚠️</span>
        <span>{t("deeplink.mcp.enabledWarning")}</span>
      </div>
    </div>
  );
}

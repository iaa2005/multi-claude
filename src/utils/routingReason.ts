import type { TFunction } from "i18next";
import type { AppId } from "@/lib/api";
import type { Provider } from "@/types";
import { isOAuthProviderType } from "@/config/constants";
import {
  extractCodexWireApi,
  isCodexAnthropicWireApi,
  isCodexChatWireApi,
} from "@/utils/providerConfigUtils";
import { providerNeedsRouting } from "@/utils/providerCapabilities";

/**
 * Why this provider needs routing (used by the note on the "Routing required"
 * badge, the hint when switching direct, and the body of dialog F).
 * Returns null when routing isn't needed.
 */
export function getRoutingReason(
  app: AppId,
  provider: Provider,
  t: TFunction,
): string | null {
  const isCopilotProvider =
    app === "claude" && provider.meta?.providerType === "github_copilot";
  const isCodexChatFormat =
    (app === "codex" || app === "grokbuild") &&
    (provider.meta?.apiFormat === "openai_chat" ||
      (typeof (provider.settingsConfig as Record<string, any>)?.config ===
        "string" &&
        isCodexChatWireApi(
          extractCodexWireApi(
            (provider.settingsConfig as Record<string, any>).config,
          ),
        )));
  const isCodexAnthropicFormat =
    (app === "codex" || app === "grokbuild") &&
    (provider.meta?.apiFormat === "anthropic" ||
      (typeof (provider.settingsConfig as Record<string, any>)?.config ===
        "string" &&
        isCodexAnthropicWireApi(
          extractCodexWireApi(
            (provider.settingsConfig as Record<string, any>).config,
          ),
        )));

  // Determine why this provider requires the proxy.
  let proxyRequiredReason: string | null = null;
  if (providerNeedsRouting(app, provider)) {
    if (isCopilotProvider) {
      proxyRequiredReason = t("notifications.proxyReasonCopilot", {
        defaultValue: "使用 GitHub Copilot 作为 Claude 供应商",
      });
    } else if (isOAuthProviderType(provider.meta?.providerType)) {
      // Managed OAuth (codex_oauth / xai_oauth etc.): credentials are injected
      // by the local proxy, and whether routing is needed is decided
      // authoritatively by providerType, not apiFormat (the backend ignores it
      // too, see forwarder.rs), to avoid missing it when codex_oauth is changed
      // to anthropic / old data omits apiFormat. Copilot under Claude keeps the
      // dedicated text above.
      proxyRequiredReason = t("notifications.proxyReasonManagedOAuth", {
        defaultValue: "使用托管 OAuth 登录（令牌由本地路由注入）",
      });
    } else if (provider.meta?.apiFormat === "openai_chat" && app === "claude") {
      proxyRequiredReason = t("notifications.proxyReasonOpenAIChat", {
        defaultValue: "使用 OpenAI Chat 接口格式",
      });
    } else if (
      provider.meta?.apiFormat === "openai_responses" &&
      app === "claude"
    ) {
      proxyRequiredReason = t("notifications.proxyReasonOpenAIResponses", {
        defaultValue: "使用 OpenAI Responses 接口格式",
      });
    } else if (isCodexChatFormat) {
      proxyRequiredReason = t("notifications.proxyReasonOpenAIChat", {
        defaultValue: "使用 OpenAI Chat 接口格式",
      });
    } else if (isCodexAnthropicFormat) {
      proxyRequiredReason = t("notifications.proxyReasonAnthropicMessages", {
        defaultValue: "使用 Anthropic Messages 接口格式",
      });
    } else if (
      provider.meta?.isFullUrl &&
      (app === "claude" || app === "codex" || app === "grokbuild")
    ) {
      proxyRequiredReason = t("notifications.proxyReasonFullUrl", {
        defaultValue: "开启了完整 URL 连接模式",
      });
    } else {
      proxyRequiredReason = t("notifications.proxyReasonRoutingRequired", {
        defaultValue: "需要本地路由处理请求",
      });
    }
  }
  return proxyRequiredReason;
}

/**
 * base_url routing table of Coding Plan providers.
 *
 * Kept consistent with the backend
 * `src-tauri/src/services/coding_plan.rs::detect_provider`: the backend checks
 * substrings with `url.contains(...)` (MiniMax is an exception, matched by host
 * label), and the frontend here uses RegExp for the equivalent matching. To add
 * a provider, change only this place (the UsageScriptModal dropdown, the
 * automatic injection on creation in useProviderActions and tray recognition
 * all reuse it).
 */
import { createUsageScript } from "@/types";
import { TEMPLATE_TYPES } from "@/config/constants";
import { extractCodexBaseUrl } from "@/utils/providerConfigUtils";
import { extractGrokBuildBaseUrl } from "@/utils/grokBuildConfig";

export interface CodingPlanProviderEntry {
  /** Matches the values of `codingPlanProvider` in the backend QuotaTier */
  id:
    | "kimi"
    | "zhipu"
    | "zhipu_team"
    | "minimax"
    | "zenmux"
    | "volcengine"
    | "opencode_go"
    | "command_code";
  /** For display in the UsageScriptModal dropdown */
  label: string;
  /** base_url matching rule */
  pattern: RegExp;
}

export const CODING_PLAN_PROVIDERS: readonly CodingPlanProviderEntry[] = [
  { id: "kimi", label: "Kimi For Coding", pattern: /api\.kimi\.com\/coding/i },
  {
    id: "zhipu",
    label: "Zhipu GLM (智谱)",
    pattern: /bigmodel\.cn|api\.z\.ai/i,
  },
  {
    // Zhipu team plan (Team Plan). Its base_url is the same as the personal
    // Zhipu (open.bigmodel.cn), so it cannot be told apart by base_url
    // automatically; it is routed by an explicit codingPlanProvider ===
    // "zhipu_team". The personal zhipu comes first, and the first match of
    // detectCodingPlanProvider still hits the personal one, so the team version
    // is never auto-injected by injectCodingPlanUsageScript (the user must pick
    // it manually). The pattern is only a placeholder (for the dropdown
    // display) and does not actually take part in auto-detection.
    id: "zhipu_team",
    label: "Zhipu GLM Team (智谱团队)",
    pattern: /bigmodel\.cn/i,
  },
  {
    // Matched on host label boundaries (same as the backend
    // codex_url_host_matches_any); forged suffixes such as
    // api.minimax.cn.example.com or domains appearing in the path are not
    // accepted
    id: "minimax",
    label: "MiniMax",
    pattern:
      /^(?:https?:\/\/)?(?:[^/?#@]*@)?(?:[\w-]+\.)*api\.(?:minimaxi\.com|minimax\.(?:io|cn))(?=[:/?#]|$)/i,
  },
  {
    id: "zenmux",
    label: "ZenMux",
    pattern: /zenmux\./i,
  },
  {
    // Volcano Ark Agent Plan / Coding Plan. base_url looks like
    // ark.cn-beijing.volces.com/api/plan[/v3] (Agent Plan) or /api/coding[/v3]
    // (Coding Plan); equivalent to the `volces.com/api/plan` /
    // `volces.com/api/coding` substring checks of the backend detect_provider.
    id: "volcengine",
    label: "火山方舟 (Volcengine)",
    pattern: /volces\.com\/api\/(plan|coding)/i,
  },
  {
    // OpenCode Go ($10/month subscription, USD quota over three time windows).
    // The usage endpoint GET /zen/go/v1/usage is an official first-party but
    // undocumented route that accepts only Authorization: Bearer (the opposite
    // of the inference side, where /messages accepts only x-api-key). There are
    // two bases: /zen/go (claude/claude-desktop direct to /messages) and
    // /zen/go/v1 (codex/opencode/pi via Chat), both covered by the substring;
    // the Zen pay-as-you-go version (/zen/v1) has no usage API and is
    // deliberately not matched.
    id: "opencode_go",
    label: "OpenCode Go",
    pattern: /opencode\.ai\/zen\/go/i,
  },
  {
    // Command Code's balance and window interfaces are used by the official CLI
    // and are currently not publicly documented. Claude uses /provider, Codex
    // uses /provider/v1.
    id: "command_code",
    label: "Command Code",
    pattern: /api\.commandcode\.ai\/provider(?:[/?#]|$)/i,
  },
] as const;

/** Auto-detect the Coding Plan provider from the Base URL; returns null when nothing matches */
export function detectCodingPlanProvider(
  baseUrl: string | undefined | null,
): CodingPlanProviderEntry["id"] | null {
  if (!baseUrl) return null;
  for (const cp of CODING_PLAN_PROVIDERS) {
    if (cp.pattern.test(baseUrl)) return cp.id;
  }
  return null;
}

/**
 * Extract base_url from settingsConfig by app, for auto-injection detection.
 * The extraction paths match the per-app branches of the backend
 * `Provider::resolve_usage_credentials` (the token_plan query ultimately uses
 * those same credentials; if the two disagree, it would be injected but the
 * query would fail).
 */
export function extractBaseUrlForUsageDetection(
  appId: string,
  settingsConfig: Record<string, any> | undefined,
): string | null {
  if (!settingsConfig) return null;
  let raw: unknown;
  switch (appId) {
    case "claude":
    case "claude-desktop":
      raw = settingsConfig.env?.ANTHROPIC_BASE_URL;
      break;
    case "codex":
      raw = extractCodexBaseUrl(
        typeof settingsConfig.config === "string"
          ? settingsConfig.config
          : null,
      );
      break;
    case "gemini":
      raw = settingsConfig.env?.GOOGLE_GEMINI_BASE_URL;
      break;
    case "grokbuild":
      raw =
        typeof settingsConfig.config === "string"
          ? extractGrokBuildBaseUrl(settingsConfig.config)
          : null;
      break;
    case "opencode":
    case "mcode":
      raw = settingsConfig.options?.baseURL;
      break;
    case "pi":
    case "openclaw":
      raw = settingsConfig.baseUrl;
      break;
    case "hermes":
      raw = settingsConfig.base_url;
      break;
    default:
      return null;
  }
  return typeof raw === "string" ? raw : null;
}

/**
 * When creating a provider, if base_url hits the Coding Plan routing table,
 * automatically mark `meta.usage_script` as token_plan and enable it.
 *
 * - Inject only when `meta.usage_script` is completely missing; do not
 *   overwrite existing configuration from the user / UsageScriptModal
 * - All apps are treated alike: plan quota only queries a fixed endpoint by Key
 *   (Zhipu also looks at the host), unrelated to the client protocol or
 *   base_url path; credential extraction matches the backend
 *   `resolve_usage_credentials`
 * - ZenMux is an exception and is still injected only for Claude: its query
 *   does a GET directly on the base_url the user filled in, and the inference
 *   addresses of other apps have not been verified to return quota
 * - code is left empty: the Rust side uses the dedicated
 *   `coding_plan::get_coding_plan_quota` and does not execute a JS script
 */
export function injectCodingPlanUsageScript<
  T extends {
    settingsConfig?: Record<string, any>;
    meta?: Record<string, any>;
  },
>(appId: string, provider: T): T {
  if (provider.meta?.usage_script) return provider;

  const baseUrl = extractBaseUrlForUsageDetection(
    appId,
    provider.settingsConfig,
  );
  const codingPlanProvider = detectCodingPlanProvider(baseUrl);
  if (!codingPlanProvider) return provider;
  if (codingPlanProvider === "zenmux" && appId !== "claude") return provider;

  return {
    ...provider,
    meta: {
      ...(provider.meta ?? {}),
      usage_script: createUsageScript({
        enabled: true,
        templateType: TEMPLATE_TYPES.TOKEN_PLAN,
        codingPlanProvider,
      }),
    },
  };
}

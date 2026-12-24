/**
 * Codex preset provider config templates
 */
import { ProviderCategory } from "../types";
import type {
  CodexApiFormat,
  CodexCatalogModel,
  CodexChatReasoning,
  PromptCacheRoutingMode,
} from "../types";
import type { PresetTheme } from "./claudeProviderPresets";
import type { PresetFamilyFields } from "./presetFamilies";

// System prompt of MiMo's official Codex catalog.
// https://mimo.mi.com/docs/tokenplan/integration/codex-configuration
const MIMO_CODEX_BASE_INSTRUCTIONS =
  "You are MiMo, an AI assistant developed by Xiaomi. Today's date: {date} {week}. Your knowledge cutoff date is December 2024.";

export interface CodexProviderPreset extends PresetFamilyFields {
  name: string;
  nameKey?: string; // i18n key for localized display name
  websiteUrl: string;
  // Third-party providers may supply a separate link for getting an API Key
  apiKeyUrl?: string;
  auth: Record<string, any>; // Will be written to ~/.codex/auth.json
  config: string; // Will be written to ~/.codex/config.toml (TOML string)
  isOfficial?: boolean; // Marks whether this is an official preset
  isPartner?: boolean; // Marks whether this is a commercial partner
  primePartner?: boolean; // The old version's pinned partner flag; since v7 the UI no longer reads it, and new presets do not set it
  partnerPromotionKey?: string; // i18n key of the partner promotion message
  category?: ProviderCategory; // New: category
  isCustomTemplate?: boolean; // Marks whether this is a custom template
  // New: list of candidate request addresses (for address management / speed
  // test)
  endpointCandidates?: string[];
  // New: visual theme config
  theme?: PresetTheme;
  // Icon config
  icon?: string; // Icon name
  iconColor?: string; // Icon color
  // Codex API format
  apiFormat?: CodexApiFormat;
  // Only used to distinguish managed authentication sources; each OAuth
  // provider's auth flow is independent of the others.
  providerType?: "codex_oauth" | "xai_oauth" | "github_copilot";
  // OAuth preset: hides the API Key input and requires a signed-in managed
  // account before saving
  requiresOAuth?: boolean;
  // Model catalog for Codex Chat local routing mode
  modelCatalog?: CodexCatalogModel[];
  // Codex Responses -> Chat Completions reasoning capability defaults
  codexChatReasoning?: CodexChatReasoning;
  // Session-based prompt-cache routing override for Chat Completions upstreams
  promptCacheRouting?: PromptCacheRoutingMode;
  // Whether to hide this preset in the UI (the preset still exists, it is just
  // not listed)
  hidden?: boolean;
}

/**
 * Generate the auth.json of a third-party provider
 */
export function generateThirdPartyAuth(apiKey: string): Record<string, any> {
  return {
    OPENAI_API_KEY: apiKey || "",
  };
}

/**
 * Generate the config.toml of a third-party provider
 */
export function generateThirdPartyConfig(
  providerName: string,
  baseUrl: string,
  modelName = "gpt-5.6-sol",
  options?: {
    // Managed OAuth presets (requiresOAuth cards) must pass false: these cards
    // have no static key, and requires_openai_auth = true would be refused by
    // the backend keyless safety gate on switching
    // (provider.codex.config.official_auth_fallback).
    requiresOpenAiAuth?: boolean;
  },
): string {
  const tomlString = (value: string) => JSON.stringify(value);
  const requiresOpenAiAuth = options?.requiresOpenAiAuth ?? true;

  return `model_provider = "custom"
model = ${tomlString(modelName)}
model_reasoning_effort = "high"
disable_response_storage = true

[model_providers.custom]
name = ${tomlString(providerName)}
base_url = ${tomlString(baseUrl)}
wire_api = "responses"
requires_openai_auth = ${requiresOpenAiAuth}`;
}

function modelCatalog(
  models: Array<
    | string
    | {
        model: string;
        displayName?: string;
        contextWindow?: number;
        // Native Responses (direct) overrides for the generated
        // model-catalogs.json. Omitted input modalities are inferred by the
        // backend: confirmed text-only models stay text-only; everything else
        // defaults to text+image.
        supportsParallelToolCalls?: boolean;
        inputModalities?: string[];
        // Vendor's OFFICIAL base_instructions; omit to inherit the neutral
        // template default. Required by Codex, so the backend always emits one.
        baseInstructions?: string;
        // Reasoning efforts the vendor's endpoint actually accepts (subset of
        // none/minimal/low/medium/high/xhigh/max/ultra). Omit to keep the
        // template's conservative none/high default. Pre-filled from official
        // vendor docs; users can still edit per provider in the form.
        reasoningLevels?: string[];
        defaultReasoningLevel?: string;
      }
  >,
): CodexCatalogModel[] {
  return models.map((entry) =>
    typeof entry === "string"
      ? { model: entry }
      : {
          model: entry.model,
          displayName: entry.displayName,
          contextWindow: entry.contextWindow,
          supportsParallelToolCalls: entry.supportsParallelToolCalls,
          inputModalities: entry.inputModalities,
          baseInstructions: entry.baseInstructions,
          reasoningLevels: entry.reasoningLevels,
          defaultReasoningLevel: entry.defaultReasoningLevel,
        },
  );
}

export const codexProviderPresets: CodexProviderPreset[] = [
  {
    name: "OpenAI Official",
    websiteUrl: "https://chatgpt.com/codex",
    isOfficial: true,
    category: "official",
    providerType: "codex_oauth",
    auth: {},
    config: ``,
    theme: {
      icon: "codex",
      backgroundColor: "#1F2937", // gray-800
      textColor: "#FFFFFF",
    },
    icon: "openai",
    iconColor: "#00A67E",
  },
  {
    name: "GitHub Copilot",
    websiteUrl: "https://github.com/features/copilot",
    auth: {},
    // Codex talks Responses to the local proxy. The proxy selects Copilot's
    // native Responses or Chat Completions transport from model capabilities.
    config: generateThirdPartyConfig(
      "github-copilot",
      "https://api.githubcopilot.com",
      "gpt-6-astra",
      { requiresOpenAiAuth: false },
    ),
    endpointCandidates: ["https://api.githubcopilot.com"],
    providerType: "github_copilot",
    requiresOAuth: true,
    modelCatalog: modelCatalog([
      {
        model: "gpt-6-astra",
        displayName: "GPT-6 Astra",
        contextWindow: 272000,
        reasoningLevels: ["low", "medium", "high", "xhigh", "max"],
        supportsParallelToolCalls: true,
        inputModalities: ["text"],
      },
      {
        model: "gpt-5.6-sol",
        displayName: "GPT-5.6 Sol",
        contextWindow: 272000,
        reasoningLevels: ["none", "low", "medium", "high", "xhigh", "max"],
        supportsParallelToolCalls: true,
        inputModalities: ["text"],
      },
      {
        model: "gpt-5.6-terra",
        displayName: "GPT-5.6 Terra",
        contextWindow: 272000,
        reasoningLevels: ["none", "low", "medium", "high", "xhigh", "max"],
        supportsParallelToolCalls: true,
        inputModalities: ["text"],
      },
      {
        model: "gpt-5.6-luna",
        displayName: "GPT-5.6 Luna",
        contextWindow: 200000,
        reasoningLevels: ["none", "low", "medium", "high", "xhigh", "max"],
        supportsParallelToolCalls: true,
        inputModalities: ["text"],
      },
      {
        model: "gpt-5.5",
        displayName: "GPT-5.5",
        contextWindow: 272000,
        reasoningLevels: ["none", "low", "medium", "high", "xhigh"],
        supportsParallelToolCalls: true,
        inputModalities: ["text"],
      },
    ]),
    category: "third_party",
    icon: "github",
    iconColor: "#000000",
  },
  // ===== Sponsor presets: file order matches the README sponsor table (a
  // maintenance convention only; the app always sorts by display name, nothing
  // is pinned) =====
  {
    name: "Kimi",
    family: "kimi",
    planKey: "payg",
    regionKey: "cn",
    primePartner: true,
    websiteUrl:
      "https://platform.kimi.com?track_id=track-7cf2b91dcde043eda6ef9a95951a042c&aff=cc-switch",
    apiKeyUrl: "https://platform.kimi.com/console/api-keys?aff=cc-switch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "kimi",
      "https://api.moonshot.cn/v1",
      "kimi-k3",
    ),
    endpointCandidates: ["https://api.moonshot.cn/v1"],
    // Native Responses direct connection (no local routing takeover needed):
    // the official Codex integration doc
    // (platform.kimi.com/docs/guide/codex-kimi.md, which uses MultiClaude as
    // its example) gives base_url = https://api.moonshot.cn/v1 + wire_api =
    // "responses", and states that the open platform "natively supports the
    // Responses API used by Codex, with no protocol conversion or local proxy
    // needed"; API reference platform.kimi.com/docs/api/responses.md (POST
    // /v1/responses, reasoning.effort enum low/high/max, tool_choice auto only,
    // prompt_cache_key supported, usage carries cached_tokens). Probe with a
    // real key on 2026-09-09: the full request shape of Codex 0.153.4 (include
    // reasoning.encrypted_content + reasoning.summary + text.verbosity) and the
    // streaming event sequence both returned 200; kimi-k2.7-code also 200. The
    // doc lists only kimi-k3, so this is an undocumented capability; if the
    // vendor withdraws it, just delete the row from the catalog. The
    // thinking/reasoning_effort injection for existing openai_chat cards comes
    // from the card's own meta.codexChatReasoning (no longer carried by the
    // preset); for Kimi 400s on that path, still check that injection first
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      // First row = default model (catalog[0] must match model in config.toml):
      // kimi-k3 is the only model listed by the official Codex doc and the
      // Responses OpenAPI (Jason decided on 2026-09-10, overturning the old
      // 07-17 order "k3 after k2.7-code"). Levels copied from the official
      // parameter docs (surveyed 2026-08-15, rechecked 2026-09-09): k3 thinking
      // cannot be turned off, reasoning.effort has three levels with the
      // official default max; k2.7-code always thinks, and the official docs
      // mark reasoning_effort as unsupported → a single level high (avoids fake
      // distinct levels from the template, LongCat precedent). Neither model
      // can turn thinking off, so none is never listed. k3 declares no default:
      // the native template default high is in the subset → the backend keeps
      // high, consistent with the top-level model_reasoning_effort = "high" in
      // this preset's config.toml (the value actually sent); the catalog
      // default only marks the Codex /model picker, and declaring max would
      // show a default that is not actually sent. supportsParallelToolCalls is
      // true on both rows: the Kimi Code official catalog explicitly says true
      // for the same K3, and in the probe both endpoints echoed
      // parallel_tool_calls as true; leaving it unset would degrade Codex
      // ≤0.148 users from the ProxyChat template's true to the native
      // template's false (since 0.153.4 the field no longer exists, so setting
      // it is harmless)
      {
        model: "kimi-k3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "kimi-k2.7-code",
        displayName: "Kimi K2.7 Code",
        contextWindow: 262144,
        supportsParallelToolCalls: true,
        reasoningLevels: ["high"],
      },
    ]),
    category: "cn_official",
    partnerPromotionKey: "kimi",
    icon: "kimi",
    iconColor: "#6366F1",
  },
  // Overseas/Global variant of the API open platform: platform.kimi.ai +
  // api.moonshot.ai endpoint; integration shape same as the China version
  // (native Responses direct), see the China version comment above for the
  // basis
  {
    name: "Kimi Global",
    family: "kimi",
    planKey: "payg",
    regionKey: "intl",
    websiteUrl:
      "https://platform.kimi.ai?track_id=track-674ed6e2af924a5682a87421f7cf753a&aff=cc-switch",
    apiKeyUrl: "https://platform.kimi.ai/console/api-keys?aff=cc-switch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "kimi",
      "https://api.moonshot.ai/v1",
      "kimi-k3",
    ),
    endpointCandidates: ["https://api.moonshot.ai/v1"],
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "kimi-k3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "kimi-k2.7-code",
        displayName: "Kimi K2.7 Code",
        contextWindow: 262144,
        supportsParallelToolCalls: true,
        reasoningLevels: ["high"],
      },
    ]),
    category: "cn_official",
    partnerPromotionKey: "kimi",
    icon: "kimi",
    iconColor: "#6366F1",
  },
  {
    name: "Kimi For Coding",
    family: "kimi",
    planKey: "coding",
    regionKey: "cn",
    primePartner: true,
    websiteUrl: "https://www.kimi.com/code/?aff=cc-switch",
    apiKeyUrl: "https://www.kimi.com/code/?aff=cc-switch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "kimi_coding",
      "https://api.kimi.com/coding/v1",
      "kimi-for-coding",
    ),
    endpointCandidates: ["https://api.kimi.com/coding/v1"],
    // Native Responses direct connection (no local routing takeover needed):
    // the official Codex integration doc
    // (kimi.com/code/docs/third-party-tools/codex.html, using MultiClaude as
    // its example) gives base_url = https://api.kimi.com/coding/v1 with
    // wire_api "must be set to responses", and states that "the Kimi Code
    // server natively supports the OpenAI Responses API
    // (streaming/non-streaming, reasoning and function calling all work), with
    // no local routing or protocol conversion tool needed". Probe with a real
    // key on 2026-09-09: all four models returned 200 under the full Codex
    // request shape, and reasoning items carried real encrypted_content; a
    // second request with the same prompt_cache_key hit cached_tokens. In
    // direct mode prompt_cache_key is sent by Codex itself, so the conversion
    // layer's promptCacheRouting re-injection is no longer needed
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      // Official Codex guide (2026-09-15): kimi-for-coding has been upgraded to
      // K2.8 Preview, up to 1M context, low/high/max. The high-speed version is
      // still 256K and keeps its own levels. The 1M entitlement of k3 depends
      // on the membership tier; k3-256k is fixed at 256K.
      {
        model: "kimi-for-coding",
        displayName: "Kimi For Coding (K2.8 Preview)",
        contextWindow: 1048576,
        supportsParallelToolCalls: true,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
      {
        model: "kimi-for-coding-highspeed",
        displayName: "Kimi For Coding HighSpeed",
        contextWindow: 262144,
        supportsParallelToolCalls: true,
        reasoningLevels: ["high"],
      },
      {
        model: "k3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
      {
        model: "k3-256k",
        displayName: "Kimi K3 256K",
        contextWindow: 262144,
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
    ]),
    category: "cn_official",
    icon: "kimi",
    iconColor: "#6366F1",
  },
  // Overseas/Global variant: kimi.ai/code + api.kimi.ai endpoint; integration
  // shape same as the China version (native Responses direct, wire_api =
  // "responses"), see the China version comment above for the basis
  {
    name: "Kimi For Coding Global",
    family: "kimi",
    planKey: "coding",
    regionKey: "intl",
    websiteUrl: "https://www.kimi.ai/code?aff=cc-switch",
    apiKeyUrl: "https://www.kimi.ai/code?aff=cc-switch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "kimi_coding",
      "https://api.kimi.ai/coding/v1",
      "kimi-for-coding",
    ),
    endpointCandidates: ["https://api.kimi.ai/coding/v1"],
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "kimi-for-coding",
        displayName: "Kimi For Coding",
        contextWindow: 1048576,
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "max",
      },
      {
        model: "kimi-for-coding-highspeed",
        displayName: "Kimi For Coding HighSpeed",
        contextWindow: 262144,
        supportsParallelToolCalls: true,
        reasoningLevels: ["high"],
      },
      {
        model: "k3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
      {
        model: "k3-256k",
        displayName: "Kimi K3 256K",
        contextWindow: 262144,
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
    ]),
    category: "cn_official",
    icon: "kimi",
    iconColor: "#6366F1",
  },
  {
    name: "PackyCode",
    websiteUrl: "https://www.packyapi.ai",
    apiKeyUrl: "https://www.packyapi.ai/register?aff=cc-switch",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "packycode",
      "https://www.packyapi.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://www.packyapi.ai/v1",
      "https://cf.api.fan/v1",
      "https://slb-v1.api.fan/v1",
      "https://www.packyapi.com/v1",
    ],
    isPartner: true, // Partner
    partnerPromotionKey: "packycode", // Promotion message i18n key
    icon: "packycode",
  },
  {
    name: "ZetaAPI",
    websiteUrl: "https://zetaapi.ai",
    apiKeyUrl: "https://zetaapi.ai/go/u117",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "zetaapi",
      "https://api.zetaapi.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://api.zetaapi.ai/v1"],
    isPartner: true,
    partnerPromotionKey: "zetaapi",
    icon: "zetaapi",
  },
  {
    name: "APINebula",
    websiteUrl: "https://apinebula.ai",
    apiKeyUrl: "https://apinebula.ai/VjM74M",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: `model_provider = "custom"
model = "gpt-5.6-sol"
review_model = "gpt-5.6-sol"
model_reasoning_effort = "high"
disable_response_storage = true

[model_providers.custom]
name = "APINebula"
base_url = "https://apinebula.ai/v1"
wire_api = "responses"
requires_openai_auth = true`,
    endpointCandidates: ["https://apinebula.ai/v1"],
    apiFormat: "openai_responses",
    isPartner: true,
    partnerPromotionKey: "apinebula",
    icon: "apinebula",
  },
  {
    name: "AICodeMirror",
    websiteUrl: "https://www.aicodemirror.ai",
    apiKeyUrl: "https://www.aicodemirror.ai/register?invitecode=9915W3",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "aicodemirror",
      "https://api.aicodemirror.ai/api/codex/backend-api/codex",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://api.aicodemirror.ai/api/codex/backend-api/codex",
    ],
    isPartner: true,
    partnerPromotionKey: "aicodemirror",
    icon: "aicodemirror",
    iconColor: "#000000",
  },
  {
    name: "PatewayAI",
    websiteUrl: "https://pateway.ai",
    apiKeyUrl: "https://pateway.ai/?ch=etzpm8&aff=WB6M6F67#/",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "patewayai",
      "https://api.pateway.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://api.pateway.ai/v1"],
    isPartner: true,
    partnerPromotionKey: "patewayai",
    icon: "pateway",
  },
  {
    name: "FennoAI",
    websiteUrl: "https://api.fenno.ai",
    apiKeyUrl:
      "https://api.fenno.ai/register?redirect=/purchase?tab=subscription%26group=16&aff=P9MR3D3PLCNL",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "fenno",
      "https://api.fenno.ai",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://api.fenno.ai"],
    isPartner: true,
    partnerPromotionKey: "fenno",
    icon: "fenno",
  },
  {
    name: "RunAPI",
    websiteUrl: "https://runapi.host",
    apiKeyUrl: "https://runapi.host/register?aff=iOKB",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "runapi",
      "https://runapi.host/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://runapi.host/v1", "https://runapi.co/v1"],
    isPartner: true,
    partnerPromotionKey: "runapi",
    icon: "runapi",
  },
  {
    name: "OpenModel",
    websiteUrl: "https://www.openmodel.ai",
    apiKeyUrl: "https://www.openmodel.ai?ref=cc-switch",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "openmodel",
      "https://api.openmodel.ai/v1",
      "gpt-5.6-sol",
    ),
    isPartner: true,
    icon: "openmodel",
  },
  {
    name: "GrooRoute Pro",
    websiteUrl: "https://grooroute.pro",
    apiKeyUrl: "https://grooroute.xyz/sign-up?aff=qqm9",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "grooroute_pro",
      "https://grooroute.pro/v1",
      "gpt-6-sol",
    ),
    endpointCandidates: [
      "https://grooroute.pro/v1",
      "https://grooroute.xyz/v1",
    ],
    isPartner: true,
    icon: "grooroute",
  },
  {
    name: "Shengsuanyun",
    nameKey: "providerForm.presets.shengsuanyun",
    websiteUrl: "https://www.shengsuanyun.com/?from=CH_4HHXMRYF",
    apiKeyUrl: "https://www.shengsuanyun.com/?from=CH_4HHXMRYF",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "shengsuanyun",
      "https://router.shengsuanyun.com/api/v1",
      "openai/gpt-5.6-sol",
    ),
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "shengsuanyun",
    icon: "shengsuanyun",
  },
  {
    name: "AIGoCode",
    websiteUrl: "https://aigocode.net",
    apiKeyUrl: "https://aigocode.net/invite/CC-SWITCH",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "aigocode",
      "https://api.aigocode.dev",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://api.aigocode.dev",
      "https://api.aigocode.app",
    ],
    isPartner: true, // Partner
    partnerPromotionKey: "aigocode", // Promotion message i18n key
    icon: "aigocode",
    iconColor: "#5B7FFF",
  },
  {
    name: "Qiniu",
    nameKey: "providerForm.presets.qiniu",
    websiteUrl: "https://s.qiniu.com/nMvAvy",
    apiKeyUrl: "https://s.qiniu.com/nMvAvy",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qiniu",
      "https://api.qnaigc.com/bypass/openai/v1",
      "gpt-6-astra",
    ),
    endpointCandidates: [
      "https://api.qnaigc.com/bypass/openai/v1",
      "https://api.modelink.ai/bypass/openai/v1",
    ],
    isPartner: true,
    partnerPromotionKey: "qiniu",
    icon: "qiniu",
  },
  {
    name: "AICoding",
    websiteUrl: "https://aicoding.inc",
    apiKeyUrl: "https://aicoding.inc/i/CCSWITCH",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "aicoding",
      "https://api.aicoding.inc",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://api.aicoding.inc"],
    isPartner: true,
    partnerPromotionKey: "aicoding",
    icon: "aicoding",
    iconColor: "#000000",
  },
  {
    name: "SubRouter",
    websiteUrl: "https://subrouter.ai",
    apiKeyUrl: "https://subrouter.ai/register?aff=l3ri",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "subrouter",
      "https://subrouter.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://subrouter.ai/v1"],
    isPartner: true,
    partnerPromotionKey: "subrouter",
    icon: "subrouter",
  },
  {
    // Baidu AI Cloud TokenPlan resold by FluxA AgentMarket at a partnership
    // price: the product page says "purchase it through AgentMarket, then use
    // Baidu AI Cloud's endpoint and API key directly". The endpoint is the
    // team-specific base from the Baidu international site's Token Plan
    // Enterprise doc it links to (version 2026-09-16); it is a separate
    // deployment from the China personal edition
    // qianfan.baidubce.com/.../personal, do not merge them. OpenAI-compatible
    // base /v2/tokenplan/team (the full endpoint in the doc is
    // .../chat/completions), so apiFormat=openai_chat goes through local
    // routing conversion, same as the China Token Plan preset. Lineup and
    // windows follow the model table on the FluxA product page (glm-5.2 500k ≠
    // the China Qianfan platform's 1M, a definition of the international team
    // deployment, do not "correct" it by the China preset);
    // deepseek-v4-pro-0813 / glm-5.3, marked Coming soon, are not included.
    // Kimi K2.6 is the model named in the final sponsor copy, but neither the
    // FluxA product page model table nor the Baidu international team doc lists
    // it: id / window are double-confirmed by the FluxA baidu-ai-cloud model
    // catalog (categories has only text) and the China Token Plan preset
    // (262144), not made up. Thinking levels (codexChatReasoning) exist for the
    // China version but were not tested on the international team deployment,
    // so they are not declared for now and will be added after testing with a
    // key
    name: "FluxA Token Plan",
    websiteUrl: "https://agentmarket.fluxapay.xyz/",
    apiKeyUrl: "https://agentmarket.fluxapay.xyz/marketplace/tokenplans",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "fluxa_tokenplan",
      "https://api.baiduqianfan.ai/v2/tokenplan/team",
      "deepseek-v4-pro",
    ),
    endpointCandidates: ["https://api.baiduqianfan.ai/v2/tokenplan/team"],
    apiFormat: "openai_chat",
    // The Capabilities column of the model table only has Text / Thinking, no
    // vision: declare text-only explicitly, consistent with the China Token
    // Plan preset (do not rely on the global list)
    modelCatalog: modelCatalog([
      {
        model: "deepseek-v4-pro",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-flash-0731",
        displayName: "DeepSeek V4 Flash 0731",
        contextWindow: 1048576,
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-flash",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v3.2",
        displayName: "DeepSeek V3.2",
        contextWindow: 131072,
        inputModalities: ["text"],
      },
      {
        model: "glm-5.2",
        displayName: "GLM-5.2",
        contextWindow: 500000,
        inputModalities: ["text"],
      },
      {
        model: "glm-5.1",
        displayName: "GLM-5.1",
        contextWindow: 198000,
        inputModalities: ["text"],
      },
      {
        model: "glm-5",
        displayName: "GLM-5",
        contextWindow: 198000,
        inputModalities: ["text"],
      },
      {
        model: "kimi-k2.6",
        displayName: "Kimi K2.6",
        contextWindow: 262144,
        inputModalities: ["text"],
      },
    ]),
    isPartner: true,
    partnerPromotionKey: "fluxa",
    icon: "fluxa",
  },
  {
    name: "88API",
    websiteUrl: "https://88api.ai",
    apiKeyUrl: "https://88api.ai/sign-up?aff=HSGY",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "88api",
      "https://api.88api.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://api.88api.ai/v1", "https://88api.ai/v1"],
    isPartner: true,
    partnerPromotionKey: "88api",
    icon: "88api",
  },
  {
    name: "APIKEY.FUN",
    websiteUrl: "https://apikey.fan",
    apiKeyUrl: "https://apikey.fan/register?aff=CCSwitch",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: `model_provider = "custom"
model = "gpt-5.6-sol"
review_model = "gpt-5.6-sol"
model_reasoning_effort = "high"
disable_response_storage = true

[model_providers.custom]
name = "APIKEY.FUN"
base_url = "https://api.apikey.fan/v1"
wire_api = "responses"
requires_openai_auth = true`,
    endpointCandidates: [
      "https://api.apikey.fan/v1",
      "https://api.apikey.fun/v1",
      "https://slb.apikey.fun/v1",
    ],
    apiFormat: "openai_responses",
    isPartner: true,
    partnerPromotionKey: "apikeyfun",
    icon: "apikeyfun",
  },
  {
    name: "9527CODE",
    websiteUrl: "https://9527.codes",
    apiKeyUrl: "https://9527.codes/register?aff=e5zI",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "9527code",
      "https://9527.codes/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://9527.codes/v1",
      "https://api.9527.codes/v1",
      "https://cdn.9527.codes/v1",
    ],
    isPartner: true,
    partnerPromotionKey: "9527code",
    icon: "9527code",
  },
  {
    name: "Code0",
    websiteUrl: "https://code0.ai",
    apiKeyUrl: "https://code0.ai/agent/register/B2XHxGjGmRvqgznY",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "code0",
      "https://code0.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://code0.ai/v1"],
    icon: "code0",
  },
  {
    name: "TeamoRouter",
    websiteUrl: "https://teamorouter.cn",
    apiKeyUrl:
      "https://teamorouter.cn/?utm_source=cc_switch&utm_medium=referral&utm_campaign=ai_directory",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "teamorouter",
      "https://api.teamorouter.cn/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://api.teamorouter.cn/v1",
      "https://api.teamorouter.com/v1",
    ],
    isPartner: true,
    partnerPromotionKey: "teamorouter",
    icon: "teamorouter",
  },
  {
    name: "PPIO",
    websiteUrl: "https://ppio.com",
    apiKeyUrl: "https://ppio.com/activity/ccswitch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "ppio",
      "https://api.ppio.com/openai/v1",
      "deepseek/deepseek-v4-flash-0731",
    ),
    endpointCandidates: ["https://api.ppio.com/openai/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      {
        model: "deepseek/deepseek-v4-flash-0731",
        displayName: "Deepseek V4 Flash 0731",
        contextWindow: 1048576,
        inputModalities: ["text"],
      },
    ]),
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: false,
      thinkingParam: "thinking",
      effortParam: "none",
      outputFormat: "reasoning_content",
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "ppio",
    icon: "ppio",
    iconColor: "#2874FF",
  },
  {
    name: "ClaudeCN",
    websiteUrl: "https://claudecn.top",
    apiKeyUrl: "https://claudecn.ai/register?aff=HEL9",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "claudecn",
      "https://claudecn.top/v1",
      "gpt-5.6-sol",
    ),
    isPartner: true,
    partnerPromotionKey: "claudecn",
    icon: "claudecn",
  },
  {
    name: "火山 Agent Plan",
    family: "volcengine",
    planKey: "agentPlan",
    websiteUrl:
      "https://www.volcengine.com/activity/agentplan?ac=MMAP8JTTCAQ2&rc=6J6FV5N2&utm_source=OWO&utm_medium=devrel-1&utm_campaign=hw&utm_term=ccswitch&utm_content=hw",
    apiKeyUrl:
      "https://www.volcengine.com/activity/agentplan?ac=MMAP8JTTCAQ2&rc=6J6FV5N2&utm_source=OWO&utm_medium=devrel-1&utm_campaign=hw&utm_term=ccswitch&utm_content=hw",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "ark_agentplan",
      "https://ark.cn-beijing.volces.com/api/plan/v3",
      "ark-code-latest",
    ),
    // ⚠️ Billing red line (official warning): Agent Plan must use /api/plan/v3;
    // the pay-as-you-go endpoint /api/v3 does not consume plan quota and is
    // billed separately by usage, and Coding Plan's /api/coding/v3 is another
    // subscription. Neither must ever be mixed into the candidates
    endpointCandidates: ["https://ark.cn-beijing.volces.com/api/plan/v3"],
    // Official Codex doc (docs.volcengine.com/docs/82379/2556054, updated
    // 2026-08-24): both Agent Plan /api/plan/v3 and Coding Plan /api/coding/v3
    // support the Responses API (wire_api=responses), no routing takeover
    // conversion needed
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "ark-code-latest",
        displayName: "Ark Code Latest",
        contextWindow: 256000,
        // The four official Codex integration docs (82379/2556054~2556057)
        // consistently limit model_reasoning_effort to low/medium/high;
        // none/xhigh/max are glm-5-2-only values (82379/1449737), and the alias
        // can point to any backend model, so they cannot be set
        reasoningLevels: ["low", "medium", "high"],
      },
    ]),
    category: "cn_official",
    isPartner: true,
    partnerPromotionKey: "volcengine_agentplan",
    icon: "huoshan",
    iconColor: "#3370FF",
  },
  {
    name: "火山 Coding Plan",
    family: "volcengine",
    planKey: "codingPlan",
    websiteUrl:
      "https://www.volcengine.com/activity/codingplan?ac=MMAP8JTTCAQ2&rc=6J6FV5N2&utm_campaign=hw&utm_content=ccswitch&utm_medium=devrel_tool_web&utm_source=OWO&utm_term=ccswitch",
    apiKeyUrl:
      "https://www.volcengine.com/activity/codingplan?ac=MMAP8JTTCAQ2&rc=6J6FV5N2&utm_campaign=hw&utm_content=ccswitch&utm_medium=devrel_tool_web&utm_source=OWO&utm_term=ccswitch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "ark_codingplan",
      "https://ark.cn-beijing.volces.com/api/coding/v3",
      "ark-code-latest",
    ),
    // ⚠️ Billing red line (official warning): Coding Plan must use
    // /api/coding/v3; the pay-as-you-go endpoint /api/v3 does not consume plan
    // quota and is billed separately by usage, and Agent Plan's /api/plan/v3 is
    // another subscription. Neither must ever be mixed into the candidates
    endpointCandidates: ["https://ark.cn-beijing.volces.com/api/coding/v3"],
    // Official Codex doc (volcengine.com/docs/82379/2556056, updated 2026-07):
    // Coding Plan /api/coding/v3 supports the Responses API
    // (wire_api=responses), no routing takeover conversion needed
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "ark-code-latest",
        displayName: "Ark Code Latest",
        contextWindow: 256000,
        // Same as Agent Plan: the official Codex doc pins the three levels
        // low/medium/high
        reasoningLevels: ["low", "medium", "high"],
      },
    ]),
    category: "cn_official",
    isPartner: true,
    partnerPromotionKey: "volcengine_codingplan",
    icon: "huoshan",
    iconColor: "#3370FF",
  },
  {
    name: "BytePlus",
    websiteUrl:
      "https://www.byteplus.com/en/product/modelark?utm_campaign=hw&utm_content=ccswitch&utm_medium=devrel_tool_web&utm_source=OWO&utm_term=ccswitch",
    apiKeyUrl:
      "https://www.byteplus.com/en/product/modelark?utm_campaign=hw&utm_content=ccswitch&utm_medium=devrel_tool_web&utm_source=OWO&utm_term=ccswitch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "byteplus",
      "https://ark.ap-southeast.bytepluses.com/api/coding/v3",
      "ark-code-latest",
    ),
    endpointCandidates: [
      "https://ark.ap-southeast.bytepluses.com/api/coding/v3",
    ],
    // International site verified (surveyed 2026-08-15): the base_url of the
    // standard config.toml in the BytePlus official Codex integration doc
    // (docs.byteplus.com/en/docs/ModelArk/2556056) is this endpoint with
    // wire_api="responses", and the OpenCode doc also states that Responses is
    // preferred, so switch to native direct, matching both Volcengine Plans of
    // the China site
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "ark-code-latest",
        displayName: "Ark Code Latest",
        contextWindow: 256000,
        // The official Codex doc limits model_reasoning_effort to
        // low/medium/high, cross-confirmed with the four docs for the
        // same-named models on the China site. ⚠️ Inherent uncertainty of the
        // auto routing alias: the official docs state that when routed to
        // glm-5-2-260617, low/medium are treated as equivalent to high
        reasoningLevels: ["low", "medium", "high"],
      },
    ]),
    category: "cn_official",
    isPartner: true,
    partnerPromotionKey: "byteplus",
    icon: "byteplus",
    iconColor: "#3370FF",
  },
  {
    name: "Volcengine Doubao",
    family: "volcengine",
    planKey: "payg",
    nameKey: "providerForm.presets.doubaoseed",
    websiteUrl:
      "https://console.volcengine.com/ark/region:ark+cn-beijing/apiKey?apikey=%7B%7D&utm_campaign=hw&utm_content=ccswitch&utm_medium=devrel_tool_web&utm_source=OWO&utm_term=ccswitch",
    apiKeyUrl:
      "https://console.volcengine.com/ark/region:ark+cn-beijing/apiKey?apikey=%7B%7D&utm_campaign=hw&utm_content=ccswitch&utm_medium=devrel_tool_web&utm_source=OWO&utm_term=ccswitch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "doubaoseed",
      "https://ark.cn-beijing.volces.com/api/v3",
      "doubao-seed-2-1-pro-260628",
    ),
    endpointCandidates: ["https://ark.cn-beijing.volces.com/api/v3"],
    // The Volcengine Ark main data plane /api/v3 natively supports the
    // Responses API (/api/v3/responses), no routing takeover conversion needed
    apiFormat: "openai_responses",
    // No official catalog: synthesize a MiMo-style one (editing via
    // shell_command, no freeform apply_patch), so that Codex direct shows the
    // model and the gateway does not reject custom tools
    modelCatalog: modelCatalog([
      {
        model: "doubao-seed-2-1-pro-260628",
        displayName: "Doubao Seed 2.1 Pro",
        contextWindow: 262144,
        // The four generic levels this model has no restriction on, from the
        // 7-value enum of the Ark deep thinking doc (82379/1449737); none/xhigh
        // are glm-5-2 only, and the deepseek list for max is marked as
        // Responses support pending. minimal = Ark's "turn thinking off and
        // answer directly" level; the official docs name this model's server
        // default as high
        reasoningLevels: ["minimal", "low", "medium", "high"],
      },
    ]),
    category: "cn_official",
    isPartner: true,
    partnerPromotionKey: "doubaoseed",
    icon: "doubao",
    iconColor: "#3370FF",
  },
  {
    name: "SiliconFlow",
    family: "siliconflow",
    regionKey: "cn",
    websiteUrl: "https://siliconflow.cn",
    apiKeyUrl: "https://cloud.siliconflow.cn/i/YflgU2Ve",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "siliconflow",
      "https://api.siliconflow.cn/v1",
      "deepseek-ai/DeepSeek-V4-Flash",
    ),
    endpointCandidates: ["https://api.siliconflow.cn/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // M2.5 in China went offline on 2026-09-11; the V4 Flash currently
      // available on siliconflow.cn/models is version 0731. The platform Chat
      // API only distinguishes high/max, so the original vendor's levels cannot
      // be copied as is:
      // https://docs.siliconflow.cn/docs/api/chat-completions-post
      {
        model: "deepseek-ai/DeepSeek-V4-Flash",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["high", "max"],
        defaultReasoningLevel: "high",
      },
    ]),
    // Explicitly override the platform's old supportsEffort:false inference, so
    // that the two levels in the catalog are actually sent.
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "enable_thinking",
      effortParam: "reasoning_effort",
      effortValueMode: "deepseek",
      outputFormat: "reasoning_content",
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "siliconflow",
    icon: "siliconflow",
    iconColor: "#6E29F6",
  },
  {
    name: "SiliconFlow en",
    family: "siliconflow",
    regionKey: "intl",
    websiteUrl: "https://siliconflow.com",
    apiKeyUrl: "https://cloud.siliconflow.cn/i/YflgU2Ve",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "siliconflow_en",
      "https://api.siliconflow.com/v1",
      "MiniMaxAI/MiniMax-M3",
    ),
    endpointCandidates: ["https://api.siliconflow.com/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Surveyed 2026-08-15: M2.7 was never listed on SiliconFlow; the .com
      // site switched to M3 (official page 1M window = 1049K tokens; the .cn
      // site has no M3, do not mix them). The SiliconFlow platform switch is
      // the enable_thinking boolean (backend inference by platform as
      // fallback); M3 can turn thinking off → two states
      {
        model: "MiniMaxAI/MiniMax-M3",
        displayName: "MiniMax M3",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
    ]),
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "siliconflow",
    icon: "siliconflow",
    iconColor: "#000000",
  },
  {
    name: "A6API",
    websiteUrl: "https://www.a6api.com",
    apiKeyUrl: "https://a6api.com/register?aff=AqNr",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "a6api",
      "https://api.a6api.com/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://api.a6api.com/v1"],
    isPartner: true,
    partnerPromotionKey: "a6api",
    icon: "a6api",
  },
  {
    name: "Compshare",
    family: "compshare",
    planKey: "payg",
    nameKey: "providerForm.presets.ucloud",
    websiteUrl: "https://www.compshare.cn",
    apiKeyUrl:
      "https://www.compshare.cn/coding-plan?ytag=GPU_YY_YX_git_cc-switch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "compshare",
      "https://api.modelverse.cn/v1",
      "gpt-6-astra",
    ),
    endpointCandidates: ["https://api.modelverse.cn/v1"],
    category: "aggregator",
    isPartner: true, // Partner
    partnerPromotionKey: "ucloud", // Promotion message i18n key
    icon: "ucloud",
    iconColor: "#000000",
  },
  {
    name: "Compshare Coding Plan",
    family: "compshare",
    planKey: "codingPlan",
    nameKey: "providerForm.presets.ucloudCoding",
    websiteUrl: "https://www.compshare.cn",
    apiKeyUrl:
      "https://www.compshare.cn/coding-plan?ytag=GPU_YY_YX_git_cc-switch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "compshare_coding",
      "https://cp.compshare.cn/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://cp.compshare.cn/v1"],
    category: "aggregator",
    isPartner: true, // Partner
    partnerPromotionKey: "ucloud", // Promotion message i18n key (reused)
    icon: "ucloud",
    iconColor: "#000000",
  },
  {
    name: "CCSub",
    websiteUrl: "https://www.ccsub.net",
    apiKeyUrl: "https://www.ccsub.net/register?ref=Y6Z8DXEA",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "ccsub",
      "https://www.ccsub.net/v1",
      "gpt-6-astra",
    ),
    endpointCandidates: ["https://www.ccsub.net/v1"],
    isPartner: true,
    partnerPromotionKey: "ccsub",
    icon: "ccsub",
  },
  {
    name: "SSSAiCode",
    websiteUrl: "https://sssaicodeapi.com",
    apiKeyUrl: "https://sssaicodeapi.com/register?ref=DCP0SM",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "sssaicode",
      "https://node-hk.sssaicodeapi.com/api/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://node-hk.sssaicodeapi.com/api/v1",
      "https://node-hk.sssaiapi.com/api/v1",
      "https://node-cf.sssaicodeapi.com/api/v1",
    ],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "sssaicode", // Promotion message i18n key
    icon: "sssaicode",
    iconColor: "#000000",
  },
  {
    name: "SoleAPI",
    websiteUrl: "https://soleapi.com",
    apiKeyUrl: "https://soleapi.com/r/ccswitch",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "soleapi",
      "https://soleapi.com/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://soleapi.com/v1"],
    isPartner: true,
    partnerPromotionKey: "soleapi",
    icon: "soleapi",
  },
  {
    name: "Micu",
    websiteUrl: "https://www.micuapi.ai",
    apiKeyUrl: "https://www.micuapi.ai/register?aff=aOYQ",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "micu",
      "https://www.micuapi.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://www.micuapi.ai/v1"],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "micu", // Promotion message i18n key
    icon: "micu",
    iconColor: "#000000",
  },
  {
    name: "RightCode",
    websiteUrl: "https://www.rightapi.ai",
    apiKeyUrl: "https://www.rightapi.ai/register?aff=CCSWITCH",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "rightcode",
      "https://www.rightapi.ai/codex/v1",
      "gpt-5.6-sol",
    ),
    category: "third_party",
    isPartner: true,
    partnerPromotionKey: "rightcode",
    icon: "rc",
    iconColor: "#E96B2C",
  },
  {
    name: "Cubence",
    websiteUrl: "https://cubence.com",
    apiKeyUrl: "https://cubence.com/signup?code=CCSWITCH&source=ccs",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "cubence",
      "https://api.cubence.com/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://api.cubence.com/v1",
      "https://api-cf.cubence.com/v1",
      "https://api-dmit.cubence.com/v1",
      "https://api-bwg.cubence.com/v1",
    ],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "cubence", // Promotion message i18n key
    icon: "cubence",
    iconColor: "#000000",
  },
  {
    name: "CrazyRouter",
    websiteUrl: "https://www.crazyrouter.com",
    apiKeyUrl: "https://www.crazyrouter.com/register?aff=OZcm&ref=cc-switch",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "crazyrouter",
      "https://cn.crazyrouter.com/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://cn.crazyrouter.com/v1"],
    isPartner: true,
    partnerPromotionKey: "crazyrouter",
    icon: "crazyrouter",
    iconColor: "#000000",
  },
  {
    name: "DMXAPI",
    websiteUrl: "https://www.dmxapi.cn",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "dmxapi",
      "https://www.dmxapi.cn/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://www.dmxapi.cn/v1"],
    isPartner: true, // Partner
    partnerPromotionKey: "dmxapi", // Promotion message i18n key
    icon: "dmxapi",
  },
  {
    name: "SudoCode.chat",
    family: "sudocode",
    websiteUrl: "https://sudocode.chat",
    apiKeyUrl:
      "https://sudocode.chat/sign-up?aff=CC-SWITCH&utm_source=cc-switch&utm_medium=sponsor&utm_campaign=ccswitch",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: `model_provider = "custom"
model = "gpt-5.6-sol"
review_model = "gpt-5.6-sol"
model_reasoning_effort = "high"
disable_response_storage = true

[model_providers.custom]
name = "SudoCode"
base_url = "https://api.sudocode.chat/v1"
wire_api = "responses"
requires_openai_auth = true`,
    endpointCandidates: [
      "https://api.sudocode.chat/v1",
      "https://api.sudorelay.com/v1",
    ],
    apiFormat: "openai_responses",
    isPartner: true,
    partnerPromotionKey: "sudocode",
    icon: "sudocode",
  },
  {
    name: "SudoCode.us",
    family: "sudocode",
    websiteUrl: "https://sudocode.us",
    apiKeyUrl: "https://sudocode.us",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: `model_provider = "custom"
model = "gpt-5.6-sol"
review_model = "gpt-5.6-sol"
model_reasoning_effort = "high"
disable_response_storage = true
model_verbosity = "high"

[model_providers.custom]
name = "sudocode"
base_url = "https://sudocode.us/v1"
wire_api = "responses"
requires_openai_auth = true`,
    endpointCandidates: ["https://sudocode.us/v1", "https://sudocode.run/v1"],
    apiFormat: "openai_responses",
    isPartner: true,
    icon: "sudocode-us",
  },
  {
    name: "XycAi",
    websiteUrl: "https://xycai.us",
    apiKeyUrl: "https://xycai.us/register?aff=Uhu9",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "xycai",
      "https://apicdn.xycai.us/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://apicdn.xycai.us/v1",
      "https://apicdn.xyc.ai/v1",
    ],
    isPartner: true,
    partnerPromotionKey: "xycai",
    icon: "xycai",
  },
  // ===== Non-sponsor presets: the app display is sorted by display name, so
  // file order here does not affect display =====
  {
    name: "Tu-zi",
    nameKey: "providerForm.presets.tuzi",
    websiteUrl: "https://api.tu-zi.com",
    apiKeyUrl: "https://api.tu-zi.com/token",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "tuzi",
      "https://api.tu-zi.com/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://api.tu-zi.com/v1",
      "https://api.ourzhishi.top/v1",
      "https://api.sydney-ai.com/v1",
      "https://apicdn.tu-zi.com/v1",
    ],
    icon: "tuzi",
  },
  {
    name: "Amux",
    websiteUrl: "https://amux.ai",
    apiKeyUrl: "https://amux.ai",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "amux",
      "https://api.amux.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://api.amux.ai/v1"],
    icon: "amux",
  },
  {
    name: "AtlasCloud",
    websiteUrl: "https://www.atlascloud.ai/console/coding-plan",
    apiKeyUrl: "https://www.atlascloud.ai/console/coding-plan",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: `model_provider = "custom"
model = "zai-org/glm-5.2"
disable_response_storage = true

[model_providers.custom]
name = "AtlasCloud"
base_url = "https://api.atlascloud.ai/v1"
wire_api = "responses"
requires_openai_auth = true`,
    endpointCandidates: ["https://api.atlascloud.ai/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // The latest GLM currently in Coding Plan is 5.2 (2026-09-10); the 5.3 in
      // the pay-as-you-go catalog is not in the plan. Windows come from
      // https://api.atlascloud.ai/v1/models.
      {
        model: "zai-org/glm-5.2",
        displayName: "GLM 5.2",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
    ]),
    // The platform has not confirmed the thinking switch / effort contract of
    // this model; the single level only means thinking mode, overridden
    // explicitly so the backend does not inject the original vendor's thinking
    // field based on the GLM model name.
    codexChatReasoning: {
      supportsThinking: false,
      supportsEffort: false,
      thinkingParam: "none",
      effortParam: "none",
      outputFormat: "reasoning_content",
    },
    icon: "atlascloud",
  },
  {
    // The platform docs only mention chat/completions and messages; probing
    // shows /v1/responses is a real route (unknown paths return 404, this path
    // returns 401 for missing auth), so the GPT family connects directly with
    // native Responses.
    name: "Soshow",
    websiteUrl: "https://aimarket.so-show.com",
    apiKeyUrl: "https://aimarket.so-show.com/workbench/access-key",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "soshow",
      "https://maas.so-show.com/v1",
      "gpt-5.6-sol",
    ),
    icon: "soshow",
  },
  {
    name: "Azure OpenAI",
    websiteUrl:
      "https://learn.microsoft.com/en-us/azure/ai-foundry/openai/how-to/codex",
    category: "third_party",
    isOfficial: true,
    auth: generateThirdPartyAuth(""),
    config: `model_provider = "custom"
model = "gpt-5.6-sol"
model_reasoning_effort = "high"
disable_response_storage = true

[model_providers.custom]
name = "Azure OpenAI"
base_url = "https://YOUR_RESOURCE_NAME.openai.azure.com/openai"
env_key = "OPENAI_API_KEY"
query_params = { "api-version" = "2025-04-01-preview" }
wire_api = "responses"
requires_openai_auth = true`,
    endpointCandidates: ["https://YOUR_RESOURCE_NAME.openai.azure.com/openai"],
    theme: {
      icon: "codex",
      backgroundColor: "#0078D4",
      textColor: "#FFFFFF",
    },
    icon: "azure",
    iconColor: "#0078D4",
  },
  {
    name: "DeepSeek",
    websiteUrl: "https://platform.deepseek.com",
    apiKeyUrl: "https://platform.deepseek.com/api_keys",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "deepseek",
      "https://api.deepseek.com",
      "deepseek-flash",
    ),
    endpointCandidates: ["https://api.deepseek.com"],
    // DeepSeek's official Codex doc (api-docs.deepseek.com →
    // agent_integrations/codex): the current official recommendation is
    // deepseek-flash (V4.1 Flash); the old v4-flash alias remains supported by
    // the backend. deepseek-flash is native Responses (wire_api=responses to
    // its own base_url), no routing takeover conversion needed. The backend
    // mirrors the official models.json directly by the deepseek.com host
    // (freeform apply_patch + GPT-5 harness + low/high/max thinking levels,
    // needs codex >= 0.144.0); only the row list and display names are kept
    // here. Levels copied from the official catalog (low/high/max, default
    // high; rechecked 2026-08-15, flash/pro byte-identical): per-row values
    // override the official mirror, so sync here when DeepSeek's official
    // catalog changes (Jason decided on 2026-08-15: visibility in the form
    // outweighs the risk of a stale snapshot, "未设置" (not set) is more
    // misleading)
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "deepseek-flash",
        displayName: "DeepSeek V4.1 Flash",
        inputModalities: ["text", "image"],
        contextWindow: 1048576,
        reasoningLevels: ["low", "high", "max"],
      },
      // pro got Responses/Codex integration in 2026-08 (its official catalog
      // entry differs from flash only in priority)
      {
        model: "deepseek-v4-pro",
        displayName: "DeepSeek V4 Pro",
        inputModalities: ["text"],
        contextWindow: 1048576,
        reasoningLevels: ["low", "high", "max"],
      },
    ]),
    category: "cn_official",
    icon: "deepseek",
    iconColor: "#1E88E5",
  },
  {
    name: "Zhipu GLM",
    family: "zhipu",
    regionKey: "cn",
    websiteUrl: "https://open.bigmodel.cn",
    apiKeyUrl: "https://www.bigmodel.cn/claude-code?ic=RRVJPB5SII",
    auth: generateThirdPartyAuth(""),
    // Zhipu keeps three separate endpoints
    // (docs.bigmodel.cn/cn/coding-plan/tool/others): Anthropic /api/anthropic,
    // OpenAI Chat /api/coding/paas/v4, OpenAI Responses /api/v1, and states
    // that "configuring the wrong endpoint will make the GLM Coding Plan quota
    // unusable". Codex direct sends the Responses wire, so base_url must be
    // /api/v1; /responses on the Chat endpoint is a strict old gateway (rejects
    // type=custom tools → the 400 of #6944)
    config: generateThirdPartyConfig(
      "zhipu_glm",
      "https://open.bigmodel.cn/api/v1",
      "glm-5.3",
    ),
    endpointCandidates: ["https://open.bigmodel.cn/api/v1"],
    // Official Codex integration page
    // (docs.bigmodel.cn/cn/coding-plan/tool/codex, checked 2026-09-04):
    // wire_api=responses to its own /api/v1, native direct like MiMo/MiniMax →
    // NativeResponses profile (editing via shell_command, no freeform
    // apply_patch; although the official catalog declares freeform, keep the
    // conservative definition until verified on a real device, and do not
    // introduce a 400 risk)
    apiFormat: "openai_responses",
    // Levels/context/modalities copied from the official models.json: glm-5.3
    // low/high/max, default max; glm-5-turbo has empty official levels and
    // default max. cc-switch cannot express empty levels (the fallback would
    // give the template's none/high, and under native direct none has no
    // conversion layer to catch it and would be sent as is to a strict
    // gateway), so it is collapsed into the single level max per the official
    // default. Both models are text-only with parallel tool calls true.
    // glm-5.3-flash is the exception: the official Codex models.json does not
    // include it yet (checked 2026-09-26); the basis is the model page
    // docs.bigmodel.cn/cn/guide/models/vlm/glm-5.3-flash: natively multimodal,
    // 1M context, "text parameters consistent with GLM-5.3", and fully open in
    // GLM Coding Plan; levels and parallel tool calls are matched to glm-5.3
    // accordingly. The preset ships this row so users do not have to rename the
    // glm-5.3 row to flash (renaming would also inherit that row's hidden
    // ["text"] declaration, making Codex block images, see #7688).
    modelCatalog: modelCatalog([
      {
        model: "glm-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "max",
      },
      {
        model: "glm-5.3-flash",
        displayName: "GLM-5.3-Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "max",
      },
      {
        model: "glm-5-turbo",
        displayName: "GLM-5-Turbo",
        contextWindow: 204800,
        inputModalities: ["text"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["max"],
      },
    ]),
    category: "cn_official",
    icon: "zhipu",
    iconColor: "#0F62FE",
  },
  {
    name: "Zhipu GLM en",
    family: "zhipu",
    regionKey: "intl",
    websiteUrl: "https://z.ai",
    apiKeyUrl: "https://z.ai/subscribe?ic=8JVLJQFSKB",
    auth: generateThirdPartyAuth(""),
    // International site, same as above (docs.z.ai/devpack/tool/others +
    // devpack/tool/codex, checked 2026-09-04): Responses endpoint /api/v1, the
    // official models.json lists only glm-5.3. glm-5.3-flash same as the China
    // site: based on the international model page
    // docs.z.ai/guides/vlm/glm-5.3-flash (Coding Plan also fully open), not yet
    // in models.json (checked 2026-09-26)
    config: generateThirdPartyConfig(
      "zhipu_glm_en",
      "https://api.z.ai/api/v1",
      "glm-5.3",
    ),
    endpointCandidates: ["https://api.z.ai/api/v1"],
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "glm-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "max",
      },
      {
        model: "glm-5.3-flash",
        displayName: "GLM-5.3-Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "max",
      },
    ]),
    category: "cn_official",
    icon: "zhipu",
    iconColor: "#0F62FE",
  },
  {
    name: "Baidu Qianfan",
    family: "baidu-qianfan",
    planKey: "payg",
    websiteUrl: "https://cloud.baidu.com/product/qianfan_modelbuilder",
    apiKeyUrl:
      "https://console.bce.baidu.com/qianfan/ais/console/applicationConsole/application",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qianfan",
      "https://qianfan.baidubce.com/v2",
      "deepseek-v4-pro",
    ),
    // General pay-as-you-go Responses:
    // cloud.baidu.com/doc/qianfan-docs/s/4mi400l1m. Separate from the dedicated
    // keys/quota of /v2/coding and /v2/tokenplan/personal; they are not
    // candidates for each other.
    endpointCandidates: ["https://qianfan.baidubce.com/v2"],
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      // For now only include the two V4 models on the official Responses
      // support list, with the 1M window of the Qianfan deployment. Text-only;
      // does not inherit original DeepSeek's behavior of upgrading the old
      // Flash alias to a vision model. high matches the generated config; do
      // not treat the Chat thinking switch as Responses none.
      {
        model: "deepseek-v4-pro",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
      {
        model: "deepseek-v4-flash",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
    ]),
    category: "cn_official",
    icon: "baidu",
    iconColor: "#2932E1",
  },
  {
    name: "Baidu Qianfan Coding Plan",
    family: "baidu-qianfan",
    planKey: "codingPlan",
    websiteUrl: "https://cloud.baidu.com/product/qianfan_modelbuilder",
    apiKeyUrl:
      "https://console.bce.baidu.com/qianfan/ais/console/applicationConsole/application",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qianfan_coding",
      "https://qianfan.baidubce.com/v2/coding",
      "qianfan-code-latest",
    ),
    endpointCandidates: ["https://qianfan.baidubce.com/v2/coding"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Two states (surveyed 2026-08-15): the official
      // thinking:{type:enabled/disabled} of Qianfan v2 covers the six main
      // Coding Plan models, and the official OpenCode integration doc sends
      // this field to minimax-m2.5/glm-5/kimi-k2.5 on /v2/coding as usual. ⚠️
      // Inherent flaw of aliases: when the console resolves qianfan-code-latest
      // to ernie-4.5-turbo, none does not really turn thinking off
      {
        model: "qianfan-code-latest",
        displayName: "Qianfan Code Latest",
        contextWindow: 131072,
        reasoningLevels: ["none", "high"],
      },
    ]),
    // Official top-level parameter of the Qianfan v2 Chat API (same shape as
    // Zhipu); the platform "ignores unsupported parameters without error"
    // (stated officially in several places), so when the alias resolves to an
    // unlisted model it just has no effect, no 400
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: false,
      thinkingParam: "thinking",
      effortParam: "none",
      outputFormat: "reasoning_content",
    },
    category: "cn_official",
    icon: "baidu",
    iconColor: "#2932E1",
  },
  {
    // Token Plan personal edition: on sale since 2026-07-13 in place of Coding
    // Plan (new Coding Plan purchases stopped, existing ones usable until
    // expiry, so the old preset above is kept). No alias mechanism, real model
    // ids are specified directly; the official Codex integration guide omits
    // wire_api = chat by default, so it goes through local routing like Coding
    // Plan. The API Key is the subscription page's dedicated key (not a general
    // app key)
    name: "Baidu Qianfan Token Plan",
    family: "baidu-qianfan",
    planKey: "tokenPlan",
    websiteUrl: "https://cloud.baidu.com/product/codingplan.html",
    apiKeyUrl: "https://console.bce.baidu.com/qianfan/resource/token-plan",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qianfan_tokenplan",
      "https://qianfan.baidubce.com/v2/tokenplan/personal",
      "deepseek-v4-pro",
    ),
    endpointCandidates: ["https://qianfan.baidubce.com/v2/tokenplan/personal"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Lineup and order = Token Plan personal edition doc (version
      // 2026-08-14); ernie-5.1 is officially marked to go offline on 8/20 and
      // is not included. Windows = the definition on the Qianfan platform model
      // list page (version 2026-08-06; glm-5.1 double-confirmed with the
      // official OpenCode integration page's 198000)
      {
        // The DeepSeek V4 hosted by Qianfan Token Plan is a text-only
        // deployment (the Coding Plan doc explicitly says "image understanding
        // is not supported yet", attaching an image returns 400), unlike the
        // official endpoint which routes v4-flash to the vision-capable V4.1
        // Flash. Declare text-only explicitly, do not rely on the global list
        // (#7283 follow-up)
        model: "deepseek-v4-pro",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        // thinking + reasoning_effort, a model on both official lists: none =
        // thinking off, high/max = the only two real depths officially. No
        // default declared: the platform officially sets max automatically for
        // complex Agent requests (the fallback result), and pinning high
        // explicitly would instead suppress that platform behavior
        reasoningLevels: ["none", "high", "max"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-flash",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high", "max"],
        inputModalities: ["text"],
      },
      {
        // No separate entry in the platform model list and not on either
        // thinking list: window filled the same as v4-flash, and no levels are
        // invented without evidence
        model: "deepseek-v4-flash-0731",
        displayName: "DeepSeek V4 Flash 0731",
        contextWindow: 1048576,
        inputModalities: ["text"],
      },
      {
        // The Qianfan platform marks 1M (≠ the 200K definition of Zhipu's own
        // coding endpoint; the window is a property of the platform
        // deployment); not on the thinking list (version 2026-05-27), so no
        // levels are set
        model: "glm-5.2",
        displayName: "GLM-5.2",
        contextWindow: 1048576,
      },
      {
        model: "glm-5.1",
        displayName: "GLM-5.1",
        contextWindow: 198000,
        // On the thinking list, and the official OpenCode integration page
        // sends thinking:{type:"enabled"} to it first-hand on the Token Plan
        // endpoint → real two states
        reasoningLevels: ["none", "high"],
      },
      {
        // Not on the thinking list, so no levels are set
        model: "kimi-k2.6",
        displayName: "Kimi K2.6",
        contextWindow: 262144,
      },
    ]),
    // Difference from Coding Plan: supportsEffort is enabled here. Coding Plan
    // stays false because the alias leaves it unknown who it resolves to; the
    // Token Plan catalog consists entirely of explicit models, and the default
    // model deepseek-v4-pro is on the official reasoning_effort list (the list
    // has only v4-pro/v4-flash, with only the levels high/max).
    // effortValueMode:"deepseek" (max/xhigh/ultra→max, others→high) matches
    // Qianfan's official backward compatibility mapping (low/medium→high,
    // xhigh→max) word for word; unlisted models receiving reasoning_effort
    // "ignore it without error" per the platform's explicit statement, which is
    // harmless
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "thinking",
      effortParam: "reasoning_effort",
      effortValueMode: "deepseek",
      outputFormat: "reasoning_content",
    },
    category: "cn_official",
    icon: "baidu",
    iconColor: "#2932E1",
  },
  {
    name: "千问AI平台",
    family: "qianwen",
    planKey: "payg",
    websiteUrl: "https://platform.qianwenai.com/?utm_content=g_20000002971",
    apiKeyUrl:
      "https://platform.qianwenai.com/home/api-keys?utm_content=g_20000002972",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qianwenai",
      "https://dashscope.aliyuncs.com/compatible-mode/v1",
      "qwen3.8-max",
    ),
    endpointCandidates: ["https://dashscope.aliyuncs.com/compatible-mode/v1"],
    // DashScope natively supports the OpenAI Responses API
    // (/compatible-mode/v1/responses, same base_url), no routing takeover
    // conversion needed
    apiFormat: "openai_responses",
    // Levels and windows copied from the official Codex
    // model-catalog.local.json. That metadata section does not distinguish
    // plans; pay-as-you-go and Token Plan use the same one (the qwen3.8 family
    // only accepts low/medium/xhigh, default xhigh; there is no high level, do
    // not fill it in to the usual four)
    modelCatalog: modelCatalog([
      {
        model: "qwen3.8-max",
        displayName: "Qwen3.8 Max",
        contextWindow: 983616,
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
      // Open-weight models on the official Responses support list (2026-09-15).
      // Model pages model-studio/qwen3-8-2-4t-a95b and qwen3-8-27b: total
      // window 1000000, max input in thinking mode 983616; 2.4T is text-only,
      // 27B supports images/video. HF model card: effort low/medium/xhigh
      // (default xhigh), 2.4T cannot turn thinking off. Added only to the
      // pay-as-you-go platform; available models are limited by region and
      // plan, so not copied to Token Plan.
      {
        model: "qwen3.8-2.4t-a95b",
        displayName: "Qwen3.8 2.4T A95B",
        contextWindow: 983616,
        inputModalities: ["text"],
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
      {
        model: "qwen3.8-27b",
        displayName: "Qwen3.8 27B",
        contextWindow: 983616,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
    ]),
    category: "cn_official",
    icon: "qianwenai",
    iconColor: "#624AFF",
  },
  {
    name: "千问AI平台 Token Plan",
    family: "qianwen",
    planKey: "tokenPlan",
    websiteUrl:
      "https://platform.qianwenai.com/pricing/token-plan?utm_content=g_20000002977",
    apiKeyUrl:
      "https://platform.qianwenai.com/home/api-keys?utm_content=g_20000002978",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qianwenai_token_plan",
      "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
      "qwen3.8-max",
    ),
    endpointCandidates: [
      "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
    ],
    apiFormat: "openai_responses",
    // Levels and windows copied from the official Codex model-catalogs.json
    // (the qwen3.8 family only accepts low/medium/xhigh, default xhigh; there
    // is no high level, do not fill it in to the usual four)
    modelCatalog: modelCatalog([
      {
        model: "qwen3.8-max",
        displayName: "Qwen3.8 Max",
        contextWindow: 983616,
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
      {
        model: "qwen3.8-flash",
        displayName: "Qwen3.8 Flash",
        contextWindow: 983616,
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
    ]),
    category: "cn_official",
    icon: "qianwenai",
    iconColor: "#624AFF",
  },
  // ===== QwenCloud (DashScope international site) =====
  // A separate site from the China entry above: domain, console and keys are
  // not interchangeable. Pay-as-you-go and Token Plan use native Responses at
  // /compatible-mode/v1.
  {
    name: "QwenCloud",
    family: "qwencloud",
    planKey: "payg",
    websiteUrl: "https://home.qwencloud.com/?utm_content=g_20000002974",
    apiKeyUrl: "https://home.qwencloud.com/api-keys?utm_content=g_20000002975",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qwencloud",
      "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
      "qwen3.8-max",
    ),
    endpointCandidates: [
      "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
    ],
    apiFormat: "openai_responses",
    // Levels and windows copied from the official Codex model-catalogs.json
    // (the qwen3.8 family only accepts low/medium/xhigh, default xhigh; there
    // is no high level, do not fill it in to the usual four)
    modelCatalog: modelCatalog([
      {
        model: "qwen3.8-max",
        displayName: "Qwen3.8 Max",
        contextWindow: 983616,
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
      {
        model: "qwen3.8-flash",
        displayName: "Qwen3.8 Flash",
        contextWindow: 983616,
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
      {
        model: "qwen3.7-max",
        displayName: "Qwen3.7 Max",
        contextWindow: 1000000,
        inputModalities: ["text"],
      },
      // Open-weight models on the official Responses support list (2026-09-15).
      // Model pages model-studio/qwen3-8-2-4t-a95b and qwen3-8-27b: total
      // window 1000000, max input in thinking mode 983616; 2.4T is text-only,
      // 27B supports images/video. HF model card: effort low/medium/xhigh
      // (default xhigh), 2.4T cannot turn thinking off. Added only to the
      // pay-as-you-go platform; available models are limited by region and
      // plan, so not copied to Token Plan.
      {
        model: "qwen3.8-2.4t-a95b",
        displayName: "Qwen3.8 2.4T A95B",
        contextWindow: 983616,
        inputModalities: ["text"],
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
      {
        model: "qwen3.8-27b",
        displayName: "Qwen3.8 27B",
        contextWindow: 983616,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
    ]),
    category: "cn_official",
    icon: "qwencloud",
    iconColor: "#6336E7",
  },
  {
    name: "QwenCloud For Coding",
    family: "qwencloud",
    planKey: "coding",
    websiteUrl: "https://www.qwencloud.com",
    apiKeyUrl: "https://home.qwencloud.com/api-keys",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qwencloud_coding",
      "https://coding-intl.dashscope.aliyuncs.com/v1",
      "qwen3.7-plus",
    ),
    endpointCandidates: ["https://coding-intl.dashscope.aliyuncs.com/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      {
        model: "qwen3.7-plus",
        displayName: "Qwen3.7 Plus",
        contextWindow: 1000000,
      },
      {
        model: "qwen3.6-plus",
        displayName: "Qwen3.6 Plus",
        contextWindow: 1000000,
      },
      {
        model: "qwen3-coder-plus",
        displayName: "Qwen3 Coder Plus",
        contextWindow: 131072,
        inputModalities: ["text"],
      },
    ]),
    category: "cn_official",
    icon: "qwencloud",
    iconColor: "#6336E7",
  },
  {
    name: "QwenCloud Token Plan",
    family: "qwencloud",
    planKey: "tokenPlan",
    websiteUrl:
      "https://www.qwencloud.com/pricing/token-plan?utm_content=g_20000002980",
    apiKeyUrl: "https://home.qwencloud.com/api-keys?utm_content=g_20000002981",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "qwencloud_token_plan",
      "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
      "qwen3.8-max",
    ),
    endpointCandidates: [
      "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
    ],
    apiFormat: "openai_responses",
    // Levels and windows copied from the official Codex model-catalogs.json
    // (the qwen3.8 family only accepts low/medium/xhigh, default xhigh; there
    // is no high level, do not fill it in to the usual four)
    modelCatalog: modelCatalog([
      {
        model: "qwen3.8-max",
        displayName: "Qwen3.8 Max",
        contextWindow: 983616,
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
      {
        model: "qwen3.8-flash",
        displayName: "Qwen3.8 Flash",
        contextWindow: 983616,
        supportsParallelToolCalls: false,
        reasoningLevels: ["low", "medium", "xhigh"],
        defaultReasoningLevel: "xhigh",
      },
      {
        model: "qwen3.7-max",
        displayName: "Qwen3.7 Max",
        contextWindow: 1000000,
        inputModalities: ["text"],
      },
    ]),
    category: "cn_official",
    icon: "qwencloud",
    iconColor: "#6336E7",
  },
  {
    name: "Tencent Hunyuan",
    family: "tencent",
    planKey: "payg",
    regionKey: "cn",
    websiteUrl: "https://cloud.tencent.com/product/tokenhub",
    apiKeyUrl: "https://console.cloud.tencent.com/tokenhub/apikey",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "hy3_tokenhub",
      "https://tokenhub.tencentmaas.com/v1",
      "hy3",
    ),
    // Official backup domain tencentmaas.cn (docs 1823/130078); the
    // international site tokenhub-intl is a different region, and API Keys do
    // not work across sites, so it is not a candidate
    endpointCandidates: [
      "https://tokenhub.tencentmaas.com/v1",
      "https://tokenhub.tencentmaas.cn/v1",
    ],
    // Tencent TokenHub official Codex doc
    // (cloud.tencent.com/document/product/1823/133532): hy3 native Responses
    // (wire_api=responses; the officially mandatory
    // disable_response_storage=true is already output by
    // generateThirdPartyConfig). ⚠️ A TokenHub API Key is required (Hy3 must be
    // ticked in the scope at creation); Coding Plan / Token Plan subscription
    // keys can only use their own /plan endpoints and do not work with this
    // preset's /v1. In requests with tools, the hy3 server automatically raises
    // reasoning_effort=low to high (Codex always sends tools), so a default of
    // high is the real behavior.
    apiFormat: "openai_responses",
    // No official catalog: synthesize a MiMo-style one (editing via
    // shell_command, no freeform apply_patch)
    modelCatalog: modelCatalog([
      {
        model: "hy3",
        displayName: "Hy3",
        contextWindow: 256000,
        // hy3 is not on the official list of image understanding models
        // (1823/136956), text-only
        inputModalities: ["text"],
        // The official level enum only has low/high (1823/131208 + the
        // open-weight chat template raises on other effort values); with tools,
        // low is raised to high by the server
        reasoningLevels: ["low", "high"],
      },
      {
        // Hunyuan guide (1300/80695): total window 1M, max input 960k, max
        // output 64k; filled by the max input definition (like Qwen's 983616);
        // deep thinking doc (1300/80637): reasoning_effort defaults to high and
        // supports none/high. Hy3 is kept as the default model.
        model: "hy4-preview",
        displayName: "Hy4 Preview",
        contextWindow: 960000,
        inputModalities: ["text"],
        reasoningLevels: ["none", "high"],
        defaultReasoningLevel: "high",
      },
      {
        model: "hy3-preview",
        displayName: "Hy3 Preview",
        contextWindow: 256000,
        inputModalities: ["text"],
        // Same as hy3: official enum low/high (1823/130930 interleaved thinking
        // mode doc)
        reasoningLevels: ["low", "high"],
      },
    ]),
    category: "cn_official",
    icon: "hunyuan",
    iconColor: "#0055E9",
  },
  {
    // Tencent Cloud Token Plan personal edition (1823/130060, version
    // 2026-08-21): the General and Hy series share one endpoint and API Key,
    // and the catalog merges both series; the call ID of Auto smart routing is
    // tc-code-latest. kimi-k2.5 is officially marked to go offline on
    // 2026-08-31 and is not included (still worked in a real-key test, discard
    // once expired). minimax-m2.5 is not in the plan doc's table, but
    // /plan/v3/models lists it and it works in a real-key test, so it is
    // included as is. Note this is a separate product line from the TokenHub
    // pay-as-you-go API market (line 1823, the /v1 endpoint of the Hunyuan
    // preset): subscription keys can only use the /plan endpoint, and TokenHub
    // keys do not work on /plan
    name: "Tencent Token Plan",
    family: "tencent",
    planKey: "tokenPlan",
    regionKey: "cn",
    websiteUrl: "https://cloud.tencent.com/product/tokenhub",
    apiKeyUrl: "https://console.cloud.tencent.com/tokenhub/tokenplan",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "tencent_token_plan",
      "https://api.lkeap.cloud.tencent.com/plan/v3",
      "tc-code-latest",
    ),
    endpointCandidates: ["https://api.lkeap.cloud.tencent.com/plan/v3"],
    // Token Plan only provides Chat Completions; Codex needs local routing
    // conversion
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Lineup = personal edition doc (version 2026-08-21) + /models tests;
      // windows = the definition on the platform model list page (intl
      // 1300/78934, version 2026-08-28). Thinking levels all tested with a real
      // key (2026-08-31): the thinking switch really takes effect for
      // tc-code-latest/deepseek/GLM/hy3; minimax-m2.5/m2.7 cannot turn it off
      // (the parameter is silently ignored, not an error), so only high is
      // listed, to prevent a fake level where "none is chosen but it still
      // thinks"
      {
        model: "tc-code-latest",
        displayName: "Auto",
        // The window of Auto is given only by the official OpenClaw integration
        // page (1823/130062, 1300/81503): 196608; if unset, the backend falls
        // back to the 128K default
        contextWindow: 196608,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "deepseek-v4-flash-202605",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "deepseek-v4-pro-202606",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "minimax-m2.7",
        displayName: "MiniMax M2.7",
        contextWindow: 200000,
        reasoningLevels: ["high"],
      },
      {
        model: "glm-5",
        displayName: "GLM-5",
        contextWindow: 200000,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "glm-5.1",
        displayName: "GLM-5.1",
        contextWindow: 200000,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "glm-5.2",
        displayName: "GLM-5.2",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      // Hy Token Plan series (shares endpoint and key with the General series);
      // hy3-preview calls are automatically routed to hy3 (official
      // announcement); text-only (hy3 is not on the 1823/136956 list)
      {
        model: "hy3",
        displayName: "Hy3",
        contextWindow: 256000,
        inputModalities: ["text"],
        reasoningLevels: ["none", "high"],
      },
      {
        model: "hy3-preview",
        displayName: "Hy3 Preview",
        contextWindow: 256000,
        inputModalities: ["text"],
        reasoningLevels: ["none", "high"],
      },
    ]),
    // Tested with a real key (2026-08-31): the thinking parameter really takes
    // effect on the /plan endpoint (both on and off verified; thinking doc
    // 1300/80637 covers /plan); reasoning_effort is tolerated by all models
    // without error (including the default high). effortValueMode not declared
    // = passthrough; the level range is already limited to the tested-safe set
    // by each model's reasoningLevels
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "thinking",
      effortParam: "reasoning_effort",
      outputFormat: "reasoning_content",
    },
    category: "cn_official",
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // International site (Singapore region) personal edition (intl 1300/81315,
    // version 2026-08-20): the Auto call ID is auto (≠ tc-code-latest of the
    // China personal edition), and the lineup differs from China (no
    // GLM-5/5.1/Hy3, plus GLM-5.2/MiniMax-M3). The endpoint uses the
    // tencentcloudmaas.com domain designated by the international docs (DNS
    // test resolves to Singapore nodes); the China docs give
    // tokenhub-intl.tencentmaas.com for the Singapore region, and keys are
    // independent per site and do not work across sites, so they are not
    // candidates for each other
    name: "Tencent Token Plan (Intl)",
    family: "tencent",
    planKey: "tokenPlan",
    regionKey: "intl",
    websiteUrl: "https://www.tencentcloud.com/products/tokenhub",
    apiKeyUrl: "https://console.tencentcloud.com/tokenhub/tokenplan",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "tencent_token_plan_intl",
      "https://tokenhub-intl.tencentcloudmaas.com/plan/v3",
      "auto",
    ),
    endpointCandidates: ["https://tokenhub-intl.tencentcloudmaas.com/plan/v3"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Thinking levels tested with a real key (2026-08-31): the thinking
      // switch of INTL auto really takes effect (unlike China auto, which
      // ignores turning thinking off); turning thinking off works for
      // minimax-m3
      {
        model: "auto",
        displayName: "Auto",
        // The window of Auto is given only by the official OpenClaw integration
        // page (1823/130062, 1300/81503): 196608; if unset, the backend falls
        // back to the 128K default
        contextWindow: 196608,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "glm-5.2",
        displayName: "GLM-5.2",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "kimi-k2.6",
        displayName: "Kimi K2.6",
        contextWindow: 262144,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "deepseek-v4-pro-202606",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "deepseek-v4-flash-202605",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "minimax-m3",
        displayName: "MiniMax M3",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
    ]),
    // thinking/reasoning_effort tests same as the China personal edition
    // (tolerated by all models, switch takes effect)
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "thinking",
      effortParam: "reasoning_effort",
      outputFormat: "reasoning_content",
    },
    category: "cn_official",
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // Token Plan enterprise professional package (1823/130659, version
    // 2026-08-25, Guangzhou region): kimi-k2.5 is officially marked to go
    // offline on 2026-08-31 and is not included; minimax-m2.5 has been removed
    // from the model list but still works in a real-key test (2026-08-31), so
    // it is included as is. The Singapore region has a different lineup and
    // keys do not work across sites, see the (Intl) preset
    name: "Tencent Token Plan Enterprise Pro",
    family: "tencent",
    planKey: "enterprisePro",
    regionKey: "cn",
    websiteUrl: "https://cloud.tencent.com/product/tokenhub",
    apiKeyUrl: "https://console.cloud.tencent.com/tokenhub/tokenplan-e",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "tencent_token_plan_enterprise_pro",
      "https://tokenhub.tencentmaas.com/plan/v3",
      "auto",
    ),
    // The Guangzhou region is the default endpoint; the China site enterprise
    // package can also choose the Singapore region (two-region table in
    // 1823/130659, 131173: tokenhub-intl.tencentmaas.com, requires enabling the
    // Singapore region, cross-region calls not supported, so only a candidate
    // endpoint)
    endpointCandidates: [
      "https://tokenhub.tencentmaas.com/plan/v3",
      "https://tokenhub-intl.tencentmaas.com/plan/v3",
    ],
    // The enterprise package integration table lists /plan/v3/responses
    // (1823/130659, 131173; 1300/81489, 81490), but the TokenHub /v1 protocol
    // matrix (1300/80632) marks Kimi K2.7 Code as not supporting Responses, and
    // DeepSeek V4/GLM-5.2 as a compatibility mode where the server converts to
    // Chat; the catalog and levels are all Chat test results, so keep Chat
    // routing until each model is verified with a real key
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Lineup and order = the Guangzhou tab of the enterprise professional
      // edition doc (version 2026-08-25). Thinking levels all tested with a
      // real key (2026-08-31): glm-5.3 always thinks and its levels are a
      // strict enum low/high/max (medium/xhigh return 400 directly, and the
      // error message is the source of the enum); kimi-k2.7-code(-highspeed)
      // only accepts thinking:enabled; turning thinking off is silently ignored
      // by minimax-m2.5/m2.7; China auto likewise ignores turning thinking off;
      // the thinking switch really takes effect for the other models
      {
        model: "auto",
        displayName: "Auto",
        // The window of Auto is given only by the official OpenClaw integration
        // page (1823/130062, 1300/81503): 196608; if unset, the backend falls
        // back to the 128K default
        contextWindow: 196608,
        reasoningLevels: ["high"],
      },
      {
        model: "glm-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        reasoningLevels: ["low", "high", "max"],
        // Explicit default high: the template default medium is not in the
        // strict enum and would be dropped, falling back to
        // canonical.last()=max, the slowest and most quota-hungry and not a
        // vendor-designated default (real-key tests found no evidence of a
        // default without the parameter), so high is chosen in line with a
        // budget plan
        defaultReasoningLevel: "high",
      },
      {
        model: "glm-5.2",
        displayName: "GLM-5.2",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "glm-5",
        displayName: "GLM-5",
        contextWindow: 200000,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "glm-5.1",
        displayName: "GLM-5.1",
        contextWindow: 200000,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "glm-5-turbo",
        displayName: "GLM-5 Turbo",
        contextWindow: 200000,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "kimi-k2.7-code",
        displayName: "Kimi K2.7 Code",
        contextWindow: 262144,
        reasoningLevels: ["high"],
      },
      {
        model: "kimi-k2.7-code-highspeed",
        displayName: "Kimi K2.7 Code HighSpeed",
        contextWindow: 262144,
        reasoningLevels: ["high"],
      },
      {
        model: "kimi-k2.6",
        displayName: "Kimi K2.6",
        contextWindow: 262144,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "minimax-m2.7",
        displayName: "MiniMax M2.7",
        contextWindow: 200000,
        reasoningLevels: ["high"],
      },
      {
        model: "minimax-m3",
        displayName: "MiniMax M3",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        // The DeepSeek V4 hosted by Tencent Token Plan is a text-only
        // deployment (modality = text in the 2026-09-10 plan list; vision-exp
        // is not in this preset), unlike the official endpoint which routes
        // v4-flash to the vision-capable V4.1 Flash. Declare text-only
        // explicitly, do not rely on the global list (#7283 follow-up)
        model: "deepseek-v4-flash",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-pro",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-flash-0731",
        displayName: "DeepSeek V4 Flash 0731 GA",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-pro-0813",
        displayName: "DeepSeek V4 Pro 0813 GA",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-flash-202605",
        displayName: "DeepSeek V4 Flash Official",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-pro-202606",
        displayName: "DeepSeek V4 Pro Official",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
    ]),
    // reasoning_effort default high is tolerated by all models in tests;
    // medium/xhigh of glm-5.3 return 400, and the level range is already
    // limited to the tested-safe set by each model's reasoningLevels
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "thinking",
      effortParam: "reasoning_effort",
      outputFormat: "reasoning_content",
    },
    category: "cn_official",
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // International site enterprise professional package (intl 1300/81489,
    // version 2026-08-26, Singapore region): the lineup is a subset of the
    // Guangzhou region's (no GLM-5/5.1/5-Turbo, Kimi-K2.6, MiniMax-M2.7)
    name: "Tencent Token Plan Enterprise Pro (Intl)",
    family: "tencent",
    planKey: "enterprisePro",
    regionKey: "intl",
    websiteUrl: "https://www.tencentcloud.com/products/tokenhub",
    apiKeyUrl: "https://console.tencentcloud.com/tokenhub/tokenplan-e",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "tencent_token_plan_enterprise_pro_intl",
      "https://tokenhub-intl.tencentcloudmaas.com/plan/v3",
      "auto",
    ),
    // The Singapore region is the default endpoint; the international site
    // enterprise package can also choose the Guangzhou region (two-region table
    // in 1300/81489, 81490: tokenhub.tencentcloudmaas.com, requires enabling
    // the Guangzhou region, cross-region calls not supported, so only a
    // candidate endpoint)
    endpointCandidates: [
      "https://tokenhub-intl.tencentcloudmaas.com/plan/v3",
      "https://tokenhub.tencentcloudmaas.com/plan/v3",
    ],
    // The enterprise package integration table lists /plan/v3/responses
    // (1823/130659, 131173; 1300/81489, 81490), but the TokenHub /v1 protocol
    // matrix (1300/80632) marks Kimi K2.7 Code as not supporting Responses, and
    // DeepSeek V4/GLM-5.2 as a compatibility mode where the server converts to
    // Chat; the catalog and levels are all Chat test results, so keep Chat
    // routing until each model is verified with a real key
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Lineup and order = the international site enterprise professional
      // edition doc (Singapore region). Thinking levels tested with a real key
      // (2026-08-31): turning thinking off really takes effect for INTL auto (≠
      // China auto, which ignores it); glm-5.3 strict enum low/high/max;
      // kimi-k2.7-code(-highspeed) only thinking:enabled; the switch takes
      // effect for the others
      {
        model: "auto",
        displayName: "Auto",
        // The window of Auto is given only by the official OpenClaw integration
        // page (1823/130062, 1300/81503): 196608; if unset, the backend falls
        // back to the 128K default
        contextWindow: 196608,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "glm-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        reasoningLevels: ["low", "high", "max"],
        // Explicit default high: the template default medium is not in the
        // strict enum and would be dropped, falling back to
        // canonical.last()=max, the slowest and most quota-hungry and not a
        // vendor-designated default (real-key tests found no evidence of a
        // default without the parameter), so high is chosen in line with a
        // budget plan
        defaultReasoningLevel: "high",
      },
      {
        model: "glm-5.2",
        displayName: "GLM-5.2",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "minimax-m3",
        displayName: "MiniMax M3",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
      },
      {
        model: "kimi-k2.7-code",
        displayName: "Kimi K2.7 Code",
        contextWindow: 262144,
        reasoningLevels: ["high"],
      },
      {
        model: "kimi-k2.7-code-highspeed",
        displayName: "Kimi K2.7 Code HighSpeed",
        contextWindow: 262144,
        reasoningLevels: ["high"],
      },
      {
        // Same as the China version: the DeepSeek V4 hosted by Tencent is
        // text-only; declare it explicitly, do not rely on the global list
        // (#7283 follow-up)
        model: "deepseek-v4-flash",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-pro",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-flash-0731",
        displayName: "DeepSeek V4 Flash 0731 GA",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-pro-0813",
        displayName: "DeepSeek V4 Pro 0813 GA",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-flash-202605",
        displayName: "DeepSeek V4 Flash Official",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
      {
        model: "deepseek-v4-pro-202606",
        displayName: "DeepSeek V4 Pro Official",
        contextWindow: 1048576,
        reasoningLevels: ["none", "high"],
        inputModalities: ["text"],
      },
    ]),
    // reasoning_effort default high is tolerated by all models in tests; same
    // as the China enterprise professional edition
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "thinking",
      effortParam: "reasoning_effort",
      outputFormat: "reasoning_content",
    },
    category: "cn_official",
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // Token Plan enterprise lite package (1823/131173, version 2026-08-28):
    // Auto model only. Turning thinking off is silently ignored by China auto
    // (real-key test 2026-08-31), so only high is listed
    name: "Tencent Token Plan Enterprise Lite",
    family: "tencent",
    planKey: "enterpriseLite",
    regionKey: "cn",
    websiteUrl: "https://cloud.tencent.com/product/tokenhub",
    apiKeyUrl: "https://console.cloud.tencent.com/tokenhub/tokenplan-e",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "tencent_token_plan_enterprise_lite",
      "https://tokenhub.tencentmaas.com/plan/v3",
      "auto",
    ),
    // The Guangzhou region is the default endpoint; the China site enterprise
    // package can also choose the Singapore region (two-region table in
    // 1823/130659, 131173: tokenhub-intl.tencentmaas.com, requires enabling the
    // Singapore region, cross-region calls not supported, so only a candidate
    // endpoint)
    endpointCandidates: [
      "https://tokenhub.tencentmaas.com/plan/v3",
      "https://tokenhub-intl.tencentmaas.com/plan/v3",
    ],
    // The enterprise package integration table lists /plan/v3/responses
    // (1823/130659, 131173; 1300/81489, 81490), but the TokenHub /v1 protocol
    // matrix (1300/80632) marks Kimi K2.7 Code as not supporting Responses, and
    // DeepSeek V4/GLM-5.2 as a compatibility mode where the server converts to
    // Chat; the catalog and levels are all Chat test results, so keep Chat
    // routing until each model is verified with a real key
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      {
        model: "auto",
        displayName: "Auto",
        // The window of Auto is given only by the official OpenClaw integration
        // page (1823/130062, 1300/81503): 196608; if unset, the backend falls
        // back to the 128K default
        contextWindow: 196608,
        reasoningLevels: ["high"],
      },
    ]),
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "thinking",
      effortParam: "reasoning_effort",
      outputFormat: "reasoning_content",
    },
    category: "cn_official",
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // International site enterprise lite package (intl 1300/81490): Singapore
    // region (resource scheduling scope Global), Auto model only. Turning
    // thinking off really takes effect for INTL auto (real-key test)
    name: "Tencent Token Plan Enterprise Lite (Intl)",
    family: "tencent",
    planKey: "enterpriseLite",
    regionKey: "intl",
    websiteUrl: "https://www.tencentcloud.com/products/tokenhub",
    apiKeyUrl: "https://console.tencentcloud.com/tokenhub/tokenplan-e",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "tencent_token_plan_enterprise_lite_intl",
      "https://tokenhub-intl.tencentcloudmaas.com/plan/v3",
      "auto",
    ),
    // The Singapore region is the default endpoint; the international site
    // enterprise package can also choose the Guangzhou region (two-region table
    // in 1300/81489, 81490: tokenhub.tencentcloudmaas.com, requires enabling
    // the Guangzhou region, cross-region calls not supported, so only a
    // candidate endpoint)
    endpointCandidates: [
      "https://tokenhub-intl.tencentcloudmaas.com/plan/v3",
      "https://tokenhub.tencentcloudmaas.com/plan/v3",
    ],
    // The enterprise package integration table lists /plan/v3/responses
    // (1823/130659, 131173; 1300/81489, 81490), but the TokenHub /v1 protocol
    // matrix (1300/80632) marks Kimi K2.7 Code as not supporting Responses, and
    // DeepSeek V4/GLM-5.2 as a compatibility mode where the server converts to
    // Chat; the catalog and levels are all Chat test results, so keep Chat
    // routing until each model is verified with a real key
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      {
        model: "auto",
        displayName: "Auto",
        // The window of Auto is given only by the official OpenClaw integration
        // page (1823/130062, 1300/81503): 196608; if unset, the backend falls
        // back to the 128K default
        contextWindow: 196608,
        reasoningLevels: ["none", "high"],
      },
    ]),
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "thinking",
      effortParam: "reasoning_effort",
      outputFormat: "reasoning_content",
    },
    category: "cn_official",
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    name: "StepFun API",
    family: "stepfun",
    planKey: "payg",
    regionKey: "cn",
    websiteUrl: "https://platform.stepfun.com",
    apiKeyUrl: "https://platform.stepfun.com/interface-key",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "stepfun_api",
      "https://api.stepfun.com/v1",
      "step-3.7-flash",
    ),
    // The regular API Responses officially lists only step-3.7-flash
    // (2026-09-15):
    // platform.stepfun.com/docs/zh/api-reference/responses/responses-create.
    // Step Plan's /step_plan/v1 is still listed separately as Chat and is not
    // mixed with the pay-as-you-go API.
    endpointCandidates: ["https://api.stepfun.com/v1"],
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "step-3.7-flash",
        displayName: "Step 3.7 Flash",
        contextWindow: 262144,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "medium", "high"],
        defaultReasoningLevel: "high",
      },
    ]),
    category: "cn_official",
    icon: "stepfun",
    iconColor: "#16D6D2",
  },
  {
    name: "StepFun API en",
    family: "stepfun",
    planKey: "payg",
    regionKey: "intl",
    websiteUrl: "https://platform.stepfun.ai",
    apiKeyUrl: "https://platform.stepfun.ai/interface-key",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "stepfun_api_en",
      "https://api.stepfun.ai/v1",
      "step-3.7-flash",
    ),
    // The international site uses a separate domain/key; billed separately from
    // the Step Plan international preset.
    endpointCandidates: ["https://api.stepfun.ai/v1"],
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "step-3.7-flash",
        displayName: "Step 3.7 Flash",
        contextWindow: 262144,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "medium", "high"],
        defaultReasoningLevel: "high",
      },
    ]),
    category: "cn_official",
    icon: "stepfun",
    iconColor: "#16D6D2",
  },
  {
    name: "StepFun",
    family: "stepfun",
    planKey: "stepPlan",
    regionKey: "cn",
    websiteUrl: "https://platform.stepfun.com/step-plan",
    apiKeyUrl: "https://platform.stepfun.com/interface-key",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "stepfun",
      "https://api.stepfun.com/step_plan/v1",
      "step-3.7-flash",
    ),
    endpointCandidates: ["https://api.stepfun.com/step_plan/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Levels copied from the model pages and reasoning guides of both
      // official sites (surveyed 2026-08-15): 3.7-flash has three levels,
      // default medium; 2603 has two; the official docs do not expose effort
      // for the unsuffixed 3.5-flash, so it is not set. The whole family has no
      // thinking-off form, so none is never listed. Effort sending is inferred
      // by the backend per model (2603=low_high convergence, 3.7=passthrough);
      // the preset adds no codexChatReasoning, because an explicit declaration
      // is provider-level and would lose per-model gating
      {
        model: "step-3.7-flash",
        displayName: "Step 3.7 Flash",
        contextWindow: 262144,
        reasoningLevels: ["low", "medium", "high"],
      },
      {
        model: "step-3.5-flash-2603",
        displayName: "Step 3.5 Flash 2603",
        contextWindow: 262144,
        reasoningLevels: ["low", "high"],
      },
      {
        model: "step-3.5-flash",
        displayName: "Step 3.5 Flash",
        contextWindow: 262144,
      },
    ]),
    category: "cn_official",
    icon: "stepfun",
    iconColor: "#16D6D2",
  },
  {
    name: "StepFun en",
    family: "stepfun",
    planKey: "stepPlan",
    regionKey: "intl",
    websiteUrl: "https://platform.stepfun.ai/step-plan",
    apiKeyUrl: "https://platform.stepfun.ai/interface-key",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "stepfun_en",
      "https://api.stepfun.ai/step_plan/v1",
      "step-3.7-flash",
    ),
    endpointCandidates: ["https://api.stepfun.ai/step_plan/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Levels copied from the model pages and reasoning guides of both
      // official sites (surveyed 2026-08-15): 3.7-flash has three levels,
      // default medium; 2603 has two; the official docs do not expose effort
      // for the unsuffixed 3.5-flash, so it is not set. The whole family has no
      // thinking-off form, so none is never listed. Effort sending is inferred
      // by the backend per model (2603=low_high convergence, 3.7=passthrough);
      // the preset adds no codexChatReasoning, because an explicit declaration
      // is provider-level and would lose per-model gating
      {
        model: "step-3.7-flash",
        displayName: "Step 3.7 Flash",
        contextWindow: 262144,
        reasoningLevels: ["low", "medium", "high"],
      },
      {
        model: "step-3.5-flash-2603",
        displayName: "Step 3.5 Flash 2603",
        contextWindow: 262144,
        reasoningLevels: ["low", "high"],
      },
      {
        model: "step-3.5-flash",
        displayName: "Step 3.5 Flash",
        contextWindow: 262144,
      },
    ]),
    category: "cn_official",
    icon: "stepfun",
    iconColor: "#16D6D2",
  },
  {
    name: "ModelScope",
    websiteUrl: "https://modelscope.cn",
    apiKeyUrl: "https://modelscope.cn/my/myaccesstoken",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "modelscope",
      "https://api-inference.modelscope.cn/v1",
      "ZhipuAI/GLM-5.2",
    ),
    endpointCandidates: ["https://api-inference.modelscope.cn/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      {
        // Surveyed 2026-08-15: the bare id GLM-5.1 is not among the 43 services
        // of ModelScope's free API-Inference list (only the :DashScope variant
        // that needs a self-hosted Alibaba Cloud key), so switched to GLM-5.2
        // (on the list, free "ModelScope community" routing). No levels set: it
        // is unconfirmed whether ModelScope passes thinking fields through to
        // upstream
        model: "ZhipuAI/GLM-5.2",
        displayName: "ZhipuAI / GLM-5.2",
        contextWindow: 200000,
      },
    ]),
    // Platform dialect correction (surveyed 2026-08-15): thinking:{type} is the
    // shape of Zhipu's own endpoint and never appears in the ModelScope
    // platform docs; the platform's real switch is the top-level
    // enable_thinking boolean (double-confirmed by the extra_body example on
    // the official model page and the first-hand Bailian GLM docs). The whole
    // block must be kept: deleting it falls to the backend's inference from the
    // glm model name, and the wrong dialect comes back
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: false,
      thinkingParam: "enable_thinking",
      effortParam: "none",
      outputFormat: "reasoning_content",
    },
    category: "aggregator",
    icon: "modelscope",
    iconColor: "#624AFF",
  },
  {
    name: "StreamLake",
    family: "streamlake",
    regionKey: "cn",
    websiteUrl: "https://www.streamlake.com",
    apiKeyUrl: "https://console.streamlake.com/console/wanqing/api-key",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "streamlake",
      "https://wanqing.streamlakeapi.com/api/gateway/v1/endpoints",
      "kat-coder-pro-v2.5",
    ),
    endpointCandidates: [
      "https://wanqing.streamlakeapi.com/api/gateway/v1/endpoints",
    ],
    // The Wanqing "Responses API protocol" shares the pay-as-you-go base with
    // Chat (/api/gateway/v1/endpoints), native Responses, no routing takeover
    // conversion needed. The model ID is copied from the official KwaiKAT
    // integration guide's kat-coder-pro-v2.5 (public inference point, no need
    // to create ep-); subscribed Coding Plan uses /api/gateway/coding/v1
    // instead
    apiFormat: "openai_responses",
    // The official docs only say reasoning.effort is supported without listing
    // levels: like LongCat, give only high, and offer no fake none switch
    modelCatalog: modelCatalog([
      {
        model: "kat-coder-pro-v2.5",
        displayName: "KAT-Coder Pro V2.5",
        contextWindow: 262144,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
    ]),
    category: "cn_official",
    icon: "streamlake",
  },
  {
    name: "StreamLake en",
    family: "streamlake",
    regionKey: "intl",
    websiteUrl: "https://console.streamlake.ai",
    apiKeyUrl: "https://console.streamlake.ai/console/api-key",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "streamlake_en",
      "https://vanchin.streamlake.ai/api/gateway/v1/endpoints",
      "kat-coder-pro-v2.5",
    ),
    endpointCandidates: [
      "https://vanchin.streamlake.ai/api/gateway/v1/endpoints",
    ],
    // The international site's integration shape is the same as the China
    // version
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        model: "kat-coder-pro-v2.5",
        displayName: "KAT-Coder Pro V2.5",
        contextWindow: 262144,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
    ]),
    category: "cn_official",
    icon: "streamlake",
  },
  {
    name: "Longcat",
    websiteUrl: "https://longcat.chat/platform",
    apiKeyUrl: "https://longcat.chat/platform/api_keys",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "longcat",
      "https://api.longcat.chat/openai/v1",
      "LongCat-2.0",
    ),
    endpointCandidates: ["https://api.longcat.chat/openai/v1"],
    // Meituan LongCat's official Codex doc uses wire_api=responses to its own
    // base_url, native Responses, no routing takeover conversion needed
    apiFormat: "openai_responses",
    // No official catalog: synthesize a MiMo-style one (editing via
    // shell_command, no freeform apply_patch). Note: the tool type contract of
    // LongCat's /responses is the least documented; a smoke test on a real
    // device is recommended
    modelCatalog: modelCatalog([
      {
        model: "LongCat-2.0",
        displayName: "LongCat 2.0",
        contextWindow: 1048576,
        // LongCat has no levels to tune: the only effort evidence on the whole
        // site is high in the official Codex example; turning thinking off uses
        // another field thinking:{type:disabled} (no doc for the effort
        // spelling), and the supported_parameters of the models API does not
        // include reasoning either, so no fake none switch is offered
        reasoningLevels: ["high"],
      },
    ]),
    category: "cn_official",
    icon: "longcat",
    iconColor: "#29E154",
  },
  {
    name: "MiniMax",
    family: "minimax",
    regionKey: "cn",
    websiteUrl: "https://platform.minimax.cn",
    apiKeyUrl: "https://platform.minimax.cn/subscribe/token-plan",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "minimax",
      "https://api.minimax.cn/v1",
      "MiniMax-M3",
    ),
    endpointCandidates: ["https://api.minimax.cn/v1"],
    // The official MiniMax API reference lists /v1/responses as a formal
    // endpoint (both CN/intl, POST /v1/responses), native Responses, no routing
    // takeover conversion needed
    apiFormat: "openai_responses",
    // Official Codex catalog (platform.minimax.cn/docs/token-plan/codex):
    // editing via shell_command, parallel tools, text + image, no freeform
    // apply_patch declared. Levels copied from the official catalog: none/high
    // (M3's effort is a thinking switch; the endpoint accepts
    // minimal/low/medium but they behave exactly like high, so no fake distinct
    // levels). Same as the template default, so zero behavior change on the
    // Codex side; declared explicitly only to be visible in the form ("未设置"
    // (not set) is more misleading, Jason decided on 2026-08-15)
    modelCatalog: modelCatalog([
      {
        model: "MiniMax-M3",
        displayName: "MiniMax-M3",
        contextWindow: 1000000,
        reasoningLevels: ["none", "high"],
        supportsParallelToolCalls: true,
        inputModalities: ["text", "image"],
        baseInstructions:
          "You are Codex, a coding agent based on MiniMax-M3. You and the user share the same workspace and collaborate to achieve the user's goals.",
      },
    ]),
    category: "cn_official",
    theme: {
      backgroundColor: "#f64551",
      textColor: "#FFFFFF",
    },
    icon: "minimax",
    iconColor: "#FF6B6B",
  },
  {
    name: "MiniMax en",
    family: "minimax",
    regionKey: "intl",
    websiteUrl: "https://platform.minimax.io",
    apiKeyUrl: "https://platform.minimax.io/subscribe/coding-plan",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "minimax_en",
      "https://api.minimax.io/v1",
      "MiniMax-M3",
    ),
    endpointCandidates: ["https://api.minimax.io/v1"],
    // The official MiniMax API reference lists /v1/responses as a formal
    // endpoint (both CN/intl, POST /v1/responses), native Responses, no routing
    // takeover conversion needed
    apiFormat: "openai_responses",
    // Official Codex catalog (platform.minimax.io/docs/token-plan/codex):
    // editing via shell_command, parallel tools, text + image, no freeform
    // apply_patch declared. Levels copied from the official catalog: none/high
    // (M3's effort is a thinking switch; the endpoint accepts
    // minimal/low/medium but they behave exactly like high, so no fake distinct
    // levels). Same as the template default, so zero behavior change on the
    // Codex side; declared explicitly only to be visible in the form ("未设置"
    // (not set) is more misleading, Jason decided on 2026-08-15)
    modelCatalog: modelCatalog([
      {
        model: "MiniMax-M3",
        displayName: "MiniMax-M3",
        contextWindow: 1000000,
        reasoningLevels: ["none", "high"],
        supportsParallelToolCalls: true,
        inputModalities: ["text", "image"],
        baseInstructions:
          "You are Codex, a coding agent based on MiniMax-M3. You and the user share the same workspace and collaborate to achieve the user's goals.",
      },
    ]),
    category: "cn_official",
    theme: {
      backgroundColor: "#f64551",
      textColor: "#FFFFFF",
    },
    icon: "minimax",
    iconColor: "#FF6B6B",
  },
  {
    name: "Astron Coding Plan",
    websiteUrl: "https://maas.xfyun.cn/packageSubscription",
    apiKeyUrl: "https://maas.xfyun.cn/packageSubscription",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "astron_coding_plan",
      "https://maas-coding-api.cn-huabei-1.xf-yun.com/v1",
      "astron-code-latest",
    ),
    // iFlytek official Codex config: www.xfyun.cn/doc/spark/CodingPlan.html.
    // Responses uses /v1; neither Chat's /v2 nor the regular maas-api service
    // can be mixed in.
    endpointCandidates: ["https://maas-coding-api.cn-huabei-1.xf-yun.com/v1"],
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      {
        // The alias switches the underlying model in the console;
        // window/modalities follow the conservative official integration
        // example.
        model: "astron-code-latest",
        displayName: "Astron Code Latest",
        contextWindow: 92160,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
        defaultReasoningLevel: "high",
      },
    ]),
    category: "cn_official",
    icon: "astron",
  },
  {
    name: "BaiLing",
    websiteUrl: "https://developer.ant-ling.com/zh-CN/docs/",
    apiKeyUrl: "https://chat.ant-ling.com/open",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "bailing",
      "https://api.ant-ling.com/v1",
      "Ling-2.6-1T",
    ),
    endpointCandidates: ["https://api.ant-ling.com/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      {
        model: "Ling-2.6-1T",
        displayName: "Ling-2.6-1T",
        contextWindow: 262144,
      },
    ]),
    category: "cn_official",
    icon: "bailing",
  },
  {
    name: "Xiaomi MiMo",
    family: "xiaomi-mimo",
    planKey: "payg",
    websiteUrl: "https://platform.xiaomimimo.com",
    apiKeyUrl: "https://platform.xiaomimimo.com/#/console/api-keys",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "xiaomi_mimo",
      "https://api.xiaomimimo.com/v1",
      "mimo-v2.6-pro",
    ),
    endpointCandidates: ["https://api.xiaomimimo.com/v1"],
    // Xiaomi MiMo's official Codex doc declares native support for the
    // Responses API (wire_api=responses to its own base_url), no routing
    // takeover conversion needed
    apiFormat: "openai_responses",
    // Since 2026-09-23 the official catalog has four levels
    // (none/low/medium/high), default low.
    // https://mimo.mi.com/docs/tokenplan/integration/codex-configuration Only
    // the model metadata is synced; the existing tool transport config is kept.
    modelCatalog: modelCatalog([
      {
        model: "mimo-v2.6-pro",
        displayName: "MiMo V2.6 Pro",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
      {
        model: "mimo-v2.6-flash",
        displayName: "MiMo V2.6 Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
      {
        model: "mimo-v2.6-pro-ultraspeed",
        displayName: "MiMo V2.6 Pro UltraSpeed",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
      {
        model: "mimo-v2.5-pro",
        displayName: "MiMo V2.5 Pro",
        contextWindow: 1048576,
        inputModalities: ["text"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
      {
        model: "mimo-v2.5",
        displayName: "MiMo V2.5",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
    ]),
    category: "cn_official",
    icon: "xiaomimimo",
    iconColor: "#000000",
  },
  {
    name: "Xiaomi MiMo Token Plan (China)",
    family: "xiaomi-mimo",
    planKey: "tokenPlan",
    websiteUrl: "https://platform.xiaomimimo.com/#/token-plan",
    apiKeyUrl: "https://platform.xiaomimimo.com/#/console/plan-manage",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "xiaomi_mimo_token_plan",
      "https://token-plan-cn.xiaomimimo.com/v1",
      "mimo-v2.6-pro",
    ),
    endpointCandidates: ["https://token-plan-cn.xiaomimimo.com/v1"],
    // Xiaomi MiMo's official Codex doc declares native support for the
    // Responses API (wire_api=responses to its own base_url), no routing
    // takeover conversion needed
    apiFormat: "openai_responses",
    // Since 2026-09-23 the official catalog has four levels
    // (none/low/medium/high), default low.
    // https://mimo.mi.com/docs/tokenplan/integration/codex-configuration Only
    // the model metadata is synced; the existing tool transport config is kept.
    modelCatalog: modelCatalog([
      {
        model: "mimo-v2.6-pro",
        displayName: "MiMo V2.6 Pro",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
      {
        model: "mimo-v2.6-flash",
        displayName: "MiMo V2.6 Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
      {
        model: "mimo-v2.5-pro",
        displayName: "MiMo V2.5 Pro",
        contextWindow: 1048576,
        inputModalities: ["text"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
      {
        model: "mimo-v2.5",
        displayName: "MiMo V2.5",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: false,
        baseInstructions: MIMO_CODEX_BASE_INSTRUCTIONS,
        reasoningLevels: ["none", "low", "medium", "high"],
        defaultReasoningLevel: "low",
      },
    ]),
    category: "cn_official",
    icon: "xiaomimimo",
    iconColor: "#000000",
  },
  {
    name: "Baseten",
    websiteUrl: "https://www.baseten.co",
    apiKeyUrl: "https://app.baseten.co/settings/api_keys",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "baseten",
      "https://inference.baseten.co/v1",
      "zai-org/GLM-5.3",
    ),
    endpointCandidates: ["https://inference.baseten.co/v1"],
    // Only /v1/chat/completions and the beta /v1/messages exist; neither the
    // docs nor the OpenAPI have /v1/responses
    // (docs.baseten.co/development/model-apis/overview, checked 2026-10-14), so
    // go through local routing converted to Chat
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Source of levels:
      // https://docs.baseten.co/inference/model-apis/reasoning (2026-10-14).
      // For the GLM-5.3 family the platform declares none/low/high/max, but
      // notes that none is treated as low (fake off), so none is not listed;
      // first row = default model, must match the model in config
      {
        model: "zai-org/GLM-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
      // Kimi K3: the API defaults to max when effort is not sent; explicit
      // high, consistent with config.toml
      {
        model: "moonshotai/Kimi-K3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["none", "low", "high", "max"],
        defaultReasoningLevel: "high",
      },
      {
        model: "zai-org/GLM-5.3-Flash",
        displayName: "GLM-5.3 Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
      // V4.1 Flash does not support low (sending it is handled as the default
      // level)
      {
        model: "deepseek-ai/DeepSeek-V4.1-Flash",
        displayName: "DeepSeek V4.1 Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["none", "high", "max"],
        defaultReasoningLevel: "high",
      },
    ]),
    // The thinking switch is the nested chat_template_args.enable_thinking,
    // which does not match the top-level enable_thinking, so no switch is
    // declared; effort is passed through unchanged per the OpenAPI enum
    // (none|minimal|low|medium|high|xhigh|max)
    codexChatReasoning: {
      supportsThinking: false,
      supportsEffort: true,
      thinkingParam: "none",
      effortParam: "reasoning_effort",
      effortValueMode: "passthrough",
      outputFormat: "reasoning_content",
    },
    category: "aggregator",
  },
  {
    name: "Novita AI",
    websiteUrl: "https://novita.ai",
    apiKeyUrl: "https://novita.ai",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "novita",
      "https://api.novita.ai/openai/v1",
      "zai-org/glm-5.3",
    ),
    endpointCandidates: ["https://api.novita.ai/openai/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Official available catalog (2026-09-10):
      // https://api.novita.ai/openai/v1/models GLM-5.3 is text-only, 1M; the
      // platform has not confirmed enable_thinking/effort model by model.
      {
        model: "zai-org/glm-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
    ]),
    // Do not carry over the switch inference of old models; keep an explicit
    // override to block injection of original vendor parameters by model name.
    codexChatReasoning: {
      supportsThinking: false,
      supportsEffort: false,
      thinkingParam: "none",
      effortParam: "none",
      outputFormat: "reasoning_content",
    },
    category: "aggregator",
    icon: "novita",
    iconColor: "#000000",
  },
  {
    name: "xAI (Grok)",
    websiteUrl: "https://x.ai/api",
    apiKeyUrl: "https://console.x.ai",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig("xai", "https://api.x.ai/v1", "grok-4.5"),
    endpointCandidates: ["https://api.x.ai/v1"],
    // xAI officially treats /v1/responses as a first-class endpoint (docs.x.ai
    // api-reference): store:false / include=["reasoning.encrypted_content"] /
    // reasoning effort, which Codex hard-depends on, are all supported, native
    // Responses, no routing takeover conversion needed
    apiFormat: "openai_responses",
    modelCatalog: modelCatalog([
      // https://docs.x.ai/developers/models/grok-4.7 (2026-09-23)
      {
        model: "grok-4.7",
        displayName: "Grok 4.7",
        contextWindow: 500000,
        supportsParallelToolCalls: true,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "medium", "high", "xhigh"],
      },
      {
        model: "grok-4.5",
        displayName: "Grok 4.5",
        contextWindow: 500000,
        supportsParallelToolCalls: true,
        inputModalities: ["text", "image"],
        // Tested (2026-08-30, native /v1/responses probed level by level):
        // grok-4.5 accepts low/medium/high/xhigh and rejects max (HTTP 400
        // "Invalid reasoning effort"); "Reasoning cannot be disabled", hence no
        // none level. Codex does not clamp out-of-range levels by catalog (max
        // picked in the Desktop UI is sent as is), so this list must match the
        // set the upstream actually accepts; do not add or remove based on
        // docs. ⚠️ The docs.x.ai/developers/grok-4-5 page actually renders
        // grok-4.6 content, do not cite it
        reasoningLevels: ["low", "medium", "high", "xhigh"],
      },
    ]),
    category: "third_party",
    icon: "xai",
    iconColor: "#000000",
  },
  {
    name: "xAI (Grok) OAuth",
    websiteUrl: "https://x.ai/grok",
    auth: generateThirdPartyAuth(""),
    // Managed OAuth: the real token is injected per request by the local proxy,
    // and CodexAdapter hard-directs to api.x.ai; the base_url / empty auth here
    // are only a config snapshot and have no effect at forwarding time.
    // requires_openai_auth must be false: keyless + true would be refused by
    // the backend safety gate on switching (the backend write layer also forces
    // existing cards to false).
    config: generateThirdPartyConfig("xai", "https://api.x.ai/v1", "grok-4.5", {
      requiresOpenAiAuth: false,
    }),
    apiFormat: "openai_responses",
    providerType: "xai_oauth",
    requiresOAuth: true,
    modelCatalog: modelCatalog([
      {
        model: "grok-4.5",
        displayName: "Grok 4.5",
        contextWindow: 500000,
        supportsParallelToolCalls: true,
        inputModalities: ["text", "image"],
        // Tested (2026-08-30, native /v1/responses probed level by level):
        // grok-4.5 accepts low/medium/high/xhigh and rejects max (HTTP 400
        // "Invalid reasoning effort"); "Reasoning cannot be disabled", hence no
        // none level. Codex does not clamp out-of-range levels by catalog (max
        // picked in the Desktop UI is sent as is), so this list must match the
        // set the upstream actually accepts; do not add or remove based on
        // docs. ⚠️ The docs.x.ai/developers/grok-4-5 page actually renders
        // grok-4.6 content, do not cite it
        reasoningLevels: ["low", "medium", "high", "xhigh"],
      },
    ]),
    category: "third_party",
    icon: "xai",
    iconColor: "#000000",
  },
  {
    name: "Nvidia",
    websiteUrl: "https://build.nvidia.com",
    apiKeyUrl: "https://build.nvidia.com/settings/api-keys",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "nvidia",
      "https://integrate.api.nvidia.com/v1",
      "moonshotai/kimi-k3",
    ),
    endpointCandidates: ["https://integrate.api.nvidia.com/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      {
        model: "moonshotai/kimi-k3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
    ]),
    // NIM K3 always thinks and only accepts reasoning_effort: low/high/max, no
    // thinking:
    // https://docs.api.nvidia.com/nim/re/reference/moonshotai-kimi-k3-infer The
    // API defaults to max when effort is not sent; this preset sets high
    // explicitly, consistent with config.toml.
    codexChatReasoning: {
      supportsThinking: false,
      supportsEffort: true,
      thinkingParam: "none",
      effortParam: "reasoning_effort",
      effortValueMode: "passthrough",
      outputFormat: "reasoning_content",
    },
    category: "aggregator",
    icon: "nvidia",
    iconColor: "#000000",
  },
  {
    name: "Ollama Cloud",
    websiteUrl: "https://ollama.com",
    apiKeyUrl: "https://ollama.com/settings/keys",
    auth: generateThirdPartyAuth(""),
    // Official OpenAI compatibility doc
    // (docs.ollama.com/api/openai-compatibility, checked 2026-10-14): the cloud
    // base is https://ollama.com/v1, and /v1/responses only supports stateless
    // use (does not recognize previous_response_id; under
    // disable_response_storage Codex sends the full input each turn, so
    // unaffected)
    config: generateThirdPartyConfig(
      "ollama_cloud",
      "https://ollama.com/v1",
      "glm-5.3",
    ),
    endpointCandidates: ["https://ollama.com/v1"],
    // The cloud does not support custom/freeform tool replay or built-in web
    // search: the NativeResponses profile sends no freeform apply_patch and
    // edits files with shell_command instead
    apiFormat: "openai_responses",
    // Levels taken from the platform's own declared https://ollama.com/api/show
    // thinking.values (2026-10-14); the off value the platform declares is
    // false rather than none, and whether Codex's none maps to it is
    // unconfirmed, so none is not listed. Every level set contains high, the
    // backend keeps the template default high, consistent with
    // model_reasoning_effort = "high" in config, so no defaultReasoningLevel is
    // needed. The platform declares no levels for minimax-m3, so it is not
    // included. First row = default model, must match the model in config
    modelCatalog: modelCatalog([
      {
        model: "glm-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "glm-5.3-flash",
        displayName: "GLM-5.3-Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "kimi-k3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        // The undated deepseek-v4-pro is a drifting alias and is not in the
        // /v1/models list
        model: "deepseek-v4-pro:0813",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "deepseek-v4.1-flash",
        displayName: "DeepSeek V4.1 Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
      },
    ]),
    category: "cloud_provider",
    icon: "ollama",
  },
  {
    name: "Meta Model API",
    websiteUrl: "https://dev.meta.ai",
    apiKeyUrl: "https://dev.meta.ai",
    auth: generateThirdPartyAuth(""),
    // Official Codex integration doc (dev.meta.ai/docs/coding-agents.md,
    // checked 2026-10-14): wire_api = "responses", base with /v1, Bearer,
    // default effort high
    config: generateThirdPartyConfig(
      "meta",
      "https://api.meta.ai/v1",
      "muse-wonder-1.0",
    ),
    endpointCandidates: ["https://api.meta.ai/v1"],
    // Responses accepts custom tools (dev.meta.ai/docs/tool-calling.md, only
    // Chat returns 400), so rejection is not the issue here; the
    // NativeResponses profile edits files with shell_command and does not
    // enable verbosity (the docs note it is not implemented)
    apiFormat: "openai_responses",
    // Source of levels: dev.meta.ai/docs/models.md and reasoning.md
    // (2026-10-14). Both models always think, none returns 400 so it is not
    // listed; minimal through max are all supported (max only for
    // non-contributor versions). Every level set contains high, the backend
    // keeps the template default high, consistent with model_reasoning_effort =
    // "high" in config, so no defaultReasoningLevel is needed. First row =
    // default model, must match the model in config
    modelCatalog: modelCatalog([
      {
        model: "muse-wonder-1.0",
        displayName: "Muse Wonder 1.0",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["minimal", "low", "medium", "high", "xhigh", "max"],
      },
      {
        model: "muse-spark-1.3",
        displayName: "Muse Spark 1.3",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["minimal", "low", "medium", "high", "xhigh", "max"],
      },
    ]),
    category: "cn_official",
    icon: "meta",
  },
  {
    name: "DeepInfra",
    websiteUrl: "https://deepinfra.com",
    apiKeyUrl: "https://deepinfra.com/dash/api_keys",
    auth: generateThirdPartyAuth(""),
    // The path in the official Responses doc
    // (docs.deepinfra.com/api-reference/responses/openai-responses.md, checked
    // 2026-10-14) is POST /v1/responses with Bearer auth; /v1/openai/responses
    // also exists (401 without a key) but is not in the docs, so /v1 is used
    // per the docs
    config: generateThirdPartyConfig(
      "deepinfra",
      "https://api.deepinfra.com/v1",
      "deepseek-ai/DeepSeek-V4-Flash-0731",
    ),
    endpointCandidates: ["https://api.deepinfra.com/v1"],
    // The docs list function / web_search / namespace tools but not custom
    // tools: the NativeResponses profile sends no freeform apply_patch and
    // edits files with shell_command instead. The docs do not list which models
    // support Responses, and per-model availability has not been tested with a
    // real key
    apiFormat: "openai_responses",
    // The platform has no per-model level declaration
    // (docs.deepinfra.com/chat/reasoning.md only gives a generic enum), so fall
    // back to the vendors' official levels: DeepSeek as in the DeepSeek direct
    // preset, Kimi K3 and GLM-5.3 as in their own official presets, all
    // low/high/max. GLM-5.2 level definitions are inconsistent, so not set for
    // now. Every level set contains high, consistent with
    // model_reasoning_effort = "high" in config, so no defaultReasoningLevel is
    // needed. Windows taken from the same day's metadata at
    // https://api.deepinfra.com/models/<id>. First row = default model, must
    // match the model in config
    modelCatalog: modelCatalog([
      {
        model: "deepseek-ai/DeepSeek-V4-Flash-0731",
        displayName: "DeepSeek V4 Flash 0731",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "deepseek-ai/DeepSeek-V4-Pro-0813",
        displayName: "DeepSeek V4 Pro 0813",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "moonshotai/Kimi-K3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "zai-org/GLM-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "zai-org/GLM-5.2",
        displayName: "GLM-5.2",
        contextWindow: 1048576,
        inputModalities: ["text"],
      },
    ]),
    category: "aggregator",
  },
  {
    name: "Vercel AI Gateway",
    websiteUrl: "https://vercel.com/ai-gateway",
    apiKeyUrl:
      "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai-gateway%2Fapi-keys",
    auth: generateThirdPartyAuth(""),
    // Official Codex integration doc
    // (vercel.com/docs/ai-gateway/coding-agents/openai-codex, checked
    // 2026-10-14): base is /codex/v1, wire_api can only be responses, default
    // model openai/gpt-6-astra. /codex/v1/models returns in the Codex
    // ModelsResponse shape, other paths fall back to the standard /v1
    config: generateThirdPartyConfig(
      "vercel",
      "https://ai-gateway.vercel.sh/codex/v1",
      "openai/gpt-6-astra",
    ),
    endpointCandidates: ["https://ai-gateway.vercel.sh/codex/v1"],
    // The platform catalog declares apply_patch_tool_type = freeform for all
    // models (including Claude), but receiving custom tools through Responses
    // by non-OpenAI models has not been tested with a real key
    apiFormat: "openai_responses",
    // Windows, modalities, parallel tools and levels are taken from the same
    // day's public snapshot of GET
    // https://ai-gateway.vercel.sh/codex/v1/models: GPT-6 family 272000
    // (/v1/models says 1050000, but the Codex surface gives 272000, and billing
    // doubles above 272K), Claude 5.5 family 1000000. Levels follow
    // supported_reasoning_levels of the Codex surface; ultra (automatic task
    // dispatch), additionally declared by GPT-6 Astra / 6.1 Sol, is left out.
    // Every level set contains high, consistent with model_reasoning_effort =
    // "high" in config, so no defaultReasoningLevel is needed. First row =
    // default model, must match the model in config
    modelCatalog: modelCatalog([
      {
        model: "openai/gpt-6-astra",
        displayName: "GPT-6 Astra",
        contextWindow: 272000,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "medium", "high", "xhigh", "max"],
      },
      {
        model: "openai/gpt-6.1-sol",
        displayName: "GPT-6.1 Sol",
        contextWindow: 272000,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "medium", "high", "xhigh", "max"],
      },
      {
        model: "openai/gpt-6-luna",
        displayName: "GPT-6 Luna",
        contextWindow: 272000,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "medium", "high", "xhigh", "max"],
      },
      {
        model: "anthropic/claude-sonnet-5.5",
        displayName: "Claude Sonnet 5.5",
        contextWindow: 1000000,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "medium", "high", "xhigh"],
      },
      {
        model: "anthropic/claude-opus-5.5",
        displayName: "Claude Opus 5.5",
        contextWindow: 1000000,
        inputModalities: ["text", "image"],
        supportsParallelToolCalls: true,
        reasoningLevels: ["low", "medium", "high", "xhigh"],
      },
    ]),
    category: "aggregator",
    icon: "vercel",
  },
  {
    name: "Nebius Token Factory",
    websiteUrl: "https://nebius.com/token-factory",
    apiKeyUrl: "https://tokenfactory.nebius.com/project/api-keys",
    auth: generateThirdPartyAuth(""),
    // The official base is https://api.tokenfactory.nebius.com/v1
    // (docs.tokenfactory.nebius.com/switch.md, checked 2026-10-14); the OpenAPI
    // (api.tokenfactory.nebius.com/openapi.json) has POST /v1/responses with
    // Bearer auth, 401 without a key
    config: generateThirdPartyConfig(
      "nebius",
      "https://api.tokenfactory.nebius.com/v1",
      "zai-org/GLM-5.3",
    ),
    endpointCandidates: ["https://api.tokenfactory.nebius.com/v1"],
    // The Responses schema accepts custom / namespace / apply_patch tools and
    // reasoning.encrypted_content, but it is copied from the OpenAI SDK, and
    // whether real models handle them has not been tested with a real key; the
    // NativeResponses profile sends no freeform apply_patch and edits files
    // with shell_command instead
    apiFormat: "openai_responses",
    // Models, windows and modalities are taken from the same day's snapshot of
    // the official public catalog
    // tokenfactory.nebius.com/api/public/models_info, including only
    // fixed-version IDs whose use_cases contain responses_api. The platform
    // declares no levels per model, and the Responses reasoning.effort enum has
    // no max, so copying the vendors' official low/high/max would be rejected;
    // therefore each level set pins only high (consistent with
    // model_reasoning_effort = "high" in config), to be expanded after real-key
    // tests reveal the enum. The catalog type of Kimi K2.7 Code is text2text
    // while use_cases include image; conservatively treated as text-only. First
    // row = default model, must match the model in config
    modelCatalog: modelCatalog([
      {
        model: "zai-org/GLM-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1024000,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
      {
        model: "zai-org/GLM-5.3-Flash",
        displayName: "GLM-5.3-Flash",
        contextWindow: 1024000,
        inputModalities: ["text", "image"],
        reasoningLevels: ["high"],
      },
      {
        model: "moonshotai/Kimi-K3",
        displayName: "Kimi K3",
        contextWindow: 1024000,
        inputModalities: ["text", "image"],
        reasoningLevels: ["high"],
      },
      {
        model: "moonshotai/Kimi-K2.7-Code",
        displayName: "Kimi K2.7 Code",
        contextWindow: 262144,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
      {
        model: "deepseek-ai/DeepSeek-V4-Pro-0813",
        displayName: "DeepSeek V4 Pro 0813",
        contextWindow: 979000,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
    ]),
    category: "aggregator",
  },
  {
    name: "Groq",
    websiteUrl: "https://groq.com",
    apiKeyUrl: "https://console.groq.com/keys",
    auth: generateThirdPartyAuth(""),
    // The OpenAI-compatible base is https://api.groq.com/openai/v1
    // (console.groq.com/docs/openai, checked 2026-10-14), with Bearer auth
    config: generateThirdPartyConfig(
      "groq",
      "https://api.groq.com/openai/v1",
      "openai/gpt-oss-120b",
    ),
    endpointCandidates: ["https://api.groq.com/openai/v1"],
    // Responses is beta and explicitly does not support parameters such as
    // store / include / prompt_cache_key / previous_response_id
    // (console.groq.com/docs/responses-api, 2026-10-14); Codex sends the first
    // two on every turn, so go through Chat routing until tested with a real
    // key
    apiFormat: "openai_chat",
    // Only the two self-serve Production gpt-oss models are included
    // (console.groq.com/docs/models, same day), window 131072, text-only.
    // Levels taken from the reasoning_effort enum low/medium/high declared by
    // the platform (console.groq.com/docs/reasoning); every level set contains
    // high, the backend keeps the template default high, consistent with
    // model_reasoning_effort = "high" in config, so no defaultReasoningLevel is
    // needed. First row = default model, must match the model in config
    modelCatalog: modelCatalog([
      {
        model: "openai/gpt-oss-120b",
        displayName: "GPT-OSS 120B",
        contextWindow: 131072,
        inputModalities: ["text"],
        reasoningLevels: ["low", "medium", "high"],
      },
      {
        model: "openai/gpt-oss-20b",
        displayName: "GPT-OSS 20B",
        contextWindow: 131072,
        inputModalities: ["text"],
        reasoningLevels: ["low", "medium", "high"],
      },
    ]),
    // gpt-oss always thinks and only accepts reasoning_effort: low/medium/high,
    // with no thinking switch; reasoning_format is not supported, and reasoning
    // content is in message.reasoning (console.groq.com/docs/reasoning)
    codexChatReasoning: {
      supportsThinking: false,
      supportsEffort: true,
      thinkingParam: "none",
      effortParam: "reasoning_effort",
      effortValueMode: "passthrough",
      outputFormat: "reasoning",
    },
    category: "aggregator",
  },
  {
    name: "SambaNova",
    websiteUrl: "https://sambanova.ai",
    apiKeyUrl: "https://cloud.sambanova.ai/apis",
    auth: generateThirdPartyAuth(""),
    // Official Codex integration doc
    // (docs.sambanova.ai/docs/en/integrations/codex, checked 2026-10-14):
    // base_url = https://api.sambanova.ai/v1, wire_api = "responses" direct,
    // Bearer auth
    config: generateThirdPartyConfig(
      "sambanova",
      "https://api.sambanova.ai/v1",
      "MiniMax-M3",
    ),
    endpointCandidates: ["https://api.sambanova.ai/v1"],
    // Responses only accepts type: "function" tools, and other types are
    // silently filtered out by the server (tools description of /responses in
    // the OpenAPI): the NativeResponses profile sends no freeform apply_patch
    // and edits files with shell_command instead, so it is unaffected; but
    // web_search and namespace-shaped MCP tools are quietly dropped.
    // previous_response_id / store are ignored, and Codex sending the full
    // history each turn is fine. For models that support Responses see
    // docs.sambanova.ai/docs/en/features/responses; the DeepSeek family does
    // not go through Responses (404) and is not in the catalog
    apiFormat: "openai_responses",
    // Levels taken from the reasoning_effort enum low/medium/high the OpenAPI
    // declares for Responses (no none/minimal): gpt-oss-120b lists all three;
    // MiniMax-M3's effort is just a thinking switch where all non-none values
    // behave the same, and since the enum has no none, only high is listed.
    // Every level set contains high, consistent with model_reasoning_effort =
    // "high" in config, so no defaultReasoningLevel is needed. Windows taken
    // from the same day's values of the public /v1/models; both models accept
    // text only. First row = default model, must match the model in config
    modelCatalog: modelCatalog([
      {
        model: "MiniMax-M3",
        displayName: "MiniMax-M3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
      {
        model: "gpt-oss-120b",
        displayName: "gpt-oss-120b",
        contextWindow: 131072,
        inputModalities: ["text"],
        reasoningLevels: ["low", "medium", "high"],
      },
    ]),
    category: "cloud_provider",
  },
  {
    name: "DigitalOcean",
    websiteUrl: "https://www.digitalocean.com/products/ai-platform",
    apiKeyUrl: "https://cloud.digitalocean.com/model-studio/manage-keys",
    auth: generateThirdPartyAuth(""),
    // Codex section of the official Coding Agents docs
    // (docs.digitalocean.com/products/inference/how-to/use-with-coding-agents,
    // checked 2026-10-14): base_url = https://inference.do-ai.run/v1, wire_api
    // = "responses", env_key is sent as Bearer
    config: generateThirdPartyConfig(
      "digitalocean",
      "https://inference.do-ai.run/v1",
      "openai-gpt-6-1-sol",
    ),
    endpointCandidates: ["https://inference.do-ai.run/v1"],
    // Platform IDs carry prefixes such as openai-, do not match the official
    // entries and fall to the neutral template: no freeform apply_patch, files
    // are changed with shell_command instead. The platform's Apply Patch is
    // only passed through to OpenAI models, while web_search is hosted by the
    // platform and available to all models
    // (docs.digitalocean.com/products/inference/how-to/use-server-side-tools,
    // same day)
    apiFormat: "openai_responses",
    // Only include models that the platform model table
    // (docs.digitalocean.com/products/inference/details/models, same day)
    // states support Responses: the three GPT-5.6 variants and Kimi K3 support
    // only Chat, and GPT-5.3-Codex lists no endpoint, so they are excluded.
    // Effort levels: the platform lists low to max for GPT-6.1 Sol (OpenAI
    // officially lists low/medium/high/xhigh/max, no none/minimal); the
    // platform declares low/high/max for GLM-5.3; the platform lists none for
    // DeepSeek V4 Pro 0813, so fall back to DeepSeek's official low/high/max.
    // Every set includes high, consistent with model_reasoning_effort = "high"
    // in config, so no defaultReasoningLevel is needed. Windows come from the
    // platform model table; GPT-6.1 Sol beyond 272K is billed at long-context
    // prices (docs.digitalocean.com/products/inference/details/pricing). Tier 1
    // / Tier 2 accounts can only use gpt-oss; GPT-6.1 Sol requires Tier 3+. The
    // first row = default model, which must match model in config
    modelCatalog: modelCatalog([
      {
        model: "openai-gpt-6-1-sol",
        displayName: "GPT-6.1 Sol",
        contextWindow: 1050000,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "medium", "high", "xhigh", "max"],
      },
      {
        model: "glm-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "deepseek-v4-pro-0813",
        displayName: "DeepSeek V4 Pro 0813",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
    ]),
    category: "cloud_provider",
  },
  {
    name: "Hugging Face",
    websiteUrl: "https://huggingface.co/inference/models",
    apiKeyUrl:
      "https://huggingface.co/settings/tokens/new?ownUserPermissions=inference.serverless.write&tokenType=fineGrained",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "huggingface",
      "https://router.huggingface.co/v1",
      "zai-org/GLM-5.3:baseten",
    ),
    endpointCandidates: ["https://router.huggingface.co/v1"],
    // The official Codex integration doc writes wire_api = "responses"
    // (huggingface.co/docs/inference-providers/integrations/codex, checked
    // 2026-10-14), but the router's Responses is a translation layer on top of
    // Chat (github.com/huggingface/responses.js src/schemas.ts, same day):
    // tools accept only function / mcp, so the namespace, tool_search, custom
    // (freeform apply_patch) and web_search that Codex sends all get 400;
    // reasoning.effort accepts only low/medium/high; cached_tokens in streaming
    // usage is hardcoded to 0. So go through local routing converted to Chat,
    // where namespaces are expanded by the conversion layer and cache usage is
    // also obtained
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      // Upstream pinned to :baseten (same as the Claude Code preset); window
      // and input modalities come from the Baseten declarations of the public
      // router.huggingface.co/v1/models (snapshot of 2026-10-14). The platform
      // does not declare thinking switches or effort levels per model, so only
      // the single level high is listed. The first row = default model, which
      // must match model in config
      {
        model: "zai-org/GLM-5.3:baseten",
        displayName: "GLM-5.3 (Baseten)",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
      {
        model: "zai-org/GLM-5.3-Flash:baseten",
        displayName: "GLM-5.3 Flash (Baseten)",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["high"],
      },
      {
        model: "moonshotai/Kimi-K3:baseten",
        displayName: "Kimi K3 (Baseten)",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["high"],
      },
      {
        model: "deepseek-ai/DeepSeek-V4-Pro-0813:baseten",
        displayName: "DeepSeek V4 Pro 0813 (Baseten)",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["high"],
      },
    ]),
    // The platform does not declare thinking switches or effort semantics per
    // model: follow Novita and send no reasoning control parameters
    codexChatReasoning: {
      supportsThinking: false,
      supportsEffort: false,
      thinkingParam: "none",
      effortParam: "none",
      outputFormat: "reasoning_content",
    },
    category: "aggregator",
    icon: "huggingface",
  },
  {
    name: "Fireworks AI",
    websiteUrl: "https://fireworks.ai",
    apiKeyUrl: "https://app.fireworks.ai/settings/users/api-keys",
    auth: generateThirdPartyAuth(""),
    // Codex section of the official integration docs for various clients
    // (docs.fireworks.ai/nexus/harnesses, checked 2026-10-14): base_url =
    // https://api.fireworks.ai/inference/v1, wire_api = "responses", Bearer
    // auth; the Responses doc (docs.fireworks.ai/guides/response-api, same day)
    // advises writing the full model name, otherwise 404
    config: generateThirdPartyConfig(
      "fireworks",
      "https://api.fireworks.ai/inference/v1",
      "accounts/fireworks/models/glm-5p3",
    ),
    endpointCandidates: ["https://api.fireworks.ai/inference/v1"],
    // Model IDs do not match the official entries and fall to the neutral
    // template: no freeform apply_patch, files are changed with shell_command
    // instead (the Responses tool types list only function / mcp / sse /
    // python). The Responses doc states that Codex's namespace tools are
    // flattened into <namespace>__<tool>, so MCP tools work
    apiFormat: "openai_responses",
    // The vendor's words are "Do not use MiniMax models in Codex" (harnesses,
    // same as above), so MiniMax M3 is excluded. Effort levels come from the
    // per-model notes of the Chat API reference
    // (docs.fireworks.ai/api-reference/post-chatcompletions, same day): Kimi K3
    // is low/high/max, none turns thinking off; DeepSeek V4.1 Flash passes
    // low/max through, treats medium/high/xhigh as high, and none turns
    // thinking off. GLM 5.3 / 5.3 Flash are not in the reference (it only goes
    // up to GLM 5.2), so take low/high/max, cannot be turned off, from Pi's
    // built-in catalog (@earendil-works/pi-ai@1.2.0
    // providers/data/fireworks.json) and z.ai's official docs. Whether
    // Responses' reasoning.effort maps the same way, and whether none really
    // turns thinking off for Kimi K3 (Pi's catalog marks off as unsupported),
    // has not been tested with a real Key. Every set includes high, consistent
    // with model_reasoning_effort = "high" in config, so no
    // defaultReasoningLevel is needed. Window and input modalities come from
    // each model page and the pricing page (same day). The first row = default
    // model, which must match model in config
    modelCatalog: modelCatalog([
      {
        model: "accounts/fireworks/models/glm-5p3",
        displayName: "GLM 5.3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "accounts/fireworks/models/kimi-k3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["none", "low", "high", "max"],
      },
      {
        model: "accounts/fireworks/models/deepseek-v4p1-flash",
        displayName: "DeepSeek V4.1 Flash",
        contextWindow: 1000000,
        inputModalities: ["text", "image"],
        reasoningLevels: ["none", "low", "high", "max"],
      },
      {
        model: "accounts/fireworks/models/glm-5p3-flash",
        displayName: "GLM 5.3 Flash",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
      },
    ]),
    category: "cloud_provider",
  },
  {
    name: "Mistral AI",
    websiteUrl: "https://mistral.ai",
    apiKeyUrl: "https://console.mistral.ai/api-keys",
    auth: generateThirdPartyAuth(""),
    // The official OpenAPI (docs.mistral.ai/openapi.yaml, checked 2026-10-14)
    // lists only /v1/chat/completions, with Bearer auth; the only thing Mistral
    // gives for Codex is the MCP approach, with no model integration doc
    config: generateThirdPartyConfig(
      "mistral",
      "https://api.mistral.ai/v1",
      "mistral-medium-3-5",
    ),
    endpointCandidates: ["https://api.mistral.ai/v1"],
    // /v1/responses returns 401 when tested without a Key (the gateway has a
    // route configured), but OpenAPI, llms-full.txt and the changelog do not
    // mention it, so do not connect directly until tested with a real Key; go
    // through Chat routing (custom tools are converted to function by the
    // conversion layer). The Chat request schema accepts no extra fields, and
    // whether the stream_options added by the conversion layer and the
    // passed-through user / logit_bias / seed would be rejected has not been
    // tested with a real Key
    apiFormat: "openai_chat",
    // Models use the fixed version IDs from the official model table
    // (docs.mistral.ai/models.md, same day), all GA, with the window officially
    // stated as 256k, accepting text and images. Both support reasoning_effort
    // (officially only none / high), but with reasoning on, the streaming
    // content is an array of thinking/text chunks that the conversion layer
    // does not parse yet, so the first version declares no codexChatReasoning,
    // sends no reasoning parameters and fills in no effort levels. The first
    // row = default model, which must match model in config
    modelCatalog: modelCatalog([
      {
        model: "mistral-medium-3-5",
        displayName: "Mistral Medium 3.5",
        contextWindow: 256000,
        inputModalities: ["text", "image"],
      },
      {
        model: "mistral-small-2603",
        displayName: "Mistral Small 4",
        contextWindow: 256000,
        inputModalities: ["text", "image"],
      },
    ]),
    category: "cn_official",
    icon: "mistral",
    // Hidden for now: the conversion layer risks above (stream_options / extra
    // fields may get 422, reasoning chunk arrays) are not shown in the list
    // until a real-Key smoke test passes
    hidden: true,
  },
  {
    name: "Cloudflare AI Gateway",
    websiteUrl: "https://developers.cloudflare.com/ai-gateway/",
    apiKeyUrl: "https://dash.cloudflare.com/profile/api-tokens",
    auth: generateThirdPartyAuth(""),
    // Official Codex integration page
    // (developers.cloudflare.com/ai-gateway/integrations/coding-agents/openai-codex,
    // checked 2026-10-14): base_url is …/v1/<account ID>/<gateway ID>/openai,
    // wire_api = "responses", the gateway token goes as Bearer; Codex does not
    // expand environment variables in base_url, so the account ID can only be
    // written as a literal placeholder (same as Azure OpenAI), and the gateway
    // ID is filled with the automatically created default. Forgetting to change
    // it gets 401. That page explicitly says non-OpenAI models such as
    // Anthropic and Google cannot use this configuration, so only GPT is
    // included
    config: generateThirdPartyConfig(
      "cloudflare_ai_gateway",
      "https://gateway.ai.cloudflare.com/v1/YOUR_ACCOUNT_ID/default/openai",
      "gpt-6.1-sol",
    ),
    // Behind the pass-through endpoint is OpenAI's own /v1/responses, so custom
    // tools (apply_patch) are supported natively; the backend mirrors official
    // catalog entries for GPT rows (effort levels and window follow the
    // official ones), and as with OpenRouter no modelCatalog is written.
    // gpt-6.1-sol requires Codex ≥ 0.153.0. The REST unified API's
    // /ai/v1/responses is not used: whether that layer forwards custom tools as
    // is has not been confirmed
    apiFormat: "openai_responses",
    category: "cloud_provider",
    icon: "cloudflare",
  },
  {
    name: "OpenCode Go",
    family: "opencode",
    planKey: "coding",
    websiteUrl: "https://opencode.ai/go",
    apiKeyUrl: "https://opencode.ai/go",
    partnerPromotionKey: "opencode_go",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "opencode_go",
      "https://opencode.ai/zen/go/v1",
      "glm-5.3",
    ),
    endpointCandidates: ["https://opencode.ai/zen/go/v1"],
    apiFormat: "openai_chat",
    // OpenCode Zen gateway: uniformly accepts a top-level reasoning_effort (the
    // same parameter its own client uses), but the legal levels are per model
    // (see reasoningLevels of each entry, mirroring models.dev; the opencode
    // client likewise strictly sends values per model declaration). The proxy's
    // conversion layer clamps by the table and does not send the field for
    // models that declare no effort. Vendor-native thinking fields are not
    // sent.
    codexChatReasoning: {
      supportsThinking: true,
      supportsEffort: true,
      thinkingParam: "none",
      effortParam: "reasoning_effort",
      effortValueMode: "zen",
      outputFormat: "reasoning_content",
    },
    modelCatalog: modelCatalog([
      // https://opencode.ai/docs/go/ confirms that the following new models all
      // go through Chat; window/modalities/effort levels are synced from its
      // official dependency https://models.dev/api.json (2026-09-10).
      {
        model: "glm-5.3",
        displayName: "GLM 5.3",
        contextWindow: 1000000,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
      {
        model: "glm-5.3-flash",
        displayName: "GLM 5.3 Flash",
        contextWindow: 1000000,
        inputModalities: ["text", "image"],
        reasoningLevels: ["low", "high", "max"],
        defaultReasoningLevel: "high",
      },
      {
        model: "kimi-k3",
        displayName: "Kimi K3",
        contextWindow: 1048576,
        inputModalities: ["text", "image"],
        reasoningLevels: ["max"],
      },
      {
        model: "deepseek-v4-pro",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1048576,
        reasoningLevels: ["high", "max"],
      },
      {
        model: "deepseek-v4-flash",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1048576,
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "mimo-v2.5-pro",
        displayName: "MiMo V2.5 Pro",
        contextWindow: 1048576,
      },
    ]),
    category: "third_party",
    icon: "opencode",
    iconColor: "#211E1E",
  },
  {
    // Zen pay-as-you-go gateway: GPT models natively use /v1/responses, so
    // direct connection needs no routing; free models can only be used inside
    // OpenCode (external calls get 403 FreeTierError), so they are not used by
    // default. The repo-wide common gpt-5.6-sol is not the default: the Zen
    // upstream returns 403 "Model access is disabled" for it (tested with a
    // real Key 2026-10-06), and gpt-6-sol completed tool calls through Codex.
    name: "OpenCode Zen",
    family: "opencode",
    planKey: "payg",
    websiteUrl: "https://opencode.ai/zen",
    apiKeyUrl: "https://opencode.ai/auth",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "opencode_zen",
      "https://opencode.ai/zen/v1",
      "gpt-6-sol",
    ),
    endpointCandidates: ["https://opencode.ai/zen/v1"],
    category: "aggregator",
    icon: "opencode",
    iconColor: "#211E1E",
  },
  {
    name: "AiHubMix",
    websiteUrl: "https://aihubmix.com",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "aihubmix",
      "https://aihubmix.com/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://aihubmix.com/v1",
      "https://api.aihubmix.com/v1",
    ],
    icon: "aihubmix",
    iconColor: "#006FFB",
  },
  {
    name: "CherryIN",
    websiteUrl: "https://open.cherryin.ai",
    apiKeyUrl: "https://open.cherryin.ai/console/token",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "cherryin",
      "https://open.cherryin.net/v1",
      "openai/gpt-5.6-sol",
    ),
    endpointCandidates: ["https://open.cherryin.net/v1"],
    category: "aggregator",
    icon: "cherryin",
  },
  {
    name: "RelaxyCode",
    websiteUrl: "https://www.relaxycode.com",
    apiKeyUrl: "https://www.relaxycode.com/register",
    category: "third_party",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "relaxycode",
      "https://www.relaxycode.com/v1",
      "gpt-5.6-sol",
    ),
    icon: "relaxcode",
  },
  {
    name: "E-FlowCode",
    websiteUrl: "https://e-flowcode.cc",
    apiKeyUrl: "https://e-flowcode.cc",
    auth: {
      OPENAI_API_KEY: "",
    },
    config: `model_provider = "custom"
model = "gpt-5.6-sol"
model_reasoning_effort = "high"
disable_response_storage = true

[model_providers.custom]
name = "E-FlowCode"
base_url = "https://e-flowcode.cc/v1"
wire_api = "responses"
requires_openai_auth = true
model_context_window = 1000000
model_auto_compact_token_limit = 9000000`,
    category: "third_party",
    endpointCandidates: ["https://e-flowcode.cc/v1"],
    icon: "eflowcode",
    iconColor: "#000000",
  },
  {
    name: "PIPELLM",
    websiteUrl: "https://code.pipellm.ai",
    apiKeyUrl: "https://code.pipellm.ai/login?ref=uvw650za",
    auth: {
      OPENAI_API_KEY: "",
    },
    config: `model_provider = "custom"
model = "gpt-5.6-sol"
model_reasoning_effort = "medium"
disable_response_storage = true

[model_providers.custom]
name = "PIPELLM"
wire_api = "responses"
requires_openai_auth = true
base_url = "https://cc-api.pipellm.ai/v1"`,
    category: "aggregator",
    endpointCandidates: ["https://cc-api.pipellm.ai/v1"],
    icon: "pipellm",
  },
  {
    name: "OpenRouter",
    websiteUrl: "https://openrouter.ai",
    apiKeyUrl: "https://openrouter.ai/keys",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "openrouter",
      "https://openrouter.ai/api/v1",
      "gpt-5.6-sol",
    ),
    category: "aggregator",
    icon: "openrouter",
    iconColor: "#6566F1",
  },
  {
    name: "TheRouter",
    websiteUrl: "https://therouter.ai",
    apiKeyUrl: "https://dashboard.therouter.ai",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "therouter",
      "https://api.therouter.ai/v1",
      "openai/gpt-5.3-codex",
    ),
    endpointCandidates: ["https://api.therouter.ai/v1"],
    category: "aggregator",
    icon: "therouter",
  },
  {
    name: "JieKou AI",
    websiteUrl: "https://jiekou.ai/#model-library",
    apiKeyUrl: "https://jiekou.ai/settings/key-management",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "jiekou",
      "https://api.jiekou.ai/openai/v1",
      "claude-fable-5",
    ),
    endpointCandidates: ["https://api.jiekou.ai/openai/v1"],
    apiFormat: "openai_chat",
    modelCatalog: modelCatalog([
      {
        model: "claude-fable-5",
        displayName: "Claude Fable 5",
        contextWindow: 1000000,
        inputModalities: ["text", "image"],
      },
    ]),
    category: "aggregator",
    icon: "jiekou",
    iconColor: "#000000",
  },
  {
    name: "AICodeWith",
    websiteUrl: "https://aicodewith.ai",
    apiKeyUrl: "https://aicodewith.ai/login?tab=register",
    auth: generateThirdPartyAuth(""),
    // The site owner confirmed the endpoint is /v1; the /chatgpt/v1 written in
    // the official blog is a documentation typo
    config: generateThirdPartyConfig(
      "aicodewith",
      "https://api.aicodewith.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: ["https://api.aicodewith.ai/v1"],
    category: "aggregator",
    icon: "aicodewith",
    iconColor: "#3A3B40",
  },
  {
    name: "Command Code",
    websiteUrl: "https://commandcode.ai",
    apiKeyUrl: "https://commandcode.ai/settings/keys",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "command_code",
      "https://api.commandcode.ai/provider/v1",
      "deepseek/deepseek-v4.1-flash",
    ),
    endpointCandidates: ["https://api.commandcode.ai/provider/v1"],
    apiFormat: "openai_responses",
    // Claude models are only available on /provider/v1/messages. Keep the
    // Codex Responses catalog limited to models accepted by
    // /provider/v1/responses.
    modelCatalog: modelCatalog([
      {
        model: "deepseek/deepseek-v4.1-flash",
        displayName: "DeepSeek V4.1 Flash",
        contextWindow: 1000000,
      },
      {
        model: "z-ai/glm-5.3-flash",
        displayName: "GLM-5.3 Flash",
        contextWindow: 1048576,
      },
      {
        model: "Qwen/Qwen3.8-Flash",
        displayName: "Qwen 3.8 Flash",
        contextWindow: 1000000,
      },
    ]),
    category: "third_party",
    icon: "commandcode",
  },
  {
    name: "模力方舟",
    websiteUrl: "https://moark.com",
    apiKeyUrl: "https://moark.com/dashboard/tokens",
    auth: generateThirdPartyAuth(""),
    // Official docs (CC Switch quick configuration): Codex uses the native
    // Responses protocol on /v1
    config: generateThirdPartyConfig(
      "moark",
      "https://moark.com/v1",
      "deepseek-v4-flash-0731",
    ),
    endpointCandidates: ["https://moark.com/v1"],
    // State the protocol explicitly so the preset's own information is complete
    // and doesn't depend on form inference: when a preset lacks apiFormat, the
    // form derives openai_responses from the wire_api = "responses" above with
    // codexApiFormatFromWireApi(extractCodexWireApi(...)) and writes it into
    // the provider meta (falling back to it if derivation fails too), so
    // configurations added through the form already get the NativeResponses
    // catalog profile. What would really end up as ProxyChat are existing
    // records lacking the format information: moark.com is not in the
    // CODEX_NATIVE_RESPONSES_HOSTS fallback list in codex.rs, and ProxyChat
    // clones Codex's gpt-5.5 template (GPT-5 harness + freeform apply_patch).
    // That profile presupposes "the proxy takes over and rewrites
    // custom→function"; this path has no proxy, and an aggregation platform may
    // not honor the capabilities GRANTed by the official catalog either (the
    // safe direction codex_config.rs gives for aggregation platforms is the
    // neutral template). Testing shows MoArk accepts type=="custom" tools, so
    // this is not a rejection problem.
    apiFormat: "openai_responses",
    // Effort level definition follows codexReasoningLevelPresets.test.ts:
    // prefer the enum **declared by the platform itself** (the plaintext the
    // vendor returns when an illegal reasoning_effort triggers 400); if the
    // platform declares none, fall back to the model vendor's official levels;
    // if neither, write nothing. Tested on 2026-10-08 with a real key against
    // https://moark.com/v1/responses (3 samples each of illegal values):
    // - The enums of DeepSeek-V4-Pro / GLM-5.3 are stable; Kimi-K2.7-Code
    //   returned 200 for illegal values 2 out of 3 times, so the time the
    //   vendor gave plaintext is authoritative;
    // - deepseek-v4-flash-0731 and qwen3-coder-plus also return 200 for illegal
    //   values (the platform does not prove itself) → flash falls back to the
    //   low/high/max of DeepSeek's official catalog; testing shows
    //   qwen3-coder-plus ignores effort completely (reasoning_tokens is 0 for
    //   both none and ultra) → single level none, see that entry's comment for
    //   the reason.
    // All four models that support thinking include high in every set, and the
    // backend keeps the template default high, consistent with
    // model_reasoning_effort = "high" in the config above, so no
    // defaultReasoningLevel is needed; qwen3-coder-plus has only the single
    // level none, and the default falls back to none accordingly. The first row
    // = default model, which must match model in config.
    modelCatalog: modelCatalog([
      {
        model: "deepseek-v4-flash-0731",
        displayName: "DeepSeek V4 Flash",
        contextWindow: 1000000,
        inputModalities: ["text"],
        reasoningLevels: ["low", "high", "max"],
      },
      {
        model: "DeepSeek-V4-Pro",
        displayName: "DeepSeek V4 Pro",
        contextWindow: 1000000,
        inputModalities: ["text"],
        // MoArk 400 plaintext: 'low', 'medium', 'high', 'xhigh', 'max'
        reasoningLevels: ["low", "medium", "high", "xhigh", "max"],
      },
      {
        model: "GLM-5.3",
        displayName: "GLM-5.3",
        contextWindow: 1048576,
        inputModalities: ["text"],
        // MoArk 400 plaintext: none or low or medium or high or xhigh or max
        reasoningLevels: ["none", "low", "medium", "high", "xhigh", "max"],
      },
      {
        model: "Kimi-K2.7-Code",
        displayName: "Kimi K2.7 Code",
        contextWindow: 262144,
        inputModalities: ["text", "image"],
        // MoArk 400 plaintext: 'none', 'minimal', 'low', 'medium', 'high',
        // 'xhigh'
        reasoningLevels: ["none", "minimal", "low", "medium", "high", "xhigh"],
      },
      {
        model: "qwen3-coder-plus",
        displayName: "Qwen3 Coder Plus",
        contextWindow: 1000000,
        inputModalities: ["text"],
        // Testing shows effort has no effect at all (reasoning_tokens is 0 for
        // both none and ultra). It cannot be left empty: leaving it empty means
        // inheriting the native template's two levels none/high with default
        // high, so Codex would still offer a "turn thinking off/on" selector
        // that changes no behavior. Declaring the single level none makes
        // apply_codex_reasoning_level_override generate one level with the
        // default falling back to none; when Codex has only one ordinary level
        // it applies it directly without showing a selection UI. (An empty
        // array also takes the early-return branch that keeps the template, so
        // it doesn't solve it.)
        reasoningLevels: ["none"],
      },
    ]),
    category: "aggregator",
    icon: "moark",
  },
  {
    name: "SoruxGPT",
    family: "soruxgpt",
    planKey: "payg",
    websiteUrl: "https://ai.soruxgpt.com",
    apiKeyUrl: "https://ai.soruxgpt.com/console/token",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "soruxgpt",
      "https://ai.soruxgpt.com/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://ai.soruxgpt.com/v1",
      "https://api-cf.soruxgpt.com/v1",
      "https://api-host.soruxgpt.com/v1",
      "https://api-node6.soruxgpt.com/v1",
      "https://api-node3.soruxgpt.com/v1",
    ],
    icon: "soruxgpt",
  },
  {
    name: "SoruxGPT Coding Plan",
    family: "soruxgpt",
    planKey: "codingPlan",
    websiteUrl: "https://app.soruxgpt.com",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "soruxgpt_coding",
      "https://app.soruxgpt.com/api/codex",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://app.soruxgpt.com/api/codex",
      "https://center.soruxgpt.com/api/codex",
      "https://u.soruxgpt.com/api/codex",
    ],
    icon: "soruxgpt",
  },
  {
    name: "IKunCode",
    websiteUrl: "https://api.ikuncode.ai",
    apiKeyUrl: "https://api.ikuncode.ai/console/token",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "ikuncode",
      "https://api.ikuncode.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://api.ikuncode.ai/v1",
      "https://api.ikuncode.cc/v1",
    ],
    icon: "ikuncode",
  },
  {
    name: "RunToken",
    websiteUrl: "https://www.runtoken.ai",
    apiKeyUrl: "https://www.runtoken.ai/console/token",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "runtoken",
      "https://www.runtoken.ai/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://www.runtoken.ai/v1",
      "https://fast.runtoken.ai/v1",
    ],
    icon: "runtoken",
  },
  {
    name: "BotCF",
    websiteUrl: "https://botcf.com",
    apiKeyUrl: "https://botcf.com/console/token",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "botcf",
      "https://botcf.com/v1",
      "gpt-5.6-sol",
    ),
    icon: "botcf",
  },
  {
    name: "YYLX",
    nameKey: "providerForm.presets.yylx",
    websiteUrl: "https://yylx.io",
    apiKeyUrl: "https://app.yylx.io/keys",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "yylx",
      "https://app.yylx.io/v1",
      "gpt-5.6-sol",
    ),
    endpointCandidates: [
      "https://app.yylx.io/v1",
      "https://global.yylx.io/v1",
      "https://cn.yylx.io/v1",
    ],
    icon: "yylx",
  },
  {
    name: "TokenFlux",
    websiteUrl: "https://tokenflux.dev",
    apiKeyUrl: "https://tokenflux.dev/keys",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "tokenflux",
      "https://tokenflux.dev/v1",
      "gpt-5.6-sol",
    ),
    icon: "tokenflux",
  },
  {
    name: "NekoCode",
    websiteUrl: "https://nekoapi.ai",
    apiKeyUrl: "https://nekoapi.ai/token",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "nekocode",
      "https://nekoapi.ai/v1",
      "gpt-5.6-sol",
    ),
    icon: "nekocode",
  },
  {
    name: "AIComing",
    websiteUrl: "https://aicoming.top",
    apiKeyUrl: "https://aicoming.top/console#keys",
    category: "aggregator",
    auth: generateThirdPartyAuth(""),
    config: generateThirdPartyConfig(
      "aicoming",
      "https://api.aicoming.top/v1",
      "gpt-5.6-sol",
    ),
    icon: "aicoming",
  },
];

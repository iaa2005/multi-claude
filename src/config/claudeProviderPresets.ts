/**
 * Preset provider configuration templates
 */
import { ProviderCategory } from "../types";
import type { PresetFamilyFields } from "./presetFamilies";

export interface TemplateValueConfig {
  label: string;
  placeholder: string;
  defaultValue?: string;
  editorValue: string;
}

/**
 * Visual theme config of a preset provider
 */
export interface PresetTheme {
  /** Icon type: 'claude' | 'codex' | 'gemini' | 'generic' */
  icon?: "claude" | "codex" | "gemini" | "generic";
  /** Background color (selected state), supports Tailwind class names or hex colors */
  backgroundColor?: string;
  /** Text color (selected state), supports Tailwind class names or hex colors */
  textColor?: string;
}

export interface ProviderPreset extends PresetFamilyFields {
  name: string;
  nameKey?: string; // i18n key for localized display name
  websiteUrl: string;
  // New: third-party/aggregator and similar providers can configure a separate
  // link for obtaining an API Key
  apiKeyUrl?: string;
  settingsConfig: object;
  isOfficial?: boolean; // Marks whether this is an official preset
  isPartner?: boolean; // Marks whether this is a commercial partner
  primePartner?: boolean; // Old pinned-partner flag; the UI no longer reads it from v7 on, and new presets do not write it
  partnerPromotionKey?: string; // i18n key of the partner promotion text
  category?: ProviderCategory; // New: category
  // New: the API Key field name used by this preset (defaults to
  // ANTHROPIC_AUTH_TOKEN)
  apiKeyField?: "ANTHROPIC_AUTH_TOKEN" | "ANTHROPIC_API_KEY";
  // New: template variable definitions, used to replace values in the config
  // dynamically
  templateValues?: Record<string, TemplateValueConfig>; // editorValue stores the live input value in the editor
  // New: list of candidate request URLs (used for address management/speed
  // test)
  endpointCandidates?: string[];
  // New: visual theme config
  theme?: PresetTheme;
  // Icon config
  icon?: string; // Icon name
  iconColor?: string; // Icon color

  // Claude API format (used only by Claude providers)
  // - "anthropic" (default): Anthropic Messages API format, passed through
  //   directly
  // - "openai_chat": OpenAI Chat Completions format, needs format conversion
  // - "openai_responses": OpenAI Responses API format, needs format conversion
  // - "gemini_native": Gemini Native generateContent API format, needs format
  //   conversion
  apiFormat?:
    | "anthropic"
    | "openai_chat"
    | "openai_responses"
    | "gemini_native";

  // Provider type identifier (used for detecting special providers)
  // - "github_copilot": GitHub Copilot provider (needs OAuth authentication)
  // - "codex_oauth": OpenAI Codex via ChatGPT Plus/Pro reverse proxy (needs
  //   OAuth authentication)
  providerType?: "github_copilot" | "codex_oauth" | "xai_oauth";

  // Whether OAuth authentication is needed (rather than an API Key)
  requiresOAuth?: boolean;

  // Whether to hide this preset in the UI (the preset still exists, it is just
  // not shown in the list)
  hidden?: boolean;

  // Full URL used to fetch the model list (overrides the automatic candidate
  // logic)
  // When absent, the backend automatically tries /v1/models, /models and the
  // variants with known compatibility subpaths stripped, based on baseURL.
  modelsUrl?: string;
}

export const providerPresets: ProviderPreset[] = [
  {
    name: "Claude Official",
    websiteUrl: "https://www.anthropic.com/claude-code",
    settingsConfig: {
      env: {},
    },
    isOfficial: true, // Explicitly marked as an official preset
    category: "official",
    theme: {
      icon: "claude",
      backgroundColor: "#D97757",
      textColor: "#FFFFFF",
    },
    icon: "anthropic",
    iconColor: "#D4915D",
  },
  // ===== Sponsor presets: file order matches the README sponsor table (a
  // maintenance convention only; the app always sorts by display name, with no
  // pinning) =====
  {
    name: "Kimi",
    family: "kimi",
    planKey: "payg",
    regionKey: "cn",
    primePartner: true,
    websiteUrl:
      "https://platform.kimi.com?track_id=track-7cf2b91dcde043eda6ef9a95951a042c&aff=cc-switch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.moonshot.cn/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "kimi-k2.7-code",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "kimi-k2.7-code",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "kimi-k2.7-code",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "kimi-k2.7-code",
      },
    },
    category: "cn_official",
    partnerPromotionKey: "kimi",
    icon: "kimi",
    iconColor: "#6366F1",
  },
  // Overseas/Global variant of the API open platform: platform.kimi.ai +
  // api.moonshot.ai endpoint
  {
    name: "Kimi Global",
    family: "kimi",
    planKey: "payg",
    regionKey: "intl",
    websiteUrl:
      "https://platform.kimi.ai?track_id=track-674ed6e2af924a5682a87421f7cf753a&aff=cc-switch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.moonshot.ai/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "kimi-k2.7-code",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "kimi-k2.7-code",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "kimi-k2.7-code",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "kimi-k2.7-code",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.kimi.com/coding/",
        ANTHROPIC_AUTH_TOKEN: "",
        // CLAUDE_CODE_MAX_CONTEXT_TOKENS takes effect only for model ids
        // without the claude- prefix, so the routing endpoint alias
        // kimi-for-coding must be set explicitly (consistent with the
        // codex/hermes/opencode presets)
        ANTHROPIC_MODEL: "kimi-for-coding",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "kimi-for-coding",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "kimi-for-coding",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "kimi-for-coding",
        // Both keys pinned to 256K: compaction window = min(model window,
        // value); when equal to the window the behavior is the same as not
        // setting it, but pinning it explicitly blocks a smaller compaction
        // point delivered by remote experiments. Adjust it by editing the JSON
        // directly; no form field is exposed
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "262144",
        CLAUDE_CODE_AUTO_COMPACT_WINDOW: "262144",
      },
    },
    category: "cn_official",
    icon: "kimi",
    iconColor: "#6366F1",
  },
  {
    name: "Kimi For Coding Global",
    family: "kimi",
    planKey: "coding",
    regionKey: "intl",
    websiteUrl: "https://www.kimi.ai/code?aff=cc-switch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.kimi.ai/coding/",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "kimi-for-coding",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "kimi-for-coding",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "kimi-for-coding",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "kimi-for-coding",
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "262144",
        CLAUDE_CODE_AUTO_COMPACT_WINDOW: "262144",
      },
    },
    category: "cn_official",
    icon: "kimi",
    iconColor: "#6366F1",
  },
  {
    name: "PackyCode",
    websiteUrl: "https://www.packyapi.ai",
    apiKeyUrl: "https://www.packyapi.ai/register?aff=cc-switch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://www.packyapi.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    // Candidate request URLs (used for address management/speed test)
    endpointCandidates: [
      "https://www.packyapi.ai",
      "https://cf.api.fan",
      "https://slb-v1.api.fan",
      "https://www.packyapi.com",
    ],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "packycode", // Promotion text i18n key
    icon: "packycode",
  },
  {
    name: "ZetaAPI",
    websiteUrl: "https://zetaapi.ai",
    apiKeyUrl: "https://zetaapi.ai/go/u117",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.zetaapi.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "zetaapi",
    icon: "zetaapi",
  },
  {
    name: "APINebula",
    websiteUrl: "https://apinebula.ai",
    apiKeyUrl: "https://apinebula.ai/VjM74M",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://apinebula.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://apinebula.ai"],
    category: "third_party",
    isPartner: true,
    partnerPromotionKey: "apinebula",
    icon: "apinebula",
  },
  {
    name: "AICodeMirror",
    websiteUrl: "https://www.aicodemirror.ai",
    apiKeyUrl: "https://www.aicodemirror.ai/register?invitecode=9915W3",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.aicodemirror.ai/api/claudecode",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://api.aicodemirror.ai/api/claudecode"],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "aicodemirror", // Promotion text i18n key
    icon: "aicodemirror",
    iconColor: "#000000",
  },
  {
    name: "PatewayAI",
    websiteUrl: "https://pateway.ai",
    apiKeyUrl: "https://pateway.ai/?ch=etzpm8&aff=WB6M6F67#/",
    apiKeyField: "ANTHROPIC_API_KEY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.pateway.ai",
        ANTHROPIC_API_KEY: "",
      },
    },
    category: "third_party",
    isPartner: true,
    partnerPromotionKey: "patewayai",
    icon: "pateway",
  },
  {
    name: "FennoAI",
    websiteUrl: "https://api.fenno.ai",
    apiKeyUrl:
      "https://api.fenno.ai/register?redirect=/purchase?tab=subscription%26group=16&aff=P9MR3D3PLCNL",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.fenno.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "fenno",
    icon: "fenno",
  },
  {
    name: "RunAPI",
    websiteUrl: "https://runapi.host",
    apiKeyUrl: "https://runapi.host/register?aff=iOKB",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://runapi.host",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://runapi.host", "https://runapi.co"],
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "runapi",
    icon: "runapi",
  },
  {
    name: "OpenModel",
    websiteUrl: "https://www.openmodel.ai",
    apiKeyUrl: "https://www.openmodel.ai?ref=cc-switch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.openmodel.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    isPartner: true,
    icon: "openmodel",
  },
  {
    name: "GrooRoute Pro",
    websiteUrl: "https://grooroute.pro",
    apiKeyUrl: "https://grooroute.xyz/sign-up?aff=qqm9",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://grooroute.pro",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "claude-sonnet-5-5",
      },
    },
    endpointCandidates: ["https://grooroute.pro", "https://grooroute.xyz"],
    category: "aggregator",
    isPartner: true,
    icon: "grooroute",
  },
  {
    name: "Shengsuanyun",
    nameKey: "providerForm.presets.shengsuanyun",
    websiteUrl: "https://www.shengsuanyun.com/?from=CH_4HHXMRYF",
    apiKeyUrl: "https://www.shengsuanyun.com/?from=CH_4HHXMRYF",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://router.shengsuanyun.com/api",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "anthropic/claude-sonnet-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "anthropic/claude-haiku-4.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "anthropic/claude-sonnet-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "anthropic/claude-opus-5",
      },
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "shengsuanyun",
    icon: "shengsuanyun",
  },
  {
    name: "AIGoCode",
    websiteUrl: "https://aigocode.net",
    apiKeyUrl: "https://aigocode.net/invite/CC-SWITCH",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.aigocode.dev",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    // Candidate request URLs (used for address management/speed test)
    endpointCandidates: [
      "https://api.aigocode.dev",
      "https://api.aigocode.app",
    ],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "aigocode", // Promotion text i18n key
    icon: "aigocode",
    iconColor: "#5B7FFF",
  },
  {
    name: "Qiniu",
    nameKey: "providerForm.presets.qiniu",
    websiteUrl: "https://s.qiniu.com/nMvAvy",
    apiKeyUrl: "https://s.qiniu.com/nMvAvy",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.qnaigc.com",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://api.qnaigc.com", "https://api.modelink.ai"],
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "qiniu",
    icon: "qiniu",
  },
  {
    name: "AICoding",
    websiteUrl: "https://aicoding.inc",
    apiKeyUrl: "https://aicoding.inc/i/CCSWITCH",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.aicoding.inc",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://api.aicoding.inc"],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "aicoding", // Promotion text i18n key
    icon: "aicoding",
    iconColor: "#000000",
  },
  {
    name: "SubRouter",
    websiteUrl: "https://subrouter.ai",
    apiKeyUrl: "https://subrouter.ai/register?aff=l3ri",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://subrouter.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "subrouter",
    icon: "subrouter",
  },
  {
    // Baidu AI Cloud TokenPlan resold by FluxA AgentMarket at a partner price:
    // the product page says "purchase it through AgentMarket, then use Baidu AI
    // Cloud's endpoint and
    // API key directly", and the endpoint is taken from the Token Plan
    // Enterprise document of Baidu's international site that it links to
    // (version of 2026-09-16), the team-specific base URL -- which is a
    // different deployment from the domestic personal edition
    // qianfan.baidubce.com/
    // .../personal, do not merge them. The lineup and windows follow the model
    // table on the FluxA product page (glm-5.2 500k ≠ the domestic Qianfan
    // platform's 1M, this is the international team deployment's definition; do
    // not "correct" it after the domestic preset); deepseek-v4-pro-0813 /
    // glm-5.3, marked Coming soon, are not included
    name: "FluxA Token Plan",
    websiteUrl: "https://agentmarket.fluxapay.xyz/",
    apiKeyUrl: "https://agentmarket.fluxapay.xyz/marketplace/tokenplans",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://api.baiduqianfan.ai/anthropic/tokenplan/team",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "deepseek-v4-pro",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "deepseek-v4-pro",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek-v4-pro",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek-v4-pro",
      },
    },
    endpointCandidates: [
      "https://api.baiduqianfan.ai/anthropic/tokenplan/team",
    ],
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "fluxa",
    icon: "fluxa",
  },
  {
    name: "88API",
    websiteUrl: "https://88api.ai",
    apiKeyUrl: "https://88api.ai/sign-up?aff=HSGY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.88api.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://api.88api.ai", "https://88api.ai"],
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "88api",
    icon: "88api",
  },
  {
    name: "APIKEY.FUN",
    websiteUrl: "https://apikey.fan",
    apiKeyUrl: "https://apikey.fan/register?aff=CCSwitch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.apikey.fan",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: [
      "https://api.apikey.fan",
      "https://api.apikey.fun",
      "https://slb.apikey.fun",
    ],
    category: "third_party",
    isPartner: true,
    partnerPromotionKey: "apikeyfun",
    icon: "apikeyfun",
  },
  {
    name: "9527CODE",
    websiteUrl: "https://9527.codes",
    apiKeyUrl: "https://9527.codes/register?aff=e5zI",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://9527.codes",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: [
      "https://9527.codes",
      "https://api.9527.codes",
      "https://cdn.9527.codes",
    ],
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "9527code",
    icon: "9527code",
  },
  {
    name: "ClaudeAPI",
    websiteUrl: "https://www.apito.ai",
    apiKeyUrl: "https://console.apito.ai/agent/register/pQBql2buaqiX3dDS",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://gw.apito.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    icon: "claudeapi",
  },
  {
    name: "Code0",
    websiteUrl: "https://code0.ai",
    apiKeyUrl: "https://code0.ai/agent/register/B2XHxGjGmRvqgznY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://code0.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    icon: "code0",
  },
  {
    name: "TeamoRouter",
    websiteUrl: "https://teamorouter.cn",
    apiKeyUrl:
      "https://teamorouter.cn/?utm_source=cc_switch&utm_medium=referral&utm_campaign=ai_directory",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.teamorouter.cn",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "teamorouter",
    endpointCandidates: [
      "https://api.teamorouter.cn",
      "https://api.teamorouter.com",
    ],
    icon: "teamorouter",
  },
  {
    name: "PPIO",
    websiteUrl: "https://ppio.com",
    apiKeyUrl: "https://ppio.com/activity/ccswitch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.ppio.com/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "deepseek/deepseek-v4-flash-0731",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "deepseek/deepseek-v4-flash-0731",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek/deepseek-v4-flash-0731",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek/deepseek-v4-flash-0731",
      },
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "ppio",
    endpointCandidates: ["https://api.ppio.com/anthropic"],
    modelsUrl: "https://api.ppio.com/openai/v1/models",
    icon: "ppio",
    iconColor: "#2874FF",
  },
  {
    name: "ClaudeCN",
    websiteUrl: "https://claudecn.top",
    apiKeyUrl: "https://claudecn.ai/register?aff=HEL9",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://claudecn.top",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "third_party",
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://ark.cn-beijing.volces.com/api/plan",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "ark-code-latest",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://ark.cn-beijing.volces.com/api/coding",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "ark-code-latest",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://ark.ap-southeast.bytepluses.com/api/coding",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "ark-code-latest",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "ark-code-latest",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://ark.cn-beijing.volces.com/api/compatible",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "doubao-seed-2-1-pro-260628",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "doubao-seed-2-1-pro-260628",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "doubao-seed-2-1-pro-260628",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "doubao-seed-2-1-pro-260628",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.siliconflow.cn",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "Pro/MiniMaxAI/MiniMax-M2.5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "Pro/MiniMaxAI/MiniMax-M2.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "Pro/MiniMaxAI/MiniMax-M2.5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "Pro/MiniMaxAI/MiniMax-M2.5",
      },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.siliconflow.com",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "MiniMaxAI/MiniMax-M3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "MiniMaxAI/MiniMax-M3",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "MiniMaxAI/MiniMax-M3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "MiniMaxAI/MiniMax-M3",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.a6api.com",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.modelverse.cn",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://api.modelverse.cn"],
    category: "aggregator",
    isPartner: true, // Partner
    partnerPromotionKey: "ucloud", // Promotion text i18n key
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://cp.compshare.cn",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://cp.compshare.cn"],
    category: "aggregator",
    isPartner: true, // Partner
    partnerPromotionKey: "ucloud", // Promotion text i18n key (reused)
    icon: "ucloud",
    iconColor: "#000000",
  },
  {
    name: "CCSub",
    websiteUrl: "https://www.ccsub.net",
    apiKeyUrl: "https://www.ccsub.net/register?ref=Y6Z8DXEA",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://www.ccsub.net",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "ccsub",
    icon: "ccsub",
  },
  {
    name: "SSSAiCode",
    websiteUrl: "https://sssaicodeapi.com",
    apiKeyUrl: "https://sssaicodeapi.com/register?ref=DCP0SM",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://node-hk.sssaicodeapi.com/api",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: [
      "https://node-hk.sssaicodeapi.com/api",
      "https://node-hk.sssaiapi.com/api",
      "https://node-cf.sssaicodeapi.com/api",
    ],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "sssaicode", // Promotion text i18n key
    icon: "sssaicode",
    iconColor: "#000000",
  },
  {
    name: "SoleAPI",
    websiteUrl: "https://soleapi.com",
    apiKeyUrl: "https://soleapi.com/r/ccswitch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://soleapi.com",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://soleapi.com"],
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "soleapi",
    icon: "soleapi",
  },
  {
    name: "Micu",
    websiteUrl: "https://www.micuapi.ai",
    apiKeyUrl: "https://www.micuapi.ai/register?aff=aOYQ",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://www.micuapi.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://www.micuapi.ai"],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "micu", // Promotion text i18n key
    icon: "micu",
    iconColor: "#000000",
  },
  {
    name: "RightCode",
    websiteUrl: "https://www.rightapi.ai",
    apiKeyUrl: "https://www.rightapi.ai/register?aff=CCSWITCH",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://www.rightapi.ai/claude",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.cubence.com",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: [
      "https://api.cubence.com",
      "https://api-cf.cubence.com",
      "https://api-dmit.cubence.com",
      "https://api-bwg.cubence.com",
    ],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "cubence", // Promotion text i18n key
    icon: "cubence",
    iconColor: "#000000",
  },
  {
    name: "CrazyRouter",
    websiteUrl: "https://www.crazyrouter.com",
    apiKeyUrl: "https://www.crazyrouter.com/register?aff=OZcm&ref=cc-switch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://cn.crazyrouter.com",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://cn.crazyrouter.com"],
    category: "third_party",
    isPartner: true, // Partner
    partnerPromotionKey: "crazyrouter", // Promotion text i18n key
    icon: "crazyrouter",
    iconColor: "#000000",
  },
  {
    name: "DMXAPI",
    websiteUrl: "https://www.dmxapi.cn",
    apiKeyUrl: "https://www.dmxapi.cn",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://www.dmxapi.cn",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    // Candidate request URLs (used for address management/speed test); the user
    // can choose/override
    endpointCandidates: ["https://www.dmxapi.cn", "https://api.dmxapi.cn"],
    category: "aggregator",
    isPartner: true, // Partner
    partnerPromotionKey: "dmxapi", // Promotion text i18n key
    icon: "dmxapi",
  },
  {
    name: "SudoCode.chat",
    family: "sudocode",
    websiteUrl: "https://sudocode.chat",
    apiKeyUrl:
      "https://sudocode.chat/sign-up?aff=CC-SWITCH&utm_source=cc-switch&utm_medium=sponsor&utm_campaign=ccswitch",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.sudocode.chat",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: [
      "https://api.sudocode.chat",
      "https://api.sudorelay.com",
    ],
    category: "third_party",
    isPartner: true,
    partnerPromotionKey: "sudocode",
    icon: "sudocode",
  },
  {
    name: "SudoCode.us",
    family: "sudocode",
    websiteUrl: "https://sudocode.us",
    apiKeyUrl: "https://sudocode.us",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://sudocode.us",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://sudocode.us", "https://sudocode.run"],
    category: "third_party",
    isPartner: true,
    icon: "sudocode-us",
  },
  {
    name: "XycAi",
    websiteUrl: "https://xycai.us",
    apiKeyUrl: "https://xycai.us/register?aff=Uhu9",
    // Note: this provider uses ANTHROPIC_API_KEY (not ANTHROPIC_AUTH_TOKEN)
    apiKeyField: "ANTHROPIC_API_KEY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://apicdn.xycai.us",
        ANTHROPIC_API_KEY: "",
      },
    },
    endpointCandidates: ["https://apicdn.xycai.us", "https://apicdn.xyc.ai"],
    category: "aggregator",
    isPartner: true,
    partnerPromotionKey: "xycai",
    icon: "xycai",
  },
  // ===== Non-sponsor presets: the app displays them sorted by display name, so
  // the file order here does not affect display =====
  {
    name: "Tu-zi",
    nameKey: "providerForm.presets.tuzi",
    websiteUrl: "https://api.tu-zi.com",
    apiKeyUrl: "https://api.tu-zi.com/token",
    // The Tuzi (`兔子`, "rabbit") documentation requires Claude Code to use
    // ANTHROPIC_API_KEY (x-api-key) rather than AUTH_TOKEN
    apiKeyField: "ANTHROPIC_API_KEY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.tu-zi.com",
        ANTHROPIC_API_KEY: "",
      },
    },
    endpointCandidates: [
      "https://api.tu-zi.com",
      "https://api.ourzhishi.top",
      "https://api.sydney-ai.com",
      "https://apicdn.tu-zi.com",
    ],
    category: "aggregator",
    icon: "tuzi",
  },
  {
    name: "Amux",
    websiteUrl: "https://amux.ai",
    apiKeyUrl: "https://amux.ai",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.amux.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    icon: "amux",
  },
  {
    name: "AtlasCloud",
    websiteUrl: "https://www.atlascloud.ai/console/coding-plan",
    apiKeyUrl: "https://www.atlascloud.ai/console/coding-plan",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.atlascloud.ai",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "zai-org/glm-5.1",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "zai-org/glm-5.1",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "zai-org/glm-5.1",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "zai-org/glm-5.1",
        CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS: "1",
      },
    },
    endpointCandidates: ["https://api.atlascloud.ai"],
    category: "aggregator",
    icon: "atlascloud",
  },
  {
    // The platform's "模型 API 文档" (model API documentation) states that the
    // Claude protocol must disable all beta parameters, so Claude Code has to
    // set CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS. The model market has only two
    // Claude models, sonnet-5 / opus-5, and no Haiku, so the background Haiku
    // tier is pointed to sonnet-5 instead.
    // An AK can only call models already subscribed in the model market.
    name: "Soshow",
    websiteUrl: "https://aimarket.so-show.com",
    apiKeyUrl: "https://aimarket.so-show.com/workbench/access-key",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://maas.so-show.com",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "claude-sonnet-5",
        CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS: "1",
      },
    },
    category: "aggregator",
    icon: "soshow",
  },
  {
    name: "Gemini Native",
    websiteUrl: "https://ai.google.dev/gemini-api",
    apiKeyUrl: "https://aistudio.google.com/app/apikey",
    apiKeyField: "ANTHROPIC_API_KEY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://generativelanguage.googleapis.com",
        ANTHROPIC_API_KEY: "",
        ANTHROPIC_MODEL: "gemini-3.6-flash",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "gemini-3.6-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "gemini-3.6-flash",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "gemini-3.6-flash",
      },
    },
    category: "third_party",
    apiFormat: "gemini_native",
    endpointCandidates: ["https://generativelanguage.googleapis.com"],
    icon: "gemini",
    iconColor: "#4285F4",
  },
  {
    name: "DeepSeek",
    websiteUrl: "https://platform.deepseek.com",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.deepseek.com/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "deepseek-v4-pro",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "deepseek-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek-v4-pro",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek-v4-pro",
      },
    },
    category: "cn_official",
    // The Anthropic compatibility layer is mounted on the /anthropic subpath;
    // /models is a separate endpoint at the root
    modelsUrl: "https://api.deepseek.com/models",
    icon: "deepseek",
    iconColor: "#1E88E5",
  },
  {
    name: "OpenCode Go",
    family: "opencode",
    planKey: "coding",
    websiteUrl: "https://opencode.ai/go",
    apiKeyUrl: "https://opencode.ai/go",
    partnerPromotionKey: "opencode_go",
    // The Go gateway's /v1/messages only accepts x-api-key (Bearer is silently
    // ignored), so ANTHROPIC_API_KEY must be used and it cannot be switched
    // back to ANTHROPIC_AUTH_TOKEN.
    // Connecting directly to the Anthropic endpoint, all Go models except
    // grok-4.5 are usable; the Chat group models (DeepSeek/GLM/Kimi and others)
    // depend on server-side format conversion by the gateway (not promised in
    // any documentation).
    apiKeyField: "ANTHROPIC_API_KEY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://opencode.ai/zen/go",
        ANTHROPIC_API_KEY: "",
        ANTHROPIC_MODEL: "deepseek-v4-flash",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "deepseek-v4-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek-v4-flash",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek-v4-flash",
      },
    },
    category: "third_party",
    endpointCandidates: ["https://opencode.ai/zen/go"],
    icon: "opencode",
    iconColor: "#211E1E",
  },
  {
    // Zen pay-as-you-go gateway: Claude models use /v1/messages natively, so a
    // direct connection needs no routing.
    // Like Go, it only accepts x-api-key (Bearer reports Missing API key).
    // The free models can only be used inside OpenCode (external calls get 403
    // FreeTierError), so they are not used by default.
    name: "OpenCode Zen",
    family: "opencode",
    planKey: "payg",
    websiteUrl: "https://opencode.ai/zen",
    apiKeyUrl: "https://opencode.ai/auth",
    apiKeyField: "ANTHROPIC_API_KEY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://opencode.ai/zen",
        ANTHROPIC_API_KEY: "",
        ANTHROPIC_MODEL: "claude-sonnet-5-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "claude-haiku-4-5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "claude-sonnet-5-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "claude-opus-5-5",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://opencode.ai/zen"],
    icon: "opencode",
    iconColor: "#211E1E",
  },
  {
    // Tencent Cloud Token Plan personal edition (1823/130060, version of
    // 2026-08-21): the two series, general + Hy, share the same endpoint and
    // API Key; the call ID of Auto smart routing is tc-code-latest.
    // Note that it is a separate product line from the TokenHub pay-as-you-go
    // API market (the 1823 line, such as the /v1 endpoint of the Hunyuan
    // preset); a subscription Key can only go through the /plan endpoint
    name: "Tencent Token Plan",
    family: "tencent",
    planKey: "tokenPlan",
    regionKey: "cn",
    websiteUrl: "https://cloud.tencent.com/product/tokenhub",
    apiKeyUrl: "https://console.cloud.tencent.com/tokenhub/tokenplan",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://api.lkeap.cloud.tencent.com/plan/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "tc-code-latest",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "tc-code-latest",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "tc-code-latest",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "tc-code-latest",
      },
    },
    category: "cn_official",
    endpointCandidates: ["https://api.lkeap.cloud.tencent.com/plan/anthropic"],
    // /plan/v3/models tested with a real Key and it works (2026-08-31, returns
    // 19 models included in the plan, with aliases); the
    // enterprise/international endpoints have no /models (404), so only this
    // preset overrides it
    modelsUrl: "https://api.lkeap.cloud.tencent.com/plan/v3/models",
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // International site (Singapore region) personal edition (intl 1300/81315,
    // version of 2026-08-20): the call ID of Auto is auto (unlike the domestic
    // personal edition's tc-code-latest), and the model lineup also differs
    // from the domestic one (no GLM-5/5.1/Hy3, but with GLM-5.2/MiniMax-M3).
    // The endpoint uses the tencentcloudmaas.com domain designated by the
    // international site's documentation (DNS resolution measured to a
    // Singapore node); the domestic site's documentation gives
    // tokenhub-intl.tencentmaas.com for the Singapore region. Keys are
    // independent per site and not valid across sites, so neither is a
    // candidate for the other
    name: "Tencent Token Plan (Intl)",
    family: "tencent",
    planKey: "tokenPlan",
    regionKey: "intl",
    websiteUrl: "https://www.tencentcloud.com/products/tokenhub",
    apiKeyUrl: "https://console.tencentcloud.com/tokenhub/tokenplan",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://tokenhub-intl.tencentcloudmaas.com/plan/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "auto",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "auto",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "auto",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "auto",
      },
    },
    category: "cn_official",
    endpointCandidates: [
      "https://tokenhub-intl.tencentcloudmaas.com/plan/anthropic",
    ],
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // Token Plan enterprise professional package (1823/130659, version of
    // 2026-08-25): the Guangzhou region endpoint is the tencentmaas.com one
    // designated by the domestic site's documentation; the Singapore region has
    // a different model lineup and Keys do not work across sites, see the
    // (Intl) preset
    name: "Tencent Token Plan Enterprise Pro",
    family: "tencent",
    planKey: "enterprisePro",
    regionKey: "cn",
    websiteUrl: "https://cloud.tencent.com/product/tokenhub",
    apiKeyUrl: "https://console.cloud.tencent.com/tokenhub/tokenplan-e",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://tokenhub.tencentmaas.com/plan/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "auto",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "auto",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "auto",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "auto",
      },
    },
    category: "cn_official",
    // The Guangzhou region is the default endpoint; the domestic site's
    // enterprise packages can also choose the Singapore region (the two-region
    // table in 1823/130659, 131173: tokenhub-intl.tencentmaas.com, requires
    // activating the Singapore region, cross-region calls not supported, so it
    // is only a candidate endpoint)
    endpointCandidates: [
      "https://tokenhub.tencentmaas.com/plan/anthropic",
      "https://tokenhub-intl.tencentmaas.com/plan/anthropic",
    ],
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // International site enterprise professional package (intl 1300/81489,
    // version of 2026-08-26): Singapore region, with a model lineup that is a
    // subset of the Guangzhou region's (no GLM-5/5.1/5-Turbo, Kimi-K2.6,
    // MiniMax-M2.7)
    name: "Tencent Token Plan Enterprise Pro (Intl)",
    family: "tencent",
    planKey: "enterprisePro",
    regionKey: "intl",
    websiteUrl: "https://www.tencentcloud.com/products/tokenhub",
    apiKeyUrl: "https://console.tencentcloud.com/tokenhub/tokenplan-e",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://tokenhub-intl.tencentcloudmaas.com/plan/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "auto",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "auto",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "auto",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "auto",
      },
    },
    category: "cn_official",
    // The Singapore region is the default endpoint; the international site's
    // enterprise packages can also choose the Guangzhou region (the two-region
    // table in 1300/81489, 81490: tokenhub.tencentcloudmaas.com, requires
    // activating the Guangzhou region, cross-region calls not supported, so it
    // is only a candidate endpoint)
    endpointCandidates: [
      "https://tokenhub-intl.tencentcloudmaas.com/plan/anthropic",
      "https://tokenhub.tencentcloudmaas.com/plan/anthropic",
    ],
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // Token Plan enterprise light package (1823/131173, version of 2026-08-28):
    // Auto model only
    name: "Tencent Token Plan Enterprise Lite",
    family: "tencent",
    planKey: "enterpriseLite",
    regionKey: "cn",
    websiteUrl: "https://cloud.tencent.com/product/tokenhub",
    apiKeyUrl: "https://console.cloud.tencent.com/tokenhub/tokenplan-e",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://tokenhub.tencentmaas.com/plan/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "auto",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "auto",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "auto",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "auto",
      },
    },
    category: "cn_official",
    // The Guangzhou region is the default endpoint; the domestic site's
    // enterprise packages can also choose the Singapore region (the two-region
    // table in 1823/130659, 131173: tokenhub-intl.tencentmaas.com, requires
    // activating the Singapore region, cross-region calls not supported, so it
    // is only a candidate endpoint)
    endpointCandidates: [
      "https://tokenhub.tencentmaas.com/plan/anthropic",
      "https://tokenhub-intl.tencentmaas.com/plan/anthropic",
    ],
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    // International site enterprise light package (intl 1300/81490): Singapore
    // region (resource scheduling scope is Global), Auto model only
    name: "Tencent Token Plan Enterprise Lite (Intl)",
    family: "tencent",
    planKey: "enterpriseLite",
    regionKey: "intl",
    websiteUrl: "https://www.tencentcloud.com/products/tokenhub",
    apiKeyUrl: "https://console.tencentcloud.com/tokenhub/tokenplan-e",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://tokenhub-intl.tencentcloudmaas.com/plan/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "auto",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "auto",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "auto",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "auto",
      },
    },
    category: "cn_official",
    // The Singapore region is the default endpoint; the international site's
    // enterprise packages can also choose the Guangzhou region (the two-region
    // table in 1300/81489, 81490: tokenhub.tencentcloudmaas.com, requires
    // activating the Guangzhou region, cross-region calls not supported, so it
    // is only a candidate endpoint)
    endpointCandidates: [
      "https://tokenhub-intl.tencentcloudmaas.com/plan/anthropic",
      "https://tokenhub.tencentcloudmaas.com/plan/anthropic",
    ],
    icon: "tencent",
    iconColor: "#0052D9",
  },
  {
    name: "Zhipu GLM",
    family: "zhipu",
    regionKey: "cn",
    websiteUrl: "https://open.bigmodel.cn",
    apiKeyUrl: "https://www.bigmodel.cn/claude-code?ic=RRVJPB5SII",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://open.bigmodel.cn/api/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "glm-5.3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "glm-5.3",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "glm-5.3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "glm-5.3",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.z.ai/api/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "glm-5.3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "glm-5.3",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "glm-5.3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "glm-5.3",
      },
    },
    category: "cn_official",
    icon: "zhipu",
    iconColor: "#0F62FE",
  },
  {
    name: "Baidu Qianfan Coding Plan",
    family: "baidu-qianfan",
    planKey: "codingPlan",
    websiteUrl: "https://cloud.baidu.com/product/qianfan_modelbuilder",
    apiKeyUrl:
      "https://console.bce.baidu.com/qianfan/ais/console/applicationConsole/application",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://qianfan.baidubce.com/anthropic/coding",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "qianfan-code-latest",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "qianfan-code-latest",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "qianfan-code-latest",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "qianfan-code-latest",
      },
    },
    category: "cn_official",
    endpointCandidates: ["https://qianfan.baidubce.com/anthropic/coding"],
    icon: "baidu",
    iconColor: "#2932E1",
  },
  {
    // Token Plan personal edition: sold in place of Coding Plan from 2026-07-13
    // (existing Coding Plans remain usable until expiry, and the old preset is
    // kept). Models = deepseek-v4-pro for all roles, per the official Claude
    // Code setup page (version of 2026-07-30); the Key is the dedicated Key
    // from the subscription page
    name: "Baidu Qianfan Token Plan",
    family: "baidu-qianfan",
    planKey: "tokenPlan",
    websiteUrl: "https://cloud.baidu.com/product/codingplan.html",
    apiKeyUrl: "https://console.bce.baidu.com/qianfan/resource/token-plan",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://qianfan.baidubce.com/anthropic/tokenplan/personal",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "deepseek-v4-pro",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "deepseek-v4-pro",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek-v4-pro",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek-v4-pro",
      },
    },
    category: "cn_official",
    endpointCandidates: [
      "https://qianfan.baidubce.com/anthropic/tokenplan/personal",
    ],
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://dashscope.aliyuncs.com/apps/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "qwen3.8-max",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "qwen3.8-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "qwen3.7-plus",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "qwen3.8-max",
        // When the model id is not claude-*, Claude Code treats it with the
        // default 200K window, so the official value must be pinned explicitly:
        // for the qwen3.8 series context_window = 983616
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "983616",
      },
    },
    category: "cn_official",
    icon: "qianwenai",
    iconColor: "#624AFF",
  },
  {
    name: "千问AI平台 Coding Plan",
    family: "qianwen",
    planKey: "codingPlan",
    websiteUrl: "https://bailian.console.aliyun.com",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://coding.dashscope.aliyuncs.com/apps/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://token-plan.cn-beijing.maas.aliyuncs.com/apps/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "qwen3.8-max",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "qwen3.8-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "qwen3.7-plus",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "qwen3.8-max",
        // The official Token Plan config pins the window too: for the qwen3.8
        // series context_window = 983616
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "983616",
      },
    },
    category: "cn_official",
    icon: "qianwenai",
    iconColor: "#624AFF",
  },
  // ===== QwenCloud (DashScope international site) =====
  // It and the domestic Bailian above are two independent sites: domains,
  // consoles and keys are not interchangeable.
  // Each of the three lines has its own base_url and dedicated API Key, and the
  // official documentation states that a mismatch between key type and base_url
  // gives 401, so they are split into three presets instead of sharing one with
  // candidate addresses.
  {
    name: "QwenCloud",
    family: "qwencloud",
    planKey: "payg",
    websiteUrl: "https://home.qwencloud.com/?utm_content=g_20000002974",
    apiKeyUrl: "https://home.qwencloud.com/api-keys?utm_content=g_20000002975",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://dashscope-intl.aliyuncs.com/apps/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "qwen3.8-max",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "qwen3.8-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "qwen3.7-plus",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "qwen3.8-max",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://coding-intl.dashscope.aliyuncs.com/apps/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "qwen3.7-plus",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "qwen3.7-plus",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "qwen3.7-plus",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "qwen3.7-plus",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "qwen3.8-max",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "qwen3.8-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "qwen3.7-plus",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "qwen3.8-max",
        // The window pinned by the official Claude Code config: for the qwen3.8
        // series context_window = 983616
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "983616",
      },
    },
    category: "cn_official",
    icon: "qwencloud",
    iconColor: "#6336E7",
  },
  {
    name: "StepFun",
    family: "stepfun",
    regionKey: "cn",
    websiteUrl: "https://platform.stepfun.com/step-plan",
    apiKeyUrl: "https://platform.stepfun.com/interface-key",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.stepfun.com/step_plan",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "step-3.5-flash-2603",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "step-3.5-flash-2603",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "step-3.5-flash-2603",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "step-3.5-flash-2603",
      },
    },
    category: "cn_official",
    endpointCandidates: ["https://api.stepfun.com/step_plan"],
    icon: "stepfun",
    iconColor: "#16D6D2",
  },
  {
    name: "StepFun en",
    family: "stepfun",
    regionKey: "intl",
    websiteUrl: "https://platform.stepfun.ai/step-plan",
    apiKeyUrl: "https://platform.stepfun.ai/interface-key",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.stepfun.ai/step_plan",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "step-3.5-flash-2603",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "step-3.5-flash-2603",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "step-3.5-flash-2603",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "step-3.5-flash-2603",
      },
    },
    category: "cn_official",
    endpointCandidates: ["https://api.stepfun.ai/step_plan"],
    icon: "stepfun",
    iconColor: "#16D6D2",
  },
  {
    name: "ModelScope",
    websiteUrl: "https://modelscope.cn",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api-inference.modelscope.cn",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "ZhipuAI/GLM-5.2",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "ZhipuAI/GLM-5.2",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "ZhipuAI/GLM-5.2",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "ZhipuAI/GLM-5.2",
      },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://wanqing.streamlakeapi.com/api/gateway/v1/endpoints/kat-coder-pro-v2.5/claude-code-proxy",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "kat-coder-pro-v2.5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "kat-coder-pro-v2.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "kat-coder-pro-v2.5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "kat-coder-pro-v2.5",
      },
    },
    category: "cn_official",
    icon: "streamlake",
  },
  {
    name: "StreamLake en",
    family: "streamlake",
    regionKey: "intl",
    websiteUrl: "https://console.streamlake.ai",
    apiKeyUrl: "https://console.streamlake.ai/console/api-key",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://vanchin.streamlake.ai/api/gateway/v1/endpoints/kat-coder-pro-v2.5/claude-code-proxy",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "kat-coder-pro-v2.5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "kat-coder-pro-v2.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "kat-coder-pro-v2.5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "kat-coder-pro-v2.5",
      },
    },
    category: "cn_official",
    icon: "streamlake",
  },
  {
    name: "Longcat",
    websiteUrl: "https://longcat.chat/platform",
    apiKeyUrl: "https://longcat.chat/platform/api_keys",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.longcat.chat/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "LongCat-2.0",
        ANTHROPIC_SMALL_FAST_MODEL: "LongCat-2.0",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "LongCat-2.0",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "LongCat-2.0",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "LongCat-2.0",
        CLAUDE_CODE_MAX_OUTPUT_TOKENS: "131072",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.minimax.cn/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        CLAUDE_CODE_AUTO_COMPACT_WINDOW: "1000000",
        ANTHROPIC_MODEL: "MiniMax-M3[1M]",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "MiniMax-M3[1M]",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "MiniMax-M3[1M]",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "MiniMax-M3[1M]",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.minimax.io/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        CLAUDE_CODE_AUTO_COMPACT_WINDOW: "1000000",
        ANTHROPIC_MODEL: "MiniMax-M3[1M]",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "MiniMax-M3[1M]",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "MiniMax-M3[1M]",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "MiniMax-M3[1M]",
      },
    },
    category: "cn_official",
    theme: {
      backgroundColor: "#f64551",
      textColor: "#FFFFFF",
    },
    icon: "minimax",
    iconColor: "#FF6B6B",
  },
  {
    name: "BaiLing",
    websiteUrl: "https://developer.ant-ling.com/zh-CN/docs/",
    apiKeyUrl: "https://chat.ant-ling.com/open",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.ant-ling.com/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "Ling-2.6-1T",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "Ling-2.6-1T",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "Ling-2.6-1T",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "Ling-2.6-1T",
      },
    },
    category: "cn_official",
    icon: "bailing",
  },
  {
    name: "AiHubMix",
    websiteUrl: "https://aihubmix.com",
    apiKeyUrl: "https://aihubmix.com",
    // Note: this provider uses ANTHROPIC_API_KEY (not ANTHROPIC_AUTH_TOKEN)
    apiKeyField: "ANTHROPIC_API_KEY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://aihubmix.com",
        ANTHROPIC_API_KEY: "",
      },
    },
    // Candidate request URLs (used for address management/speed test); the user
    // can choose/override
    endpointCandidates: ["https://aihubmix.com", "https://api.aihubmix.com"],
    category: "aggregator",
    icon: "aihubmix",
    iconColor: "#006FFB",
  },
  {
    name: "CherryIN",
    websiteUrl: "https://open.cherryin.ai",
    apiKeyUrl: "https://open.cherryin.ai/console/token",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://open.cherryin.net",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "anthropic/claude-sonnet-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "anthropic/claude-haiku-4.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "anthropic/claude-sonnet-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "anthropic/claude-opus-5",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://open.cherryin.net"],
    icon: "cherryin",
  },
  {
    name: "RelaxyCode",
    websiteUrl: "https://www.relaxycode.com",
    apiKeyUrl: "https://www.relaxycode.com/register",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://www.relaxycode.com",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "third_party",
    icon: "relaxcode",
  },
  {
    name: "E-FlowCode",
    websiteUrl: "https://e-flowcode.cc",
    apiKeyUrl: "https://e-flowcode.cc",
    settingsConfig: {
      env: {
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_BASE_URL: "https://e-flowcode.cc",
        ENABLE_TOOL_SEARCH: "true",
      },
    },
    category: "third_party",
    endpointCandidates: ["https://e-flowcode.cc"],
    icon: "eflowcode",
    iconColor: "#000000",
  },
  {
    name: "OpenRouter",
    websiteUrl: "https://openrouter.ai",
    apiKeyUrl: "https://openrouter.ai/keys",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://openrouter.ai/api",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "anthropic/claude-sonnet-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "anthropic/claude-haiku-4.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "anthropic/claude-sonnet-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "anthropic/claude-opus-5",
      },
    },
    category: "aggregator",
    icon: "openrouter",
    iconColor: "#6566F1",
  },
  {
    name: "TheRouter",
    websiteUrl: "https://therouter.ai",
    apiKeyUrl: "https://dashboard.therouter.ai",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.therouter.ai",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_API_KEY: "",
        ANTHROPIC_MODEL: "anthropic/claude-sonnet-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "anthropic/claude-haiku-4.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "anthropic/claude-sonnet-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "anthropic/claude-opus-5",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://api.therouter.ai"],
    icon: "therouter",
  },
  {
    name: "Baseten",
    websiteUrl: "https://www.baseten.co",
    apiKeyUrl: "https://app.baseten.co/settings/api_keys",
    // The Anthropic Messages endpoint /v1/messages
    // (docs.baseten.co/development/ model-apis/overview, checked 2026-10-14) is
    // officially marked beta, with Chat Completions recommended for production;
    // if the smoke test fails, change to apiFormat: "openai_chat", with the
    // address unchanged. Authentication only accepts Authorization: Bearer /
    // Api-Key, not x-api-key (verbatim from the Messages OpenAPI), and the
    // default AUTH_TOKEN sends exactly Bearer. Model IDs are fixed versions
    // with no latest alias; haiku uses the small model GLM-5.3-Flash (-Fast is
    // the higher-priced version with the same weights and dedicated compute).
    // The root path + /v1/models is the model list (401 without a Key), so
    // modelsUrl is not overridden
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://inference.baseten.co",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "zai-org/GLM-5.3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "zai-org/GLM-5.3-Flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "zai-org/GLM-5.3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "moonshotai/Kimi-K3",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://inference.baseten.co"],
  },
  {
    name: "Novita AI",
    websiteUrl: "https://novita.ai",
    apiKeyUrl: "https://novita.ai",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.novita.ai/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "zai-org/glm-5.1",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "zai-org/glm-5.1",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "zai-org/glm-5.1",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "zai-org/glm-5.1",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://api.novita.ai/anthropic"],
    // The Anthropic compatibility layer is on the /anthropic subpath, but the
    // OpenAI side is on /openai/v1; the root path left after stripping the
    // suffix has no /models (measured 404), which the generic candidates cannot
    // reach, hence the override
    modelsUrl: "https://api.novita.ai/openai/v1/models",
    icon: "novita",
    iconColor: "#000000",
  },
  {
    name: "Ollama Cloud",
    websiteUrl: "https://ollama.com",
    apiKeyUrl: "https://ollama.com/settings/keys",
    // Official Claude Code direct connection document
    // (docs.ollama.com/integrations/claude-code, checked 2026-10-14): base is
    // https://ollama.com, the Key goes into AUTH_TOKEN, and ANTHROPIC_API_KEY
    // is set to empty. The cloud only accepts Authorization: Bearer and not a
    // standalone x-api-key (docs.ollama.com/api/anthropic-compatibility), and
    // the default AUTH_TOKEN is exactly Bearer. The compatibility layer does
    // not support cache_control or count_tokens.
    // When calling the API, model IDs do not take the :cloud suffix
    // (docs.ollama.com/cloud)
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://ollama.com",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_API_KEY: "",
        ANTHROPIC_MODEL: "glm-5.3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "glm-5.3-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "glm-5.3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "kimi-k3",
      },
    },
    category: "cloud_provider",
    // api.ollama.com / www.ollama.com both 301/308 redirect back to ollama.com,
    // so they are not listed as candidates
    endpointCandidates: ["https://ollama.com"],
    icon: "ollama",
  },
  {
    name: "Meta Model API",
    websiteUrl: "https://dev.meta.ai",
    // The Key is on the "API keys" tab after logging in at dev.meta.ai
    // (dev.meta.ai/docs/ authentication.md, checked 2026-10-14); there is no
    // standalone Key page
    apiKeyUrl: "https://dev.meta.ai",
    // Official Claude Code setup document (dev.meta.ai/docs/coding-agents.md,
    // checked 2026-10-14), verbatim: base without /v1 (Claude Code appends
    // /v1/messages itself), only Authorization: Bearer is accepted, and the Key
    // goes into AUTH_TOKEN rather than ANTHROPIC_API_KEY (x-api-key); all five
    // model variables are pinned to Muse, with Wonder for the main loop/opus
    // and Spark 1.3 for sonnet/haiku/subagents. The two -contributor versions
    // train models on user content and are forbidden. The root path +
    // /v1/models is the model list (401 without a Key), so modelsUrl is not
    // overridden
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.meta.ai",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "muse-wonder-1.0",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "muse-wonder-1.0",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "muse-spark-1.3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "muse-spark-1.3",
        CLAUDE_CODE_SUBAGENT_MODEL: "muse-spark-1.3",
        // Non-first-party hosts turn MCP tool search off by default, and the
        // vendor requires turning it on
        ENABLE_TOOL_SEARCH: "true",
        // When the model id is not claude-*, Claude Code treats it with the
        // default 200K window, so the official value must be pinned explicitly:
        // both models have a window of 1048576 (dev.meta.ai/docs/models.md)
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "1048576",
      },
    },
    category: "cn_official",
    endpointCandidates: ["https://api.meta.ai"],
    icon: "meta",
  },
  {
    name: "DeepInfra",
    websiteUrl: "https://deepinfra.com",
    apiKeyUrl: "https://deepinfra.com/dash/api_keys",
    // Official Claude Code setup document
    // (docs.deepinfra.com/integrations/anthropic.md, checked 2026-10-14): base
    // is /anthropic, without /v1; both Bearer and x-api-key are accepted, so
    // the default AUTH_TOKEN is fine. Tiers and ANTHROPIC_MODEL copy the
    // official table: opus V4 Pro 0813, sonnet/main loop V4 Flash 0731, haiku
    // Ling-3.0-flash; the undated V4 Pro/Flash are superseded early previews
    // and are not used. The fable, subagent and max output variables that the
    // vendor also writes are not added, following the repository convention.
    // /anthropic/v1/models returns 404; the generic candidate /v1/models with
    // /anthropic stripped is publicly readable, so modelsUrl is not overridden
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.deepinfra.com/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "deepseek-ai/DeepSeek-V4-Flash-0731",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "inclusionAI/Ling-3.0-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek-ai/DeepSeek-V4-Flash-0731",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek-ai/DeepSeek-V4-Pro-0813",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://api.deepinfra.com/anthropic"],
  },
  {
    name: "Vercel AI Gateway",
    websiteUrl: "https://vercel.com/ai-gateway",
    apiKeyUrl:
      "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai-gateway%2Fapi-keys",
    // Official Claude Code setup document
    // (vercel.com/docs/ai-gateway/coding-agents/ claude-code, checked
    // 2026-10-14): base is /claude-code, without /v1 (the SDK appends
    // /v1/messages itself, and adding it gives 404), the Key goes into
    // AUTH_TOKEN to send Bearer, and ANTHROPIC_API_KEY is required to be set to
    // empty. Model IDs carry the anthropic/ prefix, and the tiers take the
    // newest Sonnet / Opus / Haiku 5.5 in the platform catalog on the same day
    // (all 1M). The CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY that the
    // official CLI also writes is not added, following the repository
    // convention.
    // /claude-code/v1/models returns IDs with claude-code/…[1m] display
    // prefixes and suffixes, so /coding-agent/v1/models is used instead
    // (publicly readable, clean IDs, language models only)
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://ai-gateway.vercel.sh/claude-code",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_API_KEY: "",
        ANTHROPIC_MODEL: "anthropic/claude-sonnet-5.5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "anthropic/claude-haiku-5.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "anthropic/claude-sonnet-5.5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "anthropic/claude-opus-5.5",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://ai-gateway.vercel.sh/claude-code"],
    modelsUrl: "https://ai-gateway.vercel.sh/coding-agent/v1/models",
    icon: "vercel",
  },
  {
    name: "Nebius Token Factory",
    websiteUrl: "https://nebius.com/token-factory",
    apiKeyUrl: "https://tokenfactory.nebius.com/project/api-keys",
    // Formerly Nebius AI Studio. The official OpenAPI
    // (api.tokenfactory.nebius.com/ openapi.json, checked 2026-10-14) only has
    // OpenAI paths such as /v1/chat/completions and /v1/responses, and declares
    // only HTTPBearer for authentication; POST /v1/messages measured 404, there
    // is no Anthropic endpoint, so only openai_chat routing is possible. base
    // without /v1; the adapter appends /v1/chat/completions itself (same as
    // Nvidia). Models are taken from the same-day snapshot of the official
    // public catalog tokenfactory.nebius.com/api/public/models_info, using
    // fixed-version IDs: main model GLM-5.3, haiku tier GLM-5.3-Flash (both
    // with a 1024000 window). The /v1/models of the generic candidates exists
    // (401 without a Key), so modelsUrl is not overridden
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.tokenfactory.nebius.com",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "zai-org/GLM-5.3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "zai-org/GLM-5.3-Flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "zai-org/GLM-5.3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "zai-org/GLM-5.3",
      },
    },
    category: "aggregator",
    apiFormat: "openai_chat",
    endpointCandidates: ["https://api.tokenfactory.nebius.com"],
  },
  {
    name: "Groq",
    websiteUrl: "https://groq.com",
    apiKeyUrl: "https://console.groq.com/keys",
    // The OpenAI-compatible base is https://api.groq.com/openai/v1
    // (console.groq.com/ docs/openai, checked 2026-10-14), with Bearer
    // authentication. /anthropic/v1/models is online, but POST
    // /anthropic/v1/messages measured 404, and neither the official
    // documentation nor the changelog mentions an Anthropic endpoint, so only
    // openai_chat routing is possible; after the adapter builds
    // /openai/v1/v1/... it deduplicates /v1/v1, landing on
    // /openai/v1/chat/completions. base ends in /v1, and the model list is
    // probed automatically at {base}/models (401 without a Key), so modelsUrl
    // is not written. The only self-service Production models usable for coding
    // are the two gpt-oss models (console.groq.com/docs/models, same day): main
    // 120b, haiku tier 20b; qwen3.8-27b is Preview with a maximum output of
    // only 16384 and is not included
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.groq.com/openai/v1",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "openai/gpt-oss-120b",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "openai/gpt-oss-20b",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "openai/gpt-oss-120b",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "openai/gpt-oss-120b",
        // When the model id is not claude-*, Claude Code treats it with the
        // default 200K window, so the official value must be pinned explicitly:
        // both gpt-oss models have context window = 131072
        // (console.groq.com/docs/model/openai/gpt-oss-120b)
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "131072",
      },
    },
    category: "aggregator",
    apiFormat: "openai_chat",
    endpointCandidates: ["https://api.groq.com/openai/v1"],
  },
  {
    name: "SambaNova",
    websiteUrl: "https://sambanova.ai",
    apiKeyUrl: "https://cloud.sambanova.ai/apis",
    // Official Claude Code setup document, Option A direct connection
    // (docs.sambanova.ai/docs/en/ integrations/claude-code, checked
    // 2026-10-14): base is https://api.sambanova.ai, without /v1 (the
    // troubleshooting table in the document says including /v1 gives 404;
    // measured: /v1/v1/messages 404, /v1/messages 401 without a Key). Both
    // Bearer and x-api-key are accepted, so the default AUTH_TOKEN is fine.
    // Models follow the official document with MiniMax-M3 for all tiers
    // (Preview; the vendor says it may be taken down in the short term, in
    // which case switch to the Production gpt-oss-120b); the vendor stresses
    // that the haiku tier must be set too, otherwise background tasks fail.
    // No [1M] suffix is added: the window is handled as the default 200K, more
    // conservative than the 1048576 declared by the platform, and whether the
    // upstream accepts the context-1m beta header is unconfirmed. The OpenAPI
    // states that thinking enabled/adaptive on v1 returns 400, which
    // contradicts the official document saying it can be connected directly;
    // not tested with a real Key.
    // DeepSeek-V3.1 has a maximum output of only 7168, below Claude Code's
    // default max_tokens, so it is not used.
    // /v1/models is publicly readable, so the default probing is enough and
    // modelsUrl is not written
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.sambanova.ai",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "MiniMax-M3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "MiniMax-M3",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "MiniMax-M3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "MiniMax-M3",
      },
    },
    category: "cloud_provider",
    endpointCandidates: ["https://api.sambanova.ai"],
  },
  {
    name: "DigitalOcean",
    websiteUrl: "https://www.digitalocean.com/products/ai-platform",
    apiKeyUrl: "https://cloud.digitalocean.com/model-studio/manage-keys",
    // Formerly Gradient, now called DigitalOcean AI Platform; the inference
    // service is called Inference in the documentation.
    // Official Coding Agents document
    // (docs.digitalocean.com/products/inference/how-to/ use-with-coding-agents,
    // checked 2026-10-14): base is https://inference.do-ai.run, without /v1
    // (another Messages document writes .../v1/messages, which is the full
    // path; filling it in as is would build /v1/v1/messages, measured 404;
    // /v1/messages 401 without a Key). The Messages example in the API
    // reference uses Bearer, so the default AUTH_TOKEN is fine; the Key starts
    // with doo-v1-. The troubleshooting table states that BETA flags cause
    // authentication failure, so CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS must be
    // set.
    // The official config only sets base and uses the haiku/sonnet/opus/fable
    // aliases, and the API reference says model can be a native Claude ID such
    // as claude-opus-4-6, so the four tier model variables are not written and
    // native IDs pass through; Claude Code can then recognize the 1M window and
    // thinking levels as usual. Whether new native IDs (such as Sonnet / Haiku
    // 5.5) can be mapped has not been tested with a real Key. Tier 1 / Tier 2
    // accounts cannot use any Anthropic model
    // (docs.digitalocean.com/products/inference/details/limits).
    // /v1/messages/count_tokens measured 404. /v1/models exists (401 without a
    // Key), so the default probing is enough and modelsUrl is not written
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://inference.do-ai.run",
        ANTHROPIC_AUTH_TOKEN: "",
        CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS: "1",
      },
    },
    category: "cloud_provider",
    endpointCandidates: ["https://inference.do-ai.run"],
  },
  {
    name: "Hugging Face",
    websiteUrl: "https://huggingface.co/inference/models",
    apiKeyUrl:
      "https://huggingface.co/settings/tokens/new?ownUserPermissions=inference.serverless.write&tokenType=fineGrained",
    // Inference Providers routing. Official Claude Code setup document
    // (huggingface.co/docs/ inference-providers/integrations/claude-code,
    // checked 2026-10-14): base is https://router.huggingface.co, without /v1
    // (measured: GET /v1/messages and /v1/messages/count_tokens both 405, so
    // the routes exist). The Key is a fine-grained token with "Make calls to
    // Inference Providers" checked; the example sends Bearer, so the default
    // AUTH_TOKEN is fine; whether sending only x-api-key passes is unconfirmed.
    // Model IDs are all pinned to the upstream :baseten: the documentation says
    // that specifying the upstream makes the route deterministic, while
    // omitting it picks by throughput and switches automatically, and the
    // prompt cache prefix is lost as soon as the upstream changes. The cost is
    // that there is no failover: if Baseten is down the request simply fails.
    // Baseten offers all of these models and their windows are all 1048576
    // (same-day snapshot of the public /v1/models).
    // IDs without the claude- prefix are counted as 200K by default, so
    // CLAUDE_CODE_MAX_CONTEXT_TOKENS is written following the official
    // hf-claude launcher. /v1/models is publicly readable (the returned IDs
    // carry no upstream suffix), so the default probing is enough and modelsUrl
    // is not written
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://router.huggingface.co",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "zai-org/GLM-5.3:baseten",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "zai-org/GLM-5.3-Flash:baseten",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "zai-org/GLM-5.3:baseten",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "zai-org/GLM-5.3:baseten",
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "1048576",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://router.huggingface.co"],
    icon: "huggingface",
  },
  {
    name: "Microsoft Foundry",
    websiteUrl: "https://azure.microsoft.com/en-us/products/ai-foundry",
    // Both the Key and the Target URI are on the Details tab under Build →
    // Models → deployment in the Foundry portal (in the Azure portal it is the
    // resource's Keys and Endpoint); there is no page that leads directly to
    // the Key
    apiKeyUrl: "https://ai.azure.com/",
    // Formerly Azure AI Foundry. Official deployment document
    // (learn.microsoft.com/en-us/azure/
    // foundry/foundry-models/how-to/use-foundry-models-claude, checked
    // 2026-10-14):
    // base is https://<resource-name>.services.ai.azure.com/anthropic, without
    // /v1 (measured: /anthropic/v1/messages 401 without a Key, 404 without
    // /v1), with the resource name filled in by the user.
    // The REST example sends x-api-key, and Anthropic's document
    // (platform.claude.com/docs/en/
    // build-with-claude/claude-in-microsoft-foundry) agrees with the official
    // foundry-sdk, so the Key goes into ANTHROPIC_API_KEY; a Hermes user
    // reports x-api-key 401 while Bearer works (hermes-agent #26970 / #29414),
    // not tested with a real Key. The model name to fill in is the deployment
    // name, which defaults to the model ID and cannot be changed after
    // deployment, so a custom name must be changed here to match; the Mythos
    // series only accepts Entra and is not included. With ANTHROPIC_BASE_URL
    // Claude Code treats it as an ordinary gateway, and cloud_provider does not
    // automatically add AUTO_MODE_SERVER=0, so it is written by hand. Foundry
    // does not support the Models API (same document), so "获取模型列表" (fetch model
    // list) fails and modelsUrl is not written. The native
    // CLAUDE_CODE_USE_FOUNDRY mode has no BASE_URL and cannot go through local
    // routing, so it is not used. It requires a paid Azure subscription and
    // subscribing to Claude in the Marketplace; student, trial and CSP
    // subscriptions are not eligible; a subscription with ZDR enabled returns
    // 400 when calling a Covered Model
    apiKeyField: "ANTHROPIC_API_KEY",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://${AZURE_RESOURCE_NAME}.services.ai.azure.com/anthropic",
        ANTHROPIC_API_KEY: "",
        ANTHROPIC_MODEL: "claude-opus-5-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "claude-haiku-5-5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "claude-sonnet-5-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "claude-opus-5-5",
        CLAUDE_CODE_AUTO_MODE_SERVER: "0",
      },
    },
    category: "cloud_provider",
    templateValues: {
      AZURE_RESOURCE_NAME: {
        label: "Azure Resource Name",
        placeholder: "my-foundry-resource",
        editorValue: "",
      },
    },
    icon: "azure",
    iconColor: "#0078D4",
  },
  {
    name: "Fireworks AI",
    websiteUrl: "https://fireworks.ai",
    apiKeyUrl: "https://app.fireworks.ai/settings/users/api-keys",
    // Official Anthropic compatibility document (docs.fireworks.ai/tools-sdks/
    // anthropic-compatibility, checked 2026-10-14): base is
    // https://api.fireworks.ai/inference, without /v1 (measured:
    // /inference/v1/messages with an unknown model 404 "Model not found",
    // /inference/messages 404 "Path not found"), Bearer authentication; the
    // documentation says putting the Key in ANTHROPIC_API_KEY may trigger "Not
    // logged in", so the default AUTH_TOKEN is used. Model IDs are written in
    // full as accounts/fireworks/models/<id>:
    // the official Claude Code example uses the full name, and not every short
    // ID resolves (the short ID glm-5p2 gives 404, the full name 401). The
    // drifting aliases glm-latest / kimi-latest are not used; instead the fixed
    // IDs they currently point to are written, per the official Open Models
    // page (docs.fireworks.ai/nexus/open-models). Tiering follows the official
    // recommended models page (docs.fireworks.ai/guides/recommended-models):
    // Kimi K3 as Opus, DeepSeek V4.1 Flash as Haiku, GLM 5.3 as the coding
    // workhorse. GLM 5.3 accepts text only, so pasting an image at the default
    // tier fails. The compatibility layer does not support cache_control or
    // server-side tools, count_tokens measured 404, and max_tokens is required.
    // The US-only node us.api.fireworks.ai is about 50% more expensive on the
    // standard tier (docs.fireworks.ai/serverless/pricing), so it is not put in
    // the candidates.
    // /inference/v1/models returns 401 without a Key and the path exists, so
    // the default probing is enough and modelsUrl is not written
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.fireworks.ai/inference",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "accounts/fireworks/models/glm-5p3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL:
          "accounts/fireworks/models/deepseek-v4p1-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "accounts/fireworks/models/glm-5p3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "accounts/fireworks/models/kimi-k3",
      },
    },
    category: "cloud_provider",
    endpointCandidates: ["https://api.fireworks.ai/inference"],
  },
  {
    name: "Mistral AI",
    websiteUrl: "https://mistral.ai",
    apiKeyUrl: "https://console.mistral.ai/api-keys",
    // The official OpenAPI (docs.mistral.ai/openapi.yaml, checked 2026-10-14)
    // only lists /v1/chat/completions, with Bearer authentication. /v1/messages
    // and /v1/responses measured 401 without a Key (not 404, so the gateway has
    // the routes configured), but neither the documentation nor the changelog
    // mentions them, so until tested with a real Key only openai_chat routing
    // is used; base without /v1, the adapter appends /v1/chat/completions
    // itself (same as Nebius). Models are taken from the official model table
    // (docs.mistral.ai/ models.md, same day), using fixed-version IDs: main
    // model Mistral Medium 3.5, haiku tier Mistral Small 4, both GA. The whole
    // Devstral series has been taken offline (these two are the official
    // replacements); Codestral is positioned for completion / FIM and is not
    // used as the agent workhorse. ChatCompletionRequest does not accept extra
    // fields and has no stream_options; whether the
    // stream_options.include_usage that the conversion layer adds to streaming
    // requests will be rejected with 422, and whether content turned into an
    // array of thinking/text chunks when reasoning is on can be parsed, have
    // both not been tested with a real Key. /v1/models returns 401 without a
    // Key, so the default probing is enough and modelsUrl is not written
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.mistral.ai",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "mistral-medium-3-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "mistral-small-2603",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "mistral-medium-3-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "mistral-medium-3-5",
        // The vendor only writes "256k" for both windows (model cards
        // docs.mistral.ai/models/ mistral-medium-3-5-26-04.md and
        // mistral-small-4-0-26-03.md, same day), and the rule is prompt +
        // max_tokens ≤ window; models.dev records 262144, so the smaller 256000
        // is pinned
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "256000",
        CLAUDE_CODE_AUTO_COMPACT_WINDOW: "256000",
      },
    },
    category: "cn_official",
    apiFormat: "openai_chat",
    endpointCandidates: ["https://api.mistral.ai"],
    icon: "mistral",
    // Hidden for now: the two conversion layer risks above (stream_options may
    // give 422, reasoning chunk arrays) mean it is not shown in the list until
    // a real-Key smoke test passes
    hidden: true,
  },
  {
    name: "Cloudflare AI Gateway",
    websiteUrl: "https://developers.cloudflare.com/ai-gateway/",
    // A token can also be created on the gateway settings page
    // dash.cloudflare.com/?to=/:account/ai/ai-gateway
    // (developers.cloudflare.com/ai-gateway/get-started, checked 2026-10-14)
    apiKeyUrl: "https://dash.cloudflare.com/profile/api-tokens",
    // Uses the vendor's native passthrough endpoint: base is
    // https://gateway.ai.cloudflare.com/v1/<account ID>/
    // <gateway ID>/anthropic, without /v1 (official Claude Code setup page
    // developers.
    // cloudflare.com/ai-gateway/integrations/coding-agents/claude-code, checked
    // 2026-10-14). That page puts the gateway token in ANTHROPIC_API_KEY and
    // then adds a cf-aig-authorization header via ANTHROPIC_CUSTOM_HEADERS, but
    // local routing does not forward custom headers, so a card relying on it
    // for authentication would get 401 when routed. The official Claude Desktop
    // setup page (…/coding-agents/ claude-desktop, same day) says for the same
    // endpoint to send the gateway token directly as Bearer (the header is
    // added only when the Key is your own Anthropic Key), so the default
    // AUTH_TOKEN is used to send Bearer: the token is filled in only once, and
    // routing mode works too. Not tested with a real Key: the Unified Billing
    // page says that a vendor Key carried in the request is forwarded to the
    // vendor as is, so whether a Bearer gateway token will be taken as an
    // Anthropic Key and forwarded is unknown.
    // The gateway ID defaults to default (created automatically by the first
    // authenticated request, get-started, same day), and the token needs AI
    // Gateway Run permission. Uses either Unified Billing prepayment (5%
    // charged on top-up, inference at the vendor's list price) or BYOK storing
    // your own Key. Models use Anthropic's native hyphenated IDs (dotted IDs
    // belong to the unified REST API and are not used here), and all three have
    // 1M windows (developers.cloudflare.com/ai/models, same day). With
    // ANTHROPIC_BASE_URL Claude Code treats it as an ordinary gateway, and
    // cloud_provider does not automatically add AUTO_MODE_SERVER=0, so it is
    // written by hand (same as Microsoft Foundry)
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://gateway.ai.cloudflare.com/v1/${ACCOUNT_ID}/${GATEWAY_ID}/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "claude-sonnet-5-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "claude-haiku-5-5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "claude-sonnet-5-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "claude-opus-5-5",
        CLAUDE_CODE_AUTO_MODE_SERVER: "0",
      },
    },
    category: "cloud_provider",
    templateValues: {
      ACCOUNT_ID: {
        label: "Account ID",
        placeholder: "32-character account ID",
        editorValue: "",
      },
      GATEWAY_ID: {
        label: "Gateway ID",
        placeholder: "default",
        defaultValue: "default",
        editorValue: "default",
      },
    },
    icon: "cloudflare",
  },
  {
    name: "GitHub Copilot",
    websiteUrl: "https://github.com/features/copilot",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.githubcopilot.com",
        ANTHROPIC_MODEL: "claude-sonnet-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "claude-haiku-4.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "claude-sonnet-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "claude-sonnet-5",
      },
    },
    category: "third_party",
    apiFormat: "openai_chat",
    providerType: "github_copilot",
    requiresOAuth: true,
    icon: "github",
    iconColor: "#000000",
  },
  {
    name: "Codex",
    websiteUrl: "https://openai.com/chatgpt/pricing",
    settingsConfig: {
      env: {
        // base_url is forcibly rewritten by the proxy backend to
        // chatgpt.com/backend-api/codex
        // The user does not need to configure it
        ANTHROPIC_BASE_URL: "https://chatgpt.com/backend-api/codex",
        ANTHROPIC_MODEL: "gpt-5.6-sol",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "gpt-5.6-luna",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "gpt-5.6-sol",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "gpt-5.6-sol",
        // Claude Code falls back to a 200K context window for unrecognized
        // non-Claude model ids. The ChatGPT Codex backend catalogs gpt-5.6-sol
        // at a 372K window with a ~353K effective budget (openai/codex#31860),
        // not the 1.05M API window. Pin both knobs: the compact window equals
        // min(model window, value), so matching the window is behavior-neutral
        // today but shields the compact trigger from remote-config experiments.
        // Tweak these directly in the JSON editor; no form fields on purpose.
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "372000",
        CLAUDE_CODE_AUTO_COMPACT_WINDOW: "372000",
      },
    },
    category: "third_party",
    apiFormat: "openai_responses",
    providerType: "codex_oauth",
    requiresOAuth: true,
    icon: "openai",
    iconColor: "#000000",
  },
  {
    name: "xAI (Grok)",
    websiteUrl: "https://x.ai/grok",
    settingsConfig: {
      env: {
        // The proxy enforces both this origin and the Responses wire format.
        ANTHROPIC_BASE_URL: "https://api.x.ai/v1",
        ANTHROPIC_MODEL: "grok-4.5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "grok-4.5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "grok-4.5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "grok-4.5",
        // Claude Code falls back to 200K for non-Claude model ids; grok-4.5
        // has a 500K window (same as grok_config::DEFAULT_CONTEXT_WINDOW).
        CLAUDE_CODE_MAX_CONTEXT_TOKENS: "500000",
      },
    },
    category: "third_party",
    apiFormat: "openai_responses",
    providerType: "xai_oauth",
    requiresOAuth: true,
    icon: "xai",
    iconColor: "#000000",
  },
  {
    name: "Nvidia",
    websiteUrl: "https://build.nvidia.com",
    apiKeyUrl: "https://build.nvidia.com/settings/api-keys",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://integrate.api.nvidia.com",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "moonshotai/kimi-k3",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "moonshotai/kimi-k3",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "moonshotai/kimi-k3",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "moonshotai/kimi-k3",
      },
    },
    category: "aggregator",
    apiFormat: "openai_chat",
    icon: "nvidia",
    iconColor: "#000000",
  },
  {
    name: "PIPELLM",
    websiteUrl: "https://code.pipellm.ai",
    apiKeyUrl: "https://code.pipellm.ai/login?ref=uvw650za",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://cc-api.pipellm.ai",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "claude-opus-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "claude-haiku-4-5-20251001",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "claude-sonnet-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "claude-opus-5",
      },
    },
    category: "aggregator",
    icon: "pipellm",
  },
  {
    name: "Xiaomi MiMo",
    family: "xiaomi-mimo",
    planKey: "payg",
    websiteUrl: "https://platform.xiaomimimo.com",
    apiKeyUrl: "https://platform.xiaomimimo.com/#/console/api-keys",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.xiaomimimo.com/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "mimo-v2.6-pro",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "mimo-v2.6-pro",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "mimo-v2.6-pro",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "mimo-v2.6-pro",
      },
    },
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
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://token-plan-cn.xiaomimimo.com/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "mimo-v2.6-pro",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "mimo-v2.6-pro",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "mimo-v2.6-pro",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "mimo-v2.6-pro",
      },
    },
    category: "cn_official",
    icon: "xiaomimimo",
    iconColor: "#000000",
  },
  {
    name: "AWS Bedrock (AKSK)",
    family: "aws-bedrock",
    planKey: "aksk",
    websiteUrl: "https://aws.amazon.com/bedrock/",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://bedrock-runtime.${AWS_REGION}.amazonaws.com",
        AWS_ACCESS_KEY_ID: "${AWS_ACCESS_KEY_ID}",
        AWS_SECRET_ACCESS_KEY: "${AWS_SECRET_ACCESS_KEY}",
        AWS_REGION: "${AWS_REGION}",
        ANTHROPIC_MODEL: "global.anthropic.claude-opus-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL:
          "global.anthropic.claude-haiku-4-5-20251001-v1:0",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "global.anthropic.claude-sonnet-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "global.anthropic.claude-opus-5",
        CLAUDE_CODE_USE_BEDROCK: "1",
      },
    },
    category: "cloud_provider",
    templateValues: {
      AWS_REGION: {
        label: "AWS Region",
        placeholder: "us-west-2",
        editorValue: "us-west-2",
      },
      AWS_ACCESS_KEY_ID: {
        label: "Access Key ID",
        placeholder: "AKIA...",
        editorValue: "",
      },
      AWS_SECRET_ACCESS_KEY: {
        label: "Secret Access Key",
        placeholder: "your-secret-key",
        editorValue: "",
      },
    },
    icon: "aws",
    iconColor: "#FF9900",
  },
  {
    name: "AWS Bedrock (API Key)",
    family: "aws-bedrock",
    planKey: "apiKey",
    websiteUrl: "https://aws.amazon.com/bedrock/",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL:
          "https://bedrock-runtime.${AWS_REGION}.amazonaws.com",
        // Claude Code reads the Bedrock API Key only from this variable; it
        // does not accept the top-level apiKey
        AWS_BEARER_TOKEN_BEDROCK: "",
        AWS_REGION: "${AWS_REGION}",
        ANTHROPIC_MODEL: "global.anthropic.claude-opus-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL:
          "global.anthropic.claude-haiku-4-5-20251001-v1:0",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "global.anthropic.claude-sonnet-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "global.anthropic.claude-opus-5",
        CLAUDE_CODE_USE_BEDROCK: "1",
      },
    },
    category: "cloud_provider",
    templateValues: {
      AWS_REGION: {
        label: "AWS Region",
        placeholder: "us-west-2",
        editorValue: "us-west-2",
      },
    },
    icon: "aws",
    iconColor: "#FF9900",
  },
  {
    name: "JieKou AI",
    websiteUrl: "https://jiekou.ai/#model-library",
    apiKeyUrl: "https://jiekou.ai/settings/key-management",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.jiekou.ai/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "claude-fable-5",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "claude-fable-5",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "claude-fable-5",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "claude-fable-5",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://api.jiekou.ai/anthropic"],
    // Same as Novita: Anthropic is on /anthropic and OpenAI on /openai/v1, and
    // the root path has no /models (measured 404), which the generic candidates
    // cannot reach, hence the override
    modelsUrl: "https://api.jiekou.ai/openai/v1/models",
    icon: "jiekou",
    iconColor: "#000000",
  },
  {
    name: "AICodeWith",
    websiteUrl: "https://aicodewith.ai",
    apiKeyUrl: "https://aicodewith.ai/login?tab=register",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.aicodewith.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://api.aicodewith.ai"],
    icon: "aicodewith",
    iconColor: "#3A3B40",
  },
  {
    name: "Command Code",
    websiteUrl: "https://commandcode.ai",
    apiKeyUrl: "https://commandcode.ai/settings/keys",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.commandcode.ai/provider",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "deepseek/deepseek-v4.1-flash",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "deepseek/deepseek-v4.1-flash",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek/deepseek-v4.1-flash",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek/deepseek-v4.1-flash",
      },
    },
    category: "third_party",
    apiFormat: "openai_chat",
    endpointCandidates: ["https://api.commandcode.ai/provider"],
    modelsUrl: "https://api.commandcode.ai/provider/v1/models",
    icon: "commandcode",
  },
  {
    name: "模力方舟",
    websiteUrl: "https://moark.com",
    apiKeyUrl: "https://moark.com/dashboard/tokens",
    settingsConfig: {
      env: {
        // The official documentation (CC Switch quick configuration) designates
        // Claude Code to use the Anthropic native entry
        ANTHROPIC_BASE_URL: "https://moark.com/anthropic",
        ANTHROPIC_AUTH_TOKEN: "",
        ANTHROPIC_MODEL: "deepseek-v4-flash-0731",
        ANTHROPIC_DEFAULT_HAIKU_MODEL: "deepseek-v4-flash-0731",
        ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek-v4-flash-0731",
        ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek-v4-flash-0731",
      },
    },
    category: "aggregator",
    endpointCandidates: ["https://moark.com/anthropic"],
    icon: "moark",
  },
  {
    name: "SoruxGPT",
    family: "soruxgpt",
    planKey: "payg",
    websiteUrl: "https://ai.soruxgpt.com",
    apiKeyUrl: "https://ai.soruxgpt.com/console/token",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://ai.soruxgpt.com",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: [
      "https://ai.soruxgpt.com",
      "https://api-cf.soruxgpt.com",
      "https://api-host.soruxgpt.com",
      "https://api-node6.soruxgpt.com",
      "https://api-node3.soruxgpt.com",
    ],
    category: "aggregator",
    icon: "soruxgpt",
  },
  {
    name: "SoruxGPT Coding Plan",
    family: "soruxgpt",
    planKey: "codingPlan",
    websiteUrl: "https://app.soruxgpt.com",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://app.soruxgpt.com/api/cc",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: [
      "https://app.soruxgpt.com/api/cc",
      "https://center.soruxgpt.com/api/cc",
      "https://u.soruxgpt.com/api/cc",
    ],
    category: "aggregator",
    icon: "soruxgpt",
  },
  {
    name: "IKunCode",
    websiteUrl: "https://api.ikuncode.ai",
    apiKeyUrl: "https://api.ikuncode.ai/console/token",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.ikuncode.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://api.ikuncode.ai", "https://api.ikuncode.cc"],
    category: "aggregator",
    icon: "ikuncode",
  },
  {
    name: "RunToken",
    websiteUrl: "https://www.runtoken.ai",
    apiKeyUrl: "https://www.runtoken.ai/console/token",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://www.runtoken.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: ["https://www.runtoken.ai", "https://fast.runtoken.ai"],
    category: "aggregator",
    icon: "runtoken",
  },
  {
    name: "BotCF",
    websiteUrl: "https://botcf.com",
    apiKeyUrl: "https://botcf.com/console/token",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://botcf.com",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    icon: "botcf",
  },
  {
    name: "YYLX",
    nameKey: "providerForm.presets.yylx",
    websiteUrl: "https://yylx.io",
    apiKeyUrl: "https://app.yylx.io/keys",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://app.yylx.io",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    endpointCandidates: [
      "https://app.yylx.io",
      "https://global.yylx.io",
      "https://cn.yylx.io",
    ],
    category: "aggregator",
    icon: "yylx",
  },
  {
    name: "TokenFlux",
    websiteUrl: "https://tokenflux.dev",
    apiKeyUrl: "https://tokenflux.dev/keys",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://tokenflux.dev",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    icon: "tokenflux",
  },
  {
    name: "NekoCode",
    websiteUrl: "https://nekoapi.ai",
    apiKeyUrl: "https://nekoapi.ai/token",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://nekoapi.ai",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    icon: "nekocode",
  },
  {
    name: "AIComing",
    websiteUrl: "https://aicoming.top",
    apiKeyUrl: "https://aicoming.top/console#keys",
    settingsConfig: {
      env: {
        ANTHROPIC_BASE_URL: "https://api.aicoming.top",
        ANTHROPIC_AUTH_TOKEN: "",
      },
    },
    category: "aggregator",
    icon: "aicoming",
  },
];

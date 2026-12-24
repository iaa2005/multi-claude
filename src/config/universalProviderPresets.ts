/**
 * Universal Provider preset configuration
 *
 * A universal provider is a config shared across apps; changes to it sync
 * automatically to the three apps Claude, Codex and Gemini.
 * Suited to API gateways that support multiple protocols, such as NewAPI.
 */

import type {
  UniversalProvider,
  UniversalProviderApps,
  UniversalProviderModels,
} from "@/types";
import { deepClone } from "@/utils/deepClone";

/**
 * Universal provider preset interface
 */
export interface UniversalProviderPreset {
  /** Preset name */
  name: string;
  /** Provider type identifier */
  providerType: string;
  /** Apps enabled by default */
  defaultApps: UniversalProviderApps;
  /** Default model config */
  defaultModels: UniversalProviderModels;
  /** Website link */
  websiteUrl?: string;
  /** Icon name */
  icon?: string;
  /** Icon color */
  iconColor?: string;
  /** Description */
  description?: string;
  /** Whether it is a custom template (lets the user customize everything) */
  isCustomTemplate?: boolean;
}

/**
 * NewAPI default model config
 */
const NEWAPI_DEFAULT_MODELS: UniversalProviderModels = {
  claude: {
    model: "claude-sonnet-5",
    haikuModel: "claude-haiku-4-5-20251001",
    sonnetModel: "claude-sonnet-5",
    opusModel: "claude-opus-5",
  },
  codex: {
    model: "gpt-5.6-sol",
    reasoningEffort: "high",
  },
  gemini: {
    model: "gemini-3.6-flash",
  },
};

/**
 * List of universal provider presets
 */
export const universalProviderPresets: UniversalProviderPreset[] = [
  {
    name: "NewAPI",
    providerType: "newapi",
    defaultApps: {
      claude: true,
      codex: true,
      gemini: true,
    },
    defaultModels: NEWAPI_DEFAULT_MODELS,
    websiteUrl: "https://www.newapi.pro",
    icon: "newapi",
    iconColor: "#00A67E",
    description:
      "NewAPI 是一个可自部署的 API 网关，支持 Anthropic、OpenAI、Gemini 等多种协议",
  },
  {
    name: "自定义网关",
    providerType: "custom_gateway",
    defaultApps: {
      claude: true,
      codex: true,
      gemini: true,
    },
    defaultModels: NEWAPI_DEFAULT_MODELS,
    icon: "openai",
    iconColor: "#6366F1",
    description: "自定义配置的 API 网关",
    isCustomTemplate: true,
  },
];

/**
 * Create a universal provider from a preset
 */
export function createUniversalProviderFromPreset(
  preset: UniversalProviderPreset,
  id: string,
  baseUrl: string,
  apiKey: string,
  customName?: string,
): UniversalProvider {
  return {
    id,
    name: customName || preset.name,
    providerType: preset.providerType,
    apps: { ...preset.defaultApps },
    baseUrl,
    apiKey,
    models: deepClone(preset.defaultModels),
    websiteUrl: preset.websiteUrl,
    icon: preset.icon,
    iconColor: preset.iconColor,
    createdAt: Date.now(),
  };
}

/**
 * Get the display name of a preset (for the UI)
 */
export function getPresetDisplayName(preset: UniversalProviderPreset): string {
  return preset.name;
}

/**
 * Find a preset by type
 */
export function findPresetByType(
  providerType: string,
): UniversalProviderPreset | undefined {
  return universalProviderPresets.find((p) => p.providerType === providerType);
}

import { describe, expect, it } from "vitest";
import { providerPresets } from "@/config/claudeProviderPresets";
import { claudeDesktopProviderPresets } from "@/config/claudeDesktopProviderPresets";
import { opencodeProviderPresets } from "@/config/opencodeProviderPresets";
import { hermesProviderPresets } from "@/config/hermesProviderPresets";
import {
  openclawProviderPresets,
  rebaseOpenClawSuggestedDefaults,
} from "@/config/openclawProviderPresets";

// Qianfan Token Plan personal edition (sold from 2026-07-13 in place of Coding
// Plan; existing Coding Plans remain usable until expiry, and the old preset is
// kept alongside). The Codex-side rules are locked by the two tests
// codexChatProviderPresets and codexReasoningLevelPresets; this one covers the
// other five apps.
const PRESET_NAME = "Baidu Qianfan Token Plan";
const OPENAI_BASE = "https://qianfan.baidubce.com/v2/tokenplan/personal";
const ANTHROPIC_BASE =
  "https://qianfan.baidubce.com/anthropic/tokenplan/personal";
// Lineup = the main Token Plan document (2026-08-14 edition); ernie-5.1 is
// officially marked for retirement on 8/20, so not included
const MODEL_IDS = [
  "deepseek-v4-pro",
  "deepseek-v4-flash",
  "deepseek-v4-flash-0731",
  "glm-5.2",
  "glm-5.1",
  "kimi-k2.6",
];

describe("Baidu Qianfan Token Plan presets", () => {
  it("Claude preset points every model role at deepseek-v4-pro", () => {
    const preset = providerPresets.find((item) => item.name === PRESET_NAME);
    expect(preset).toBeDefined();

    const env = (preset?.settingsConfig as { env: Record<string, string> }).env;
    expect(env.ANTHROPIC_BASE_URL).toBe(ANTHROPIC_BASE);
    // The official Claude Code integration page (2026-07-30 edition) uses
    // deepseek-v4-pro for all roles
    for (const key of [
      "ANTHROPIC_MODEL",
      "ANTHROPIC_DEFAULT_HAIKU_MODEL",
      "ANTHROPIC_DEFAULT_SONNET_MODEL",
      "ANTHROPIC_DEFAULT_OPUS_MODEL",
    ]) {
      expect(env[key], key).toBe("deepseek-v4-pro");
    }
  });

  it("Claude Desktop preset proxies the Anthropic-compatible endpoint", () => {
    const preset = claudeDesktopProviderPresets.find(
      (item) => item.name === PRESET_NAME,
    );
    expect(preset).toBeDefined();
    expect(preset?.baseUrl).toBe(ANTHROPIC_BASE);
    expect(preset?.mode).toBe("proxy");
    expect(preset?.apiFormat).toBe("anthropic");
  });

  it("OpenCode preset carries the full Token Plan lineup", () => {
    const preset = opencodeProviderPresets.find(
      (item) => item.name === PRESET_NAME,
    );
    expect(preset).toBeDefined();
    expect(preset?.settingsConfig.npm).toBe("@ai-sdk/openai-compatible");
    expect(
      (preset?.settingsConfig.options as { baseURL: string }).baseURL,
    ).toBe(OPENAI_BASE);
    expect(Object.keys(preset?.settingsConfig.models ?? {})).toEqual(MODEL_IDS);
  });

  it("Hermes preset uses the OpenAI-compatible endpoint with v4-pro default", () => {
    const preset = hermesProviderPresets.find(
      (item) => item.name === PRESET_NAME,
    );
    expect(preset).toBeDefined();
    expect(preset?.settingsConfig.base_url).toBe(OPENAI_BASE);
    expect(preset?.settingsConfig.api_mode).toBe("chat_completions");
    expect(
      (preset?.settingsConfig.models ?? []).map((model) => model.id),
    ).toEqual(MODEL_IDS);
    expect(preset?.suggestedDefaults?.model).toEqual({
      default: "deepseek-v4-pro",
      provider: "qianfan_tokenplan",
    });
  });

  it("OpenClaw preset mirrors the official OpenClaw integration page", () => {
    const preset = openclawProviderPresets.find(
      (item) => item.name === PRESET_NAME,
    );
    expect(preset).toBeDefined();
    expect(preset?.settingsConfig.baseUrl).toBe(OPENAI_BASE);
    expect(preset?.settingsConfig.api).toBe("openai-completions");

    // Model entries = exactly as on the official OpenClaw integration page
    // (2026-07-22 edition). The window 98304 is the officially prescribed
    // OpenClaw value, ≠ the 1M of the platform model list page. Don't "correct"
    // it by the platform value
    const model = preset?.settingsConfig.models?.[0];
    expect(model?.id).toBe("deepseek-v4-pro");
    expect(model?.contextWindow).toBe(98304);
    expect(model?.maxTokens).toBe(65536);
    expect(model?.cost).toEqual({
      input: 0.0025,
      output: 0.01,
      cacheRead: 0,
      cacheWrite: 0,
    });
  });

  it("rebases OpenClaw defaults to the submitted provider key", () => {
    const preset = openclawProviderPresets.find(
      (item) => item.name === PRESET_NAME,
    );
    expect(preset?.suggestedDefaults).toBeDefined();

    const rebased = rebaseOpenClawSuggestedDefaults(
      preset!.suggestedDefaults!,
      "my-qianfan",
    );
    expect(rebased.model?.primary).toBe("my-qianfan/deepseek-v4-pro");
    expect(rebased.modelCatalog).toHaveProperty("my-qianfan/deepseek-v4-pro");
  });
});

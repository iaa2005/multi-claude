import { describe, expect, it } from "vitest";
import { providerPresets } from "@/config/claudeProviderPresets";
import { isOAuthProviderType } from "@/config/constants";
import fields from "./claudeKeyFields.json";

// When switching, MultiClaude only writes key fields (address, credentials,
// model names, protocol) and provider exclusive fields (upstream compatibility
// switches, window values); other keys in a preset never take effect and only
// show in the editor, misleading the user. The list is a mirror of the backend
// `live::floor`, and a Rust test guarantees both sides match.

const isKeyField = (key: string) =>
  fields.envPrefixes.some((prefix) => key.startsWith(prefix)) ||
  fields.protocolSelectors.includes(key) ||
  fields.envKeys.includes(key) ||
  (key.startsWith(fields.envSkipAuth.prefix) &&
    key.endsWith(fields.envSkipAuth.suffix));

const isExclusiveField = (key: string) => fields.exclusiveEnv.includes(key);

const presetEnv = (settingsConfig: unknown): Record<string, unknown> =>
  ((settingsConfig as { env?: Record<string, unknown> }).env ?? {}) as Record<
    string,
    unknown
  >;

const cases = providerPresets.map((preset) => [preset.name, preset] as const);

describe("Claude presets only carry provider-owned fields", () => {
  it.each(cases)("%s", (_name, preset) => {
    const stray = Object.keys(presetEnv(preset.settingsConfig)).filter(
      (key) => !isKeyField(key) && !isExclusiveField(key),
    );
    expect(stray).toEqual([]);
  });

  // Under the `CLAUDE_CODE_USE_` prefix there are also feature switches
  // unrelated to providers; only the protocol selectors follow the switch.
  it.each(cases)(
    "%s selects protocols from the known list",
    (_name, preset) => {
      const selectors = Object.keys(presetEnv(preset.settingsConfig)).filter(
        (key) => key.startsWith("CLAUDE_CODE_USE_"),
      );
      for (const selector of selectors) {
        expect(fields.protocolSelectors).toContain(selector);
      }
    },
  );
});

describe("Claude presets project an endpoint and a credential", () => {
  it.each(cases)("%s", (_name, preset) => {
    if (preset.category === "official") return;
    const env = presetEnv(preset.settingsConfig);
    const keys = Object.keys(env);
    // Managed OAuth (Copilot, Codex, xAI) carries no Key: local routing injects
    // the login credentials per request.
    if (isOAuthProviderType(preset.providerType)) {
      expect(keys).toContain("ANTHROPIC_BASE_URL");
      return;
    }
    if (env.CLAUDE_CODE_USE_BEDROCK) {
      expect(keys).toContain("AWS_REGION");
      expect(
        keys.some((key) =>
          [
            "AWS_BEARER_TOKEN_BEDROCK",
            "AWS_ACCESS_KEY_ID",
            "AWS_PROFILE",
          ].includes(key),
        ),
      ).toBe(true);
      return;
    }
    if (env.CLAUDE_CODE_USE_VERTEX) {
      expect(keys).toContain("CLOUD_ML_REGION");
      expect(keys).toContain("ANTHROPIC_VERTEX_PROJECT_ID");
      return;
    }
    expect(keys).toContain("ANTHROPIC_BASE_URL");
    expect(
      keys.some((key) =>
        ["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"].includes(key),
      ),
    ).toBe(true);
  });
});

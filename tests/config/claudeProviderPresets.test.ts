import { describe, expect, it } from "vitest";
import { providerPresets } from "@/config/claudeProviderPresets";
import type { Provider } from "@/types";
import { providerNeedsRouting } from "@/utils/providerCapabilities";

describe("Kimi For Coding Provider Preset", () => {
  const kimiForCoding = providerPresets.find(
    (p) => p.name === "Kimi For Coding",
  );

  it("should include Kimi For Coding preset", () => {
    expect(kimiForCoding).toBeDefined();
  });

  // CLAUDE_CODE_MAX_CONTEXT_TOKENS is ignored for claude-* model ids, so the
  // preset must route the endpoint's own alias for the context envs to bite
  it("should route the kimi-for-coding model id on every tier", () => {
    const env = (kimiForCoding!.settingsConfig as any).env;
    expect(env).toMatchObject({
      ANTHROPIC_MODEL: "kimi-for-coding",
      ANTHROPIC_DEFAULT_HAIKU_MODEL: "kimi-for-coding",
      ANTHROPIC_DEFAULT_SONNET_MODEL: "kimi-for-coding",
      ANTHROPIC_DEFAULT_OPUS_MODEL: "kimi-for-coding",
    });
  });

  // The preset pins the value directly and no longer exposes a form input;
  // users who want to adjust it edit the JSON box
  it("should pin the 256K context envs without exposing form fields", () => {
    const env = (kimiForCoding!.settingsConfig as any).env;
    expect(env.CLAUDE_CODE_MAX_CONTEXT_TOKENS).toBe("262144");
    expect(env.CLAUDE_CODE_AUTO_COMPACT_WINDOW).toBe("262144");
    expect(kimiForCoding!.templateValues).toBeUndefined();
  });
});

describe("Codex Provider Preset", () => {
  const codex = providerPresets.find((p) => p.name === "Codex");

  it("should include the Codex preset", () => {
    expect(codex).toBeDefined();
  });

  // The preset pins the Codex catalog's 372K window directly
  // (openai/codex#31860), without exposing a form input
  it("should pin the Codex-catalog 372K window without exposing form fields", () => {
    const env = (codex!.settingsConfig as any).env;
    expect(env.CLAUDE_CODE_MAX_CONTEXT_TOKENS).toBe("372000");
    expect(env.CLAUDE_CODE_AUTO_COMPACT_WINDOW).toBe("372000");
    expect(codex!.templateValues).toBeUndefined();
  });
});

describe("OpenCode Go Provider Preset", () => {
  const openCodeGo = providerPresets.find((p) => p.name === "OpenCode Go");

  it("should use the Go Anthropic compatibility endpoint with x-api-key auth", () => {
    expect(openCodeGo).toBeDefined();

    const env = (openCodeGo!.settingsConfig as any).env;
    expect(env).toMatchObject({
      ANTHROPIC_BASE_URL: "https://opencode.ai/zen/go",
      ANTHROPIC_API_KEY: "",
      ANTHROPIC_MODEL: "deepseek-v4-flash",
      ANTHROPIC_DEFAULT_HAIKU_MODEL: "deepseek-v4-flash",
      ANTHROPIC_DEFAULT_SONNET_MODEL: "deepseek-v4-flash",
      ANTHROPIC_DEFAULT_OPUS_MODEL: "deepseek-v4-flash",
    });
    // /messages only accepts x-api-key, and Bearer is silently ignored by the
    // gateway. Don't change back to AUTH_TOKEN
    expect(env).not.toHaveProperty("ANTHROPIC_AUTH_TOKEN");
    // Presets with native anthropic direct don't write apiFormat (the default
    // means no routing needed)
    expect(openCodeGo!.apiFormat).toBeUndefined();
    expect(openCodeGo!.apiKeyField).toBe("ANTHROPIC_API_KEY");
  });

  it("should not require local routing in Claude Code", () => {
    const provider: Provider = {
      id: "opencode-go",
      name: openCodeGo!.name,
      category: openCodeGo!.category,
      settingsConfig: openCodeGo!.settingsConfig as Record<string, any>,
      meta: {
        apiFormat: openCodeGo!.apiFormat,
        apiKeyField: openCodeGo!.apiKeyField,
      },
    };

    expect(providerNeedsRouting("claude", provider)).toBe(false);
  });
});

describe("OpenCode Zen Provider Preset", () => {
  const openCodeZen = providerPresets.find((p) => p.name === "OpenCode Zen");

  it("should connect Claude models to Zen /messages directly with x-api-key auth", () => {
    expect(openCodeZen).toBeDefined();
    expect(openCodeZen!.family).toBe("opencode");

    const env = (openCodeZen!.settingsConfig as any).env;
    expect(env.ANTHROPIC_BASE_URL).toBe("https://opencode.ai/zen");
    // Same gateway as Go: /messages only accepts x-api-key
    expect(env).not.toHaveProperty("ANTHROPIC_AUTH_TOKEN");
    expect(openCodeZen!.apiKeyField).toBe("ANTHROPIC_API_KEY");
    expect(openCodeZen!.apiFormat).toBeUndefined();
    // Free models get 403 on external calls, so the default model can't be
    // *-free / big-pickle
    for (const key of [
      "ANTHROPIC_MODEL",
      "ANTHROPIC_DEFAULT_HAIKU_MODEL",
      "ANTHROPIC_DEFAULT_SONNET_MODEL",
      "ANTHROPIC_DEFAULT_OPUS_MODEL",
    ]) {
      expect(env[key]).toMatch(/^claude-/);
    }
  });
});

describe("AWS Bedrock Provider Presets", () => {
  const bedrockAksk = providerPresets.find(
    (p) => p.name === "AWS Bedrock (AKSK)",
  );

  it("should include AWS Bedrock (AKSK) preset", () => {
    expect(bedrockAksk).toBeDefined();
  });

  it("AKSK preset should have required AWS env variables", () => {
    const env = (bedrockAksk!.settingsConfig as any).env;
    expect(env).toHaveProperty("AWS_ACCESS_KEY_ID");
    expect(env).toHaveProperty("AWS_SECRET_ACCESS_KEY");
    expect(env).toHaveProperty("AWS_REGION");
    expect(env).toHaveProperty("CLAUDE_CODE_USE_BEDROCK", "1");
  });

  it("AKSK preset should have template values for AWS credentials", () => {
    expect(bedrockAksk!.templateValues).toBeDefined();
    expect(bedrockAksk!.templateValues!.AWS_ACCESS_KEY_ID).toBeDefined();
    expect(bedrockAksk!.templateValues!.AWS_SECRET_ACCESS_KEY).toBeDefined();
    expect(bedrockAksk!.templateValues!.AWS_REGION).toBeDefined();
    expect(bedrockAksk!.templateValues!.AWS_REGION.editorValue).toBe(
      "us-west-2",
    );
  });

  it("AKSK preset should have correct base URL template", () => {
    const env = (bedrockAksk!.settingsConfig as any).env;
    expect(env.ANTHROPIC_BASE_URL).toContain("bedrock-runtime");
    expect(env.ANTHROPIC_BASE_URL).toContain("${AWS_REGION}");
  });

  it("AKSK preset should have cloud_provider category", () => {
    expect(bedrockAksk!.category).toBe("cloud_provider");
  });

  it("AKSK preset should have Bedrock model as default", () => {
    const env = (bedrockAksk!.settingsConfig as any).env;
    expect(env.ANTHROPIC_MODEL).toContain("anthropic.claude");
  });

  const bedrockApiKey = providerPresets.find(
    (p) => p.name === "AWS Bedrock (API Key)",
  );

  it("should include AWS Bedrock (API Key) preset", () => {
    expect(bedrockApiKey).toBeDefined();
  });

  // Claude Code only reads the Bedrock API Key from AWS_BEARER_TOKEN_BEDROCK;
  // the top-level apiKey doesn't take effect
  it("API Key preset should carry the key in AWS_BEARER_TOKEN_BEDROCK", () => {
    const config = bedrockApiKey!.settingsConfig as any;
    expect(config).not.toHaveProperty("apiKey");
    expect(config.env).toHaveProperty("AWS_BEARER_TOKEN_BEDROCK", "");
    expect(config.env).toHaveProperty("AWS_REGION");
    expect(config.env).toHaveProperty("CLAUDE_CODE_USE_BEDROCK", "1");
  });

  it("API Key preset should NOT have AKSK env variables", () => {
    const env = (bedrockApiKey!.settingsConfig as any).env;
    expect(env).not.toHaveProperty("AWS_ACCESS_KEY_ID");
    expect(env).not.toHaveProperty("AWS_SECRET_ACCESS_KEY");
  });

  it("API Key preset should have template values for region only", () => {
    expect(bedrockApiKey!.templateValues).toBeDefined();
    expect(bedrockApiKey!.templateValues!.AWS_REGION).toBeDefined();
    expect(bedrockApiKey!.templateValues!.AWS_REGION.editorValue).toBe(
      "us-west-2",
    );
  });

  it("API Key preset should have cloud_provider category", () => {
    expect(bedrockApiKey!.category).toBe("cloud_provider");
  });
});

describe("Microsoft Foundry Provider Preset", () => {
  const foundry = providerPresets.find((p) => p.name === "Microsoft Foundry");

  it("lets the user fill the Azure resource name into the base URL", () => {
    const env = (foundry!.settingsConfig as any).env;
    expect(foundry!.templateValues!.AZURE_RESOURCE_NAME).toBeDefined();
    expect(env.ANTHROPIC_BASE_URL).toBe(
      "https://${AZURE_RESOURCE_NAME}.services.ai.azure.com/anthropic",
    );
  });

  // The official documentation's API Key goes through x-api-key
  it("sends the key as x-api-key", () => {
    const env = (foundry!.settingsConfig as any).env;
    expect(foundry!.apiKeyField).toBe("ANTHROPIC_API_KEY");
    expect(env).toHaveProperty("ANTHROPIC_API_KEY", "");
    expect(env).not.toHaveProperty("ANTHROPIC_AUTH_TOKEN");
  });
});

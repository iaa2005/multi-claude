import { describe, expect, it } from "vitest";
import { parse as parseToml } from "smol-toml";
import { providerPresets } from "@/config/claudeProviderPresets";
import { codexProviderPresets } from "@/config/codexProviderPresets";

// A preset only describes the upstream: address, auth, models and upstream
// compatibility options. Personal preferences such as plugins, attribution and
// reasoning levels don't belong to the provider, and writing them in a preset
// would overwrite the user's own settings on switching (E-FlowCode once
// overwrote the whole enabledPlugins table of the user's plugins).

describe("Claude presets carry no personal preferences", () => {
  // The top-level keys of Claude Code settings.json other than env are all user
  // preferences (permissions, hooks, enabledPlugins, includeCoAuthoredBy...);
  // Claude Code doesn't read a top-level apiKey.
  it.each(providerPresets.map((preset) => [preset.name, preset] as const))(
    "%s only sets env",
    (_name, preset) => {
      expect(Object.keys(preset.settingsConfig as object)).toEqual(["env"]);
    },
  );
});

describe("Codex presets carry no personal preferences", () => {
  // Only model and protocol related keys are allowed at the top level;
  // preferences such as personality, approval_policy, sandbox_mode, notify and
  // tui never go into presets. model_context_window /
  // model_auto_compact_token_limit are window keys that follow the upstream and
  // are reserved for the top level.
  const allowedTopLevelKeys = new Set([
    "model_provider",
    "model",
    "model_reasoning_effort",
    "disable_response_storage",
    "review_model",
    "model_verbosity",
    "model_context_window",
    "model_auto_compact_token_limit",
    "model_providers",
  ]);

  it.each(codexProviderPresets.map((preset) => [preset.name, preset] as const))(
    "%s only sets upstream keys at the top level",
    (_name, preset) => {
      const config = parseToml(preset.config ?? "");
      const unexpected = Object.keys(config).filter(
        (key) => !allowedTopLevelKeys.has(key),
      );
      expect(unexpected).toEqual([]);
    },
  );
});

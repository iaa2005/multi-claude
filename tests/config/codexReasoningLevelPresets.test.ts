import { describe, expect, it } from "vitest";
import { codexProviderPresets } from "@/config/codexProviderPresets";

// Prefill rule (official documentation survey of 2026-08-15 + Jason's same-day
// decision "form visibility first"):
// - native Responses direct presets: fill in the vendor's officially declared,
//   truly differentiated level subset (including copying DeepSeek's official
//   catalog mirror, and explicit declarations of MiniMax/MiMo that equal the
//   template default: the misleading "not set" shown by the form costs more
//   than a stale snapshot / redundant declaration);
// - Chat routing presets (supportsEffort:false): level values don't go on the
//   wire; fill the two states none/high only when the preset declares a real
//   thinking switch (supportsThinking + thinkingParam); when no switch is
//   confirmed and the model thinks, list only high to mean a single thinking
//   mode;
// - The backend applies per-row overrides to the catalog of both paths
//   (apply_codex_reasoning_level_override "Applies to every profile").
// The backend codex_canonical_efforts silently drops unknown values: a typo in
// a preset raises no error, it just makes the Codex picker silently lose or
// mistake a level, so allowlist validation must be caught at the test layer.
const CANONICAL_EFFORTS = [
  "none",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
  "ultra",
];

function catalogModel(presetName: string, modelId: string) {
  const preset = codexProviderPresets.find((item) => item.name === presetName);
  expect(preset, `preset ${presetName}`).toBeDefined();
  const model = (preset?.modelCatalog ?? []).find(
    (item) => item.model === modelId,
  );
  expect(model, `${presetName} catalog model ${modelId}`).toBeDefined();
  return model!;
}

describe("Codex preset pre-filled reasoning levels", () => {
  // Each expected value corresponds to official documentation evidence (see the
  // comments in the preset files); check the source before changing either
  // side. The fourth position = the expected explicit defaultReasoningLevel:
  // used for the default of the official catalog, or to keep the Chat catalog
  // consistent with the explicit high of the preset config.toml (otherwise it
  // may fall back to max).
  const EXPECTED: Array<[string, string, string[], string?]> = [
    // The four official Volcengine Codex integration documents agree:
    // low/medium/high
    ["火山 Agent Plan", "ark-code-latest", ["low", "medium", "high"]],
    ["火山 Coding Plan", "ark-code-latest", ["low", "medium", "high"]],
    // Ark deep thinking documentation: the generic four levels this model has
    // no restriction on (minimal = turn off thinking and answer directly)
    [
      "Volcengine Doubao",
      "doubao-seed-2-1-pro-260628",
      ["minimal", "low", "medium", "high"],
    ],
    // Official Hunyuan enum low/high; the hy3 open source chat template raises
    // directly on other values
    ["Tencent Hunyuan", "hy3", ["low", "high"]],
    ["Tencent Hunyuan", "hy3-preview", ["low", "high"]],
    ["Tencent Hunyuan", "hy4-preview", ["none", "high"], "high"],
    // Tencent Token Plan (subscription line /plan endpoint) levels all measured
    // with a real Key (2026-08-31): glm-5.3 always thinks and the levels
    // strictly enumerate low/high/max (medium/xhigh give 400 directly, and the
    // error message is the source of the enum); kimi-k2.7-code(-highspeed) only
    // accepts thinking:enabled; turning off thinking is silently ignored by
    // minimax-m2.7 and the domestic auto (choosing none is a fake off) → list
    // only high; the other models' thinking switch really works → two states
    ["Tencent Token Plan", "tc-code-latest", ["none", "high"]],
    ["Tencent Token Plan", "hy3", ["none", "high"]],
    ["Tencent Token Plan", "minimax-m2.7", ["high"]],
    [
      "Tencent Token Plan Enterprise Pro",
      "glm-5.3",
      ["low", "high", "max"],
      "high",
    ],
    ["Tencent Token Plan Enterprise Pro", "kimi-k2.7-code", ["high"]],
    ["Tencent Token Plan Enterprise Pro", "auto", ["high"]],
    ["Tencent Token Plan Enterprise Pro", "glm-5.2", ["none", "high"]],
    // The international site's auto respects turning off thinking (unlike the
    // domestic auto, which ignores it)
    ["Tencent Token Plan (Intl)", "auto", ["none", "high"]],
    ["Tencent Token Plan Enterprise Pro (Intl)", "auto", ["none", "high"]],
    [
      "Tencent Token Plan Enterprise Pro (Intl)",
      "glm-5.3",
      ["low", "high", "max"],
      "high",
    ],
    ["Tencent Token Plan Enterprise Lite", "auto", ["high"]],
    ["Tencent Token Plan Enterprise Lite (Intl)", "auto", ["none", "high"]],
    // LongCat has no adjustable levels: the only effort evidence on the whole
    // site = high in the official example
    ["Longcat", "LongCat-2.0", ["high"]],
    // Model-level enum of the xAI Reasoning guide; grok-4.5 can't turn off
    // thinking, so no none
    ["xAI (Grok)", "grok-4.5", ["low", "medium", "high", "xhigh"]],
    ["xAI (Grok) OAuth", "grok-4.5", ["low", "medium", "high", "xhigh"]],
    // DeepSeek direct copies the official catalog mirror (Jason's decision
    // 2026-08-15: form visibility first, accept the risk of a stale snapshot;
    // must be synced when the official catalog changes)
    ["DeepSeek", "deepseek-flash", ["low", "high", "max"]],
    ["DeepSeek", "deepseek-v4-pro", ["low", "high", "max"]],
    // MiniMax official catalog = none/high; MiMo's official catalog of
    // 2026-09-23 has four levels, default low.
    ["MiniMax", "MiniMax-M3", ["none", "high"]],
    ["MiniMax en", "MiniMax-M3", ["none", "high"]],
    ["Xiaomi MiMo", "mimo-v2.5-pro", ["none", "low", "medium", "high"], "low"],
    ["Xiaomi MiMo", "mimo-v2.5", ["none", "low", "medium", "high"], "low"],
    [
      "Xiaomi MiMo Token Plan (China)",
      "mimo-v2.5-pro",
      ["none", "low", "medium", "high"],
      "low",
    ],
    [
      "Xiaomi MiMo Token Plan (China)",
      "mimo-v2.5",
      ["none", "low", "medium", "high"],
      "low",
    ],
    // Zhipu's official Codex integration page ships models.json
    // (docs.bigmodel.cn/cn/coding-plan/tool/codex,
    // docs.z.ai/devpack/tool/codex, checked 2026-09-04): glm-5.3 levels
    // low/high/max, default max (≠ the template default high the backend falls
    // back to, so declared explicitly); glm-5-turbo's official levels are empty
    // with default max. cc-switch can't express empty levels (it would fall
    // back to the template none/high, and none has no conversion layer backstop
    // on native direct and would be sent as is to a strict gateway), so it is
    // collapsed to the single level max per the official default
    ["Zhipu GLM", "glm-5.3", ["low", "high", "max"], "max"],
    ["Zhipu GLM", "glm-5-turbo", ["max"]],
    ["Zhipu GLM en", "glm-5.3", ["low", "high", "max"], "max"],
    // M3 on SiliconFlow .com: a platform-level enable_thinking boolean switch
    // (the backend infers it by platform as a fallback); M3 can officially turn
    // off thinking → two states
    ["SiliconFlow en", "MiniMaxAI/MiniMax-M3", ["none", "high"]],
    // SiliconFlow .cn: the platform has only high/max; the explicit high is
    // consistent with the preset config.
    ["SiliconFlow", "deepseek-ai/DeepSeek-V4-Flash", ["high", "max"], "high"],
    // The aggregation platform hasn't confirmed the new GLM's switch/effort
    // yet; a single level sends no reasoning control parameter.
    ["AtlasCloud", "zai-org/glm-5.2", ["high"]],
    ["Novita AI", "zai-org/glm-5.3", ["high"]],
    // The official enum of NIM K3; the explicit high is consistent with the
    // preset config.
    ["Nvidia", "moonshotai/kimi-k3", ["low", "high", "max"], "high"],
    // Groq gpt-oss (Chat routing): the platform declares the reasoning_effort
    // enum low/medium/high (console.groq.com/docs/reasoning, 2026-10-14),
    // includes high, so no explicit default is needed
    ["Groq", "openai/gpt-oss-120b", ["low", "medium", "high"]],
    ["Groq", "openai/gpt-oss-20b", ["low", "medium", "high"]],
    // SambaNova (native Responses): the OpenAPI declares the reasoning_effort
    // enum low/medium/high (no none); MiniMax-M3's effort is only a thinking
    // switch, so only high is listed
    ["SambaNova", "MiniMax-M3", ["high"]],
    ["SambaNova", "gpt-oss-120b", ["low", "medium", "high"]],
    // DigitalOcean (native Responses): the platform writes GPT-6.1 Sol as low
    // to max, list five levels per OpenAI's official set; the platform declares
    // low/high/max for GLM-5.3; the platform doesn't declare DeepSeek V4 Pro
    // 0813, so fall back to DeepSeek's official levels
    [
      "DigitalOcean",
      "openai-gpt-6-1-sol",
      ["low", "medium", "high", "xhigh", "max"],
    ],
    ["DigitalOcean", "glm-5.3", ["low", "high", "max"]],
    ["DigitalOcean", "deepseek-v4-pro-0813", ["low", "high", "max"]],
    // Qianfan v2 official thinking:{type} (declaration added) → two states
    ["Baidu Qianfan Coding Plan", "qianfan-code-latest", ["none", "high"]],
    // Qianfan Token Plan: deepseek-v4-pro/v4-flash are in both official lists
    // thinking+reasoning_effort (effort has only two real depths, high/max);
    // not declaring default = falls back to max, which happens to equal the
    // platform's automatic behavior for complex Agent requests. glm-5.1 is only
    // in the thinking list → two states
    ["Baidu Qianfan Token Plan", "deepseek-v4-pro", ["none", "high", "max"]],
    ["Baidu Qianfan Token Plan", "deepseek-v4-flash", ["none", "high", "max"]],
    ["Baidu Qianfan Token Plan", "glm-5.1", ["none", "high"]],
    // BytePlus international has switched to native Responses; levels = the
    // three of the official Codex documentation (cross-confirmed from the same
    // source as the domestic Volcengine dual Plan)
    ["BytePlus", "ark-code-latest", ["low", "medium", "high"]],
    // StepFun's official model pages on both sites + reasoning guide: 3.7-flash
    // three levels (default medium), 2603 two levels; the whole series has no
    // form for turning off thinking, so no none. Effort dispatch goes through
    // the backend's per-model inference (2603=low_high, 3.7=passthrough)
    ["StepFun", "step-3.7-flash", ["low", "medium", "high"]],
    ["StepFun", "step-3.5-flash-2603", ["low", "high"]],
    ["StepFun en", "step-3.7-flash", ["low", "medium", "high"]],
    ["StepFun en", "step-3.5-flash-2603", ["low", "high"]],
    // Kimi open platform (native Responses direct, default model kimi-k3): k3's
    // three levels don't declare a default: the native template default high is
    // in the subset, so the backend keeps high (= the model_reasoning_effort of
    // the preset config.toml); the official default max is only the API-side
    // behavior when effort isn't passed explicitly; k2.7-code always thinks and
    // is officially marked as not supporting effort → single level. Neither can
    // turn off thinking, so no none
    ["Kimi", "kimi-k3", ["low", "high", "max"]],
    ["Kimi", "kimi-k2.7-code", ["high"]],
    // Kimi Code endpoint (native Responses direct): the official models.json
    // for k3/k3-256k states default_reasoning_level "high", the same as the
    // native template fallback. The explicit declaration copies the official
    // catalog (form visibility first, MiniMax/MiMo precedent), so there is
    // still a fourth-position expectation; the standard kimi-for-coding has
    // been upgraded to K2.8 Preview; highspeed keeps the original single-level
    // catalog.
    ["Kimi For Coding", "kimi-for-coding", ["low", "high", "max"], "high"],
    ["Kimi For Coding", "kimi-for-coding-highspeed", ["high"]],
    ["Kimi For Coding", "k3", ["low", "high", "max"], "high"],
    ["Kimi For Coding", "k3-256k", ["low", "high", "max"], "high"],
    // OpenCode Go (Zen gateway): the opencode client's variants() sends
    // reasoning_effort strictly per each model's reasoning_options declaration
    // on models.dev (provider/transform.ts): both GLM5.3 entries have
    // low/high/max, Kimi K3 only max. The proxy conversion layer clamps per
    // model by the same table; GLM's default high is consistent with the preset
    // config.
    ["OpenCode Go", "glm-5.3", ["low", "high", "max"], "high"],
    ["OpenCode Go", "glm-5.3-flash", ["low", "high", "max"], "high"],
    ["OpenCode Go", "kimi-k3", ["max"]],
    ["OpenCode Go", "deepseek-v4-pro", ["high", "max"]],
    ["OpenCode Go", "deepseek-v4-flash", ["low", "high", "max"]],
    // The official Qwen Codex page publishes only one model-catalog.local.json,
    // and that metadata section comes before the plan split
    // (help.aliyun.com/zh/model-studio/codex, checked 2026-09-08): qwen3.8-max
    // levels low/medium/xhigh, default xhigh (≠ the template fallback
    // none/high, so declared explicitly); pay-as-you-go and Token Plan share
    // the same single file
    ["千问AI平台", "qwen3.8-max", ["low", "medium", "xhigh"], "xhigh"],
    ["千问AI平台", "qwen3.8-2.4t-a95b", ["low", "medium", "xhigh"], "xhigh"],
    ["千问AI平台", "qwen3.8-27b", ["low", "medium", "xhigh"], "xhigh"],
    ["QwenCloud", "qwen3.8-2.4t-a95b", ["low", "medium", "xhigh"], "xhigh"],
    ["QwenCloud", "qwen3.8-27b", ["low", "medium", "xhigh"], "xhigh"],
    // Ollama Cloud (native Responses direct): thinking.values of the platform's
    // /api/show (2026-10-14). The off value is false rather than none, and the
    // mapping isn't verified, so none isn't listed; every level includes high,
    // so keep the template default high and don't declare default
    ["Ollama Cloud", "glm-5.3", ["low", "high", "max"]],
    ["Ollama Cloud", "glm-5.3-flash", ["low", "high", "max"]],
    ["Ollama Cloud", "kimi-k3", ["low", "high", "max"]],
    ["Ollama Cloud", "deepseek-v4-pro:0813", ["low", "high", "max"]],
    ["Ollama Cloud", "deepseek-v4.1-flash", ["low", "high", "max"]],
    // Baseten (Chat routing, reasoning_effort passed through):
    // docs.baseten.co/inference/model-apis/reasoning (2026-10-14). The GLM-5.3
    // series handles none as low (fake off), so none isn't listed; V4.1 Flash
    // doesn't support low; the Kimi K3 API defaults to max; all four explicitly
    // set high, consistent with config.toml
    ["Baseten", "zai-org/GLM-5.3", ["low", "high", "max"], "high"],
    ["Baseten", "moonshotai/Kimi-K3", ["none", "low", "high", "max"], "high"],
    ["Baseten", "zai-org/GLM-5.3-Flash", ["low", "high", "max"], "high"],
    [
      "Baseten",
      "deepseek-ai/DeepSeek-V4.1-Flash",
      ["none", "high", "max"],
      "high",
    ],
    // Meta Model API (native Responses direct): dev.meta.ai/docs/models.md and
    // reasoning.md (2026-10-14). Both models think always, and none returns
    // 400, so it isn't listed; minimal through max are all supported
    [
      "Meta Model API",
      "muse-wonder-1.0",
      ["minimal", "low", "medium", "high", "xhigh", "max"],
    ],
    [
      "Meta Model API",
      "muse-spark-1.3",
      ["minimal", "low", "medium", "high", "xhigh", "max"],
    ],
    // DeepInfra (native Responses direct): the platform has no per-model level
    // declarations (docs.deepinfra.com/chat/reasoning.md, 2026-10-14), so fall
    // back to the vendors' official levels, same as the DeepSeek / Kimi / Zhipu
    // GLM direct presets
    [
      "DeepInfra",
      "deepseek-ai/DeepSeek-V4-Flash-0731",
      ["low", "high", "max"],
    ],
    ["DeepInfra", "deepseek-ai/DeepSeek-V4-Pro-0813", ["low", "high", "max"]],
    ["DeepInfra", "moonshotai/Kimi-K3", ["low", "high", "max"]],
    ["DeepInfra", "zai-org/GLM-5.3", ["low", "high", "max"]],
    // Vercel AI Gateway (native Responses direct): supported_reasoning_levels
    // from GET ai-gateway.vercel.sh/codex/v1/models (2026-10-14); the ultra
    // additionally declared by GPT-6 Astra / 6.1 Sol isn't included
    [
      "Vercel AI Gateway",
      "openai/gpt-6-astra",
      ["low", "medium", "high", "xhigh", "max"],
    ],
    [
      "Vercel AI Gateway",
      "openai/gpt-6.1-sol",
      ["low", "medium", "high", "xhigh", "max"],
    ],
    [
      "Vercel AI Gateway",
      "openai/gpt-6-luna",
      ["low", "medium", "high", "xhigh", "max"],
    ],
    [
      "Vercel AI Gateway",
      "anthropic/claude-sonnet-5.5",
      ["low", "medium", "high", "xhigh"],
    ],
    [
      "Vercel AI Gateway",
      "anthropic/claude-opus-5.5",
      ["low", "medium", "high", "xhigh"],
    ],
    // Nebius Token Factory (native Responses direct): the platform doesn't
    // declare levels per model, and the reasoning.effort enum of Responses has
    // no max (api.tokenfactory.nebius.com/openapi.json, 2026-10-14); pin only
    // the single level high until measured
    ["Nebius Token Factory", "zai-org/GLM-5.3", ["high"]],
    ["Nebius Token Factory", "zai-org/GLM-5.3-Flash", ["high"]],
    ["Nebius Token Factory", "moonshotai/Kimi-K3", ["high"]],
    ["Nebius Token Factory", "moonshotai/Kimi-K2.7-Code", ["high"]],
    ["Nebius Token Factory", "deepseek-ai/DeepSeek-V4-Pro-0813", ["high"]],
    // Hugging Face (Chat routing, no reasoning parameter sent):
    // router.huggingface.co/v1/models doesn't declare thinking switches or
    // levels per model (2026-10-14); the upstream is pinned to :baseten, and
    // only the single level high is pinned
    ["Hugging Face", "zai-org/GLM-5.3:baseten", ["high"]],
    ["Hugging Face", "zai-org/GLM-5.3-Flash:baseten", ["high"]],
    ["Hugging Face", "moonshotai/Kimi-K3:baseten", ["high"]],
    ["Hugging Face", "deepseek-ai/DeepSeek-V4-Pro-0813:baseten", ["high"]],
    // Fireworks AI (native Responses direct): Kimi K3 / DeepSeek V4.1 Flash
    // take the per-model notes of the Chat API reference
    // (docs.fireworks.ai/api-reference/post-chatcompletions, 2026-10-14); GLM
    // 5.3 / 5.3 Flash aren't covered by the reference, so take Pi's built-in
    // catalog and z.ai's official values
    [
      "Fireworks AI",
      "accounts/fireworks/models/glm-5p3",
      ["low", "high", "max"],
    ],
    [
      "Fireworks AI",
      "accounts/fireworks/models/kimi-k3",
      ["none", "low", "high", "max"],
    ],
    [
      "Fireworks AI",
      "accounts/fireworks/models/deepseek-v4p1-flash",
      ["none", "low", "high", "max"],
    ],
    [
      "Fireworks AI",
      "accounts/fireworks/models/glm-5p3-flash",
      ["low", "high", "max"],
    ],
  ];

  it.each(EXPECTED)(
    "%s / %s declares the vendor-documented levels",
    (presetName, modelId, levels, expectedDefault) => {
      const model = catalogModel(presetName, modelId);
      expect(model.reasoningLevels).toEqual(levels);
      // The sources of explicit defaults are in each preset's comments; when
      // undeclared the backend's fallback behavior is kept.
      expect(model.defaultReasoningLevel).toBe(expectedDefault);
    },
  );

  it("keeps deliberately-unfilled presets unfilled", () => {
    // OpenCode Go's MiMo has no effort declaration, consistent with the
    // opencode client (the proxy side sends no reasoning_effort without a
    // table). Whether ModelScope passes the thinking field through isn't
    // verified, so don't invent a two-state fake switch.
    const UNFILLED: Array<[string, string]> = [
      ["OpenCode Go", "mimo-v2.5-pro"],
      ["ModelScope", "ZhipuAI/GLM-5.2"],
      // StepFun unsuffixed 3.5-flash: the vendor doesn't expose effort, a
      // single always-on thinking state
      ["StepFun", "step-3.5-flash"],
      ["StepFun en", "step-3.5-flash"],
      // Qianfan Token Plan: none of the three models is in the official
      // thinking list (2026-05-27 edition), and no official integration example
      // sends a thinking field. No evidence, so don't invent levels
      ["Baidu Qianfan Token Plan", "deepseek-v4-flash-0731"],
      ["Baidu Qianfan Token Plan", "glm-5.2"],
      ["Baidu Qianfan Token Plan", "kimi-k2.6"],
      // DeepInfra GLM-5.2: the platform doesn't declare it, sources disagree,
      // so don't invent levels before measuring
      ["DeepInfra", "zai-org/GLM-5.2"],
      // Mistral AI: with reasoning on, streaming content is a chunk array that
      // the conversion layer doesn't parse yet, and the existing
      // effortValueMode can't send "none", so the first version sends no
      // reasoning parameter and fills no levels
      ["Mistral AI", "mistral-medium-3-5"],
      ["Mistral AI", "mistral-small-2603"],
    ];
    for (const [presetName, modelId] of UNFILLED) {
      const model = catalogModel(presetName, modelId);
      expect(
        model.reasoningLevels,
        `${presetName}/${modelId} must stay unfilled`,
      ).toBeUndefined();
    }
  });

  it("only ever declares canonical Codex efforts", () => {
    for (const preset of codexProviderPresets) {
      for (const model of preset.modelCatalog ?? []) {
        for (const level of model.reasoningLevels ?? []) {
          expect(
            CANONICAL_EFFORTS,
            `${preset.name}/${model.model} level "${level}"`,
          ).toContain(level);
        }
        if (model.defaultReasoningLevel !== undefined) {
          expect(model.reasoningLevels ?? []).toContain(
            model.defaultReasoningLevel,
          );
        }
      }
    }
  });
});

import { describe, expect, it } from "vitest";
import { codexProviderPresets } from "@/config/codexProviderPresets";
import {
  extractCodexBaseUrl,
  extractCodexModelName,
  extractCodexWireApi,
} from "@/utils/providerConfigUtils";

const expectedChatPresets = new Map<
  string,
  { baseUrl: string; contextWindows: Record<string, number> }
>([
  // Volcengine Agent Plan / Coding Plan and BytePlus international (coding/v3),
  // Zhipu GLM, and both Kimi entries (open platform + Kimi Code) have all
  // switched to native Responses; see the native list below
  [
    "Baidu Qianfan Coding Plan",
    {
      baseUrl: "https://qianfan.baidubce.com/v2/coding",
      contextWindows: { "qianfan-code-latest": 131072 },
    },
  ],
  [
    "Baidu Qianfan Token Plan",
    {
      baseUrl: "https://qianfan.baidubce.com/v2/tokenplan/personal",
      contextWindows: {
        "deepseek-v4-pro": 1048576,
        "deepseek-v4-flash": 1048576,
        "deepseek-v4-flash-0731": 1048576,
        "glm-5.2": 1048576,
        "glm-5.1": 198000,
        "kimi-k2.6": 262144,
      },
    },
  ],
  [
    "StepFun",
    {
      baseUrl: "https://api.stepfun.com/step_plan/v1",
      contextWindows: {
        "step-3.7-flash": 262144,
        "step-3.5-flash-2603": 262144,
        "step-3.5-flash": 262144,
      },
    },
  ],
  [
    "StepFun en",
    {
      baseUrl: "https://api.stepfun.ai/step_plan/v1",
      contextWindows: {
        "step-3.7-flash": 262144,
        "step-3.5-flash-2603": 262144,
        "step-3.5-flash": 262144,
      },
    },
  ],
  [
    "ModelScope",
    {
      baseUrl: "https://api-inference.modelscope.cn/v1",
      contextWindows: { "ZhipuAI/GLM-5.2": 200000 },
    },
  ],
  [
    "BaiLing",
    {
      baseUrl: "https://api.ant-ling.com/v1",
      contextWindows: { "Ling-2.6-1T": 262144 },
    },
  ],
  [
    "SiliconFlow",
    {
      baseUrl: "https://api.siliconflow.cn/v1",
      contextWindows: { "deepseek-ai/DeepSeek-V4-Flash": 1048576 },
    },
  ],
  [
    "SiliconFlow en",
    {
      baseUrl: "https://api.siliconflow.com/v1",
      contextWindows: { "MiniMaxAI/MiniMax-M3": 1048576 },
    },
  ],
  [
    "AtlasCloud",
    {
      baseUrl: "https://api.atlascloud.ai/v1",
      contextWindows: { "zai-org/glm-5.2": 1048576 },
    },
  ],
  [
    "Novita AI",
    {
      baseUrl: "https://api.novita.ai/openai/v1",
      contextWindows: { "zai-org/glm-5.3": 1048576 },
    },
  ],
  [
    "Nvidia",
    {
      baseUrl: "https://integrate.api.nvidia.com/v1",
      contextWindows: { "moonshotai/kimi-k3": 1048576 },
    },
  ],
  [
    "OpenCode Go",
    {
      baseUrl: "https://opencode.ai/zen/go/v1",
      contextWindows: {
        "glm-5.3": 1000000,
        "glm-5.3-flash": 1000000,
        "kimi-k3": 1048576,
        "deepseek-v4-pro": 1048576,
        "deepseek-v4-flash": 1048576,
        "mimo-v2.5-pro": 1048576,
      },
    },
  ],
]);

describe("Codex Chat provider presets", () => {
  it.each([
    ["StepFun API", "https://api.stepfun.com/v1", "step-3.7-flash"],
    ["StepFun API en", "https://api.stepfun.ai/v1", "step-3.7-flash"],
    ["Baidu Qianfan", "https://qianfan.baidubce.com/v2", "deepseek-v4-pro"],
    [
      "Astron Coding Plan",
      "https://maas-coding-api.cn-huabei-1.xf-yun.com/v1",
      "astron-code-latest",
    ],
  ])(
    "connects %s to its native Responses endpoint",
    (name, baseUrl, modelId) => {
      const preset = codexProviderPresets.find((item) => item.name === name);

      expect(preset, `${name} preset`).toBeDefined();
      expect(preset?.apiFormat).toBe("openai_responses");
      expect(extractCodexBaseUrl(preset?.config)).toBe(baseUrl);
      expect(extractCodexWireApi(preset?.config)).toBe("responses");
      expect(extractCodexModelName(preset?.config)).toBe(modelId);
      expect(preset?.endpointCandidates).toContain(baseUrl);
      expect(preset?.modelCatalog?.[0]?.model).toBe(modelId);
      expect(preset?.codexChatReasoning).toBeUndefined();
      expect(preset?.promptCacheRouting).toBeUndefined();
    },
  );

  it("drops prompt cache routing once Kimi Coding is direct-connect", () => {
    // promptCacheRouting is only consumed by the Responses→Chat conversion
    // layer (the forwarder reinjects prompt_cache_key after conversion). With
    // native direct, Codex sends prompt_cache_key itself, and keeping this flag
    // would only make people think the card still needs routing takeover.
    const preset = codexProviderPresets.find(
      (item) => item.name === "Kimi For Coding",
    );

    expect(preset?.apiFormat).toBe("openai_responses");
    expect(preset?.promptCacheRouting).toBeUndefined();
  });

  it("keeps open-weight Qwen models scoped to pay-as-you-go catalogs", () => {
    for (const name of ["千问AI平台", "QwenCloud"]) {
      const preset = codexProviderPresets.find((item) => item.name === name);
      expect(preset, name).toBeDefined();
      expect(preset?.modelCatalog).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            model: "qwen3.8-2.4t-a95b",
            inputModalities: ["text"],
          }),
          expect.objectContaining({
            model: "qwen3.8-27b",
            inputModalities: ["text", "image"],
          }),
        ]),
      );
    }
    for (const name of ["千问AI平台 Token Plan", "QwenCloud Token Plan"]) {
      const preset = codexProviderPresets.find((item) => item.name === name);
      expect(preset, name).toBeDefined();
      const models = preset?.modelCatalog?.map((row) => row.model) ?? [];
      expect(models).not.toContain("qwen3.8-2.4t-a95b");
      expect(models).not.toContain("qwen3.8-27b");
    }
  });

  it("marks migrated Chat Completions presets for local routing", () => {
    for (const [name, expected] of expectedChatPresets) {
      const preset = codexProviderPresets.find((item) => item.name === name);

      expect(preset, `${name} preset`).toBeDefined();
      expect(preset?.apiFormat).toBe("openai_chat");
      expect(extractCodexBaseUrl(preset?.config)).toBe(expected.baseUrl);
      expect(extractCodexWireApi(preset?.config)).toBe("responses");
      expect(preset?.endpointCandidates).toContain(expected.baseUrl);
      expect(preset?.modelCatalog?.length).toBeGreaterThan(0);
      expect(extractCodexModelName(preset?.config)).toBe(
        preset?.modelCatalog?.[0]?.model,
      );
      expect(
        Object.fromEntries(
          (preset?.modelCatalog ?? []).map((model) => [
            model.model,
            model.contextWindow,
          ]),
        ),
      ).toEqual(expected.contextWindows);
    }
  });

  it("uses native Responses API for migrated CN providers without local route mapping", () => {
    const nativeResponsesPresets = new Map<
      string,
      { baseUrl?: string; contextWindows: Record<string, number> }
    >([
      // The official Codex documentation confirms Agent Plan /api/plan/v3 and
      // Coding Plan /api/coding/v3 both support the Responses API; BytePlus
      // international coding/v3 likewise
      // (docs.byteplus.com/en/docs/ModelArk/2556056, verified 2026-08-15)
      ["火山 Agent Plan", { contextWindows: { "ark-code-latest": 256000 } }],
      ["火山 Coding Plan", { contextWindows: { "ark-code-latest": 256000 } }],
      ["BytePlus", { contextWindows: { "ark-code-latest": 256000 } }],
      [
        "Volcengine Doubao",
        { contextWindows: { "doubao-seed-2-1-pro-260628": 262144 } },
      ],
      [
        "千问AI平台",
        {
          contextWindows: {
            "qwen3.8-max": 983616,
            "qwen3.8-2.4t-a95b": 983616,
            "qwen3.8-27b": 983616,
          },
        },
      ],
      // Tencent TokenHub's official Codex documentation confirms hy3 is native
      // Responses (2026-07-14)
      [
        "Tencent Hunyuan",
        {
          contextWindows: {
            hy3: 256000,
            "hy3-preview": 256000,
            "hy4-preview": 960000,
          },
        },
      ],
      // DeepSeek's official Codex documentation for V4.1 Flash uses
      // deepseek-flash; the catalog is generated by the backend mirroring the
      // official models.json by the deepseek.com host
      [
        "DeepSeek",
        {
          contextWindows: {
            "deepseek-flash": 1048576,
            "deepseek-v4-pro": 1048576,
          },
        },
      ],
      ["Longcat", { contextWindows: { "LongCat-2.0": 1048576 } }],
      [
        "MiniMax",
        {
          baseUrl: "https://api.minimax.cn/v1",
          contextWindows: { "MiniMax-M3": 1000000 },
        },
      ],
      ["MiniMax en", { contextWindows: { "MiniMax-M3": 1000000 } }],
      [
        "Xiaomi MiMo",
        {
          contextWindows: {
            "mimo-v2.5-pro": 1048576,
            "mimo-v2.5": 1048576,
            "mimo-v2.6-pro": 1048576,
            "mimo-v2.6-flash": 1048576,
            "mimo-v2.6-pro-ultraspeed": 1048576,
          },
        },
      ],
      [
        "Xiaomi MiMo Token Plan (China)",
        {
          contextWindows: {
            "mimo-v2.5-pro": 1048576,
            "mimo-v2.5": 1048576,
            "mimo-v2.6-pro": 1048576,
            "mimo-v2.6-flash": 1048576,
          },
        },
      ],
      // Zhipu has three separate endpoints (Anthropic /api/anthropic, Chat
      // /api/coding/paas/v4, Responses /api/v1), and the vendor states
      // explicitly that the wrong endpoint can't use the Coding Plan quota:
      // native Responses presets must be locked to /api/v1 (#6944;
      // docs.bigmodel.cn/cn/coding-plan/tool/codex and
      // docs.z.ai/devpack/tool/codex ship models.json, checked 2026-09-04:
      // domestic site glm-5.3 + glm-5-turbo, international site only glm-5.3)
      [
        "Zhipu GLM",
        {
          baseUrl: "https://open.bigmodel.cn/api/v1",
          contextWindows: {
            "glm-5.3": 1048576,
            "glm-5.3-flash": 1048576,
            "glm-5-turbo": 204800,
          },
        },
      ],
      [
        "Zhipu GLM en",
        {
          baseUrl: "https://api.z.ai/api/v1",
          contextWindows: { "glm-5.3": 1048576, "glm-5.3-flash": 1048576 },
        },
      ],
      // Both of Kimi's official Codex integration documents require wire_api =
      // "responses" and state plainly that the server natively implements the
      // Responses API without local routing or protocol conversion
      // (platform.kimi.com/docs/guide/codex-kimi.md and
      // kimi.com/code/docs/third-party-tools/codex.html, rechecked with a real
      // Key probe on 2026-09-09)
      [
        "Kimi",
        {
          baseUrl: "https://api.moonshot.cn/v1",
          contextWindows: { "kimi-k3": 1048576, "kimi-k2.7-code": 262144 },
        },
      ],
      [
        "Kimi For Coding",
        {
          baseUrl: "https://api.kimi.com/coding/v1",
          contextWindows: {
            "kimi-for-coding": 1048576,
            "kimi-for-coding-highspeed": 262144,
            k3: 1048576,
            "k3-256k": 262144,
          },
        },
      ],
    ]);

    for (const [name, expected] of nativeResponsesPresets) {
      const preset = codexProviderPresets.find((item) => item.name === name);

      expect(preset, `${name} preset`).toBeDefined();
      expect(preset?.apiFormat).toBe("openai_responses");
      if (expected.baseUrl) {
        // A direct preset's base_url must be the vendor's Responses endpoint
        // itself (not the same site's Chat endpoint); endpointCandidates use
        // the same path tier as the main address
        expect(extractCodexBaseUrl(preset?.config)).toBe(expected.baseUrl);
        expect(preset?.endpointCandidates).toContain(expected.baseUrl);
        expect(extractCodexModelName(preset?.config)).toBe(
          preset?.modelCatalog?.[0]?.model,
        );
      }
      // Native Responses presets now carry modelCatalog: cc-switch generates
      // ~/.codex's model-catalogs.json from it when direct (shell_command
      // editing, no freeform apply_patch). Carrying a catalog no longer forces
      // "本地路由映射" (local routing mapping) on: the frontend is now decoupled by
      // apiFormat (openai_responses doesn't enable takeover by default).
      expect((preset?.modelCatalog ?? []).length).toBeGreaterThan(0);
      expect(
        Object.fromEntries(
          (preset?.modelCatalog ?? []).map((model) => [
            model.model,
            model.contextWindow,
          ]),
        ),
      ).toEqual(expected.contextWindows);
      // Native (direct) doesn't go through Chat conversion, so
      // codexChatReasoning isn't needed.
      expect(preset?.codexChatReasoning).toBeUndefined();
    }
  });

  it("ships per-model reasoningLevels for OpenCode Go mirroring models.dev", () => {
    // The valid effort levels of the Zen gateway are per model (models.dev
    // reasoning_options, 2026-09-10): a uniform union mapping would send high
    // to kimi-k3 which only declares max; this test locks the per-model table
    // to prevent regression.
    const preset = codexProviderPresets.find(
      (item) => item.name === "OpenCode Go",
    );

    expect(preset, "OpenCode Go preset").toBeDefined();
    expect(preset?.codexChatReasoning?.effortValueMode).toBe("zen");
    expect(
      Object.fromEntries(
        (preset?.modelCatalog ?? []).map((model) => [
          model.model,
          model.reasoningLevels ?? null,
        ]),
      ),
    ).toEqual({
      "glm-5.3": ["low", "high", "max"],
      "glm-5.3-flash": ["low", "high", "max"],
      "kimi-k3": ["max"],
      "deepseek-v4-pro": ["high", "max"],
      "deepseek-v4-flash": ["low", "high", "max"],
      "mimo-v2.5-pro": null,
    });
  });
});

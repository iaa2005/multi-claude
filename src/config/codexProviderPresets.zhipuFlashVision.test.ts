import { describe, expect, it } from "vitest";

import { codexProviderPresets } from "./codexProviderPresets";

// Regression (#7688): the Codex presets of both the Zhipu China and
// international sites must carry a glm-5.3-flash vision model row and
// explicitly declare ["text", "image"]. The official Codex models.json does not
// include flash yet; the basis is both sites' model pages (natively multimodal,
// 1M context, fully open in Coding Plan). Without this row, users rename the
// glm-5.3 row to flash and thereby inherit that row's hidden ["text"]
// declaration, so Codex blocks image input outright.
describe.each(["Zhipu GLM", "Zhipu GLM en"])(
  "%s preset carries the vision-capable glm-5.3-flash",
  (presetName) => {
    const preset = codexProviderPresets.find((p) => p.name === presetName);

    it("includes glm-5.3-flash with image input", () => {
      expect(preset).toBeDefined();
      const row = preset!.modelCatalog?.find(
        (r) => r.model === "glm-5.3-flash",
      );
      expect(row?.inputModalities).toEqual(["text", "image"]);
      expect(row?.contextWindow).toBe(1048576);
      expect(row?.reasoningLevels).toEqual(["low", "high", "max"]);
      expect(row?.defaultReasoningLevel).toBe("max");
      expect(row?.supportsParallelToolCalls).toBe(true);
    });

    it("keeps the text-only glm-5.3 declaration explicit", () => {
      expect(
        preset!.modelCatalog?.find((r) => r.model === "glm-5.3")
          ?.inputModalities,
      ).toEqual(["text"]);
    });
  },
);

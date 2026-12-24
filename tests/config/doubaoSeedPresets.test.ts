import { describe, expect, it } from "vitest";
import { codexProviderPresets } from "@/config/codexProviderPresets";
import { openclawProviderPresets } from "@/config/openclawProviderPresets";

// Regression: the same doubao model declares contextWindow in both the Codex
// catalog and the OpenClaw settingsConfig, and the two must match. There was
// once a drift where OpenClaw said 128000 and Codex 262144, giving OpenClaw
// users too small a context window and early compaction/truncation of long
// contexts.
describe("Volcengine Doubao preset consistency across apps", () => {
  const DOUBAO_MODEL_ID = "doubao-seed-2-1-pro-260628";
  const EXPECTED_CONTEXT_WINDOW = 262144;

  it("keeps the doubao context window in sync between OpenClaw and Codex", () => {
    const codexPreset = codexProviderPresets.find(
      (item) => item.name === "Volcengine Doubao",
    );
    const codexModel = (codexPreset?.modelCatalog ?? []).find(
      (model) => model.model === DOUBAO_MODEL_ID,
    );
    expect(codexModel, "Codex Volcengine Doubao catalog model").toBeDefined();
    expect(codexModel?.contextWindow).toBe(EXPECTED_CONTEXT_WINDOW);

    const openclawPreset = openclawProviderPresets.find(
      (item) => item.name === "Volcengine Doubao",
    );
    const openclawModel = (openclawPreset?.settingsConfig.models ?? []).find(
      (model) => model.id === DOUBAO_MODEL_ID,
    );
    expect(openclawModel, "OpenClaw Volcengine Doubao model").toBeDefined();
    expect(openclawModel?.contextWindow).toBe(EXPECTED_CONTEXT_WINDOW);

    // Changing either side alone breaks this equality. This is the assertion
    // that really prevents drift.
    expect(openclawModel?.contextWindow).toBe(codexModel?.contextWindow);
  });
});

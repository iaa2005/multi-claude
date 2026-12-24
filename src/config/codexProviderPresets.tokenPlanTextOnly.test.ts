import { describe, expect, it } from "vitest";

import { codexProviderPresets } from "./codexProviderPresets";

// The DeepSeek official endpoint has routed `deepseek-v4-flash` to the
// image-capable V4.1 Flash, so the global text-only list no longer includes
// this id (#7283). What Qianfan / Tencent Token Plan host is still the
// text-only V4 deployment (the Qianfan Coding Plan documentation explicitly
// says attaching an image gives 400), so it has to be covered by an explicit
// declaration in the preset row, otherwise it fails open to "can attach
// images".
const textOnlyDeepSeekHosts = [
  "Baidu Qianfan Token Plan",
  // FluxA resells the same Qianfan Token Plan (the international team
  // deployment), likewise text-only
  "FluxA Token Plan",
  "Tencent Token Plan Enterprise Pro",
  "Tencent Token Plan Enterprise Pro (Intl)",
];

describe("third-party Token Plan DeepSeek V4 rows stay text-only", () => {
  it.each(textOnlyDeepSeekHosts)("%s declares text-only", (name) => {
    const preset = codexProviderPresets.find((p) => p.name === name);
    expect(preset, name).toBeDefined();
    const rows = (preset!.modelCatalog ?? []).filter((row) =>
      row.model.startsWith("deepseek-v4-"),
    );
    expect(rows.length, `${name} carries DeepSeek V4 rows`).toBeGreaterThan(0);
    for (const row of rows) {
      expect(row.inputModalities, `${name}/${row.model}`).toEqual(["text"]);
    }
  });

  it("distinguishes official V4.1 Flash vision from text-only V4 Pro", () => {
    const preset = codexProviderPresets.find((p) => p.name === "DeepSeek");
    expect(preset).toBeDefined();
    expect(
      preset!.modelCatalog?.find((row) => row.model === "deepseek-flash")
        ?.inputModalities,
    ).toEqual(["text", "image"]);
    expect(
      preset!.modelCatalog?.find((row) => row.model === "deepseek-v4-pro")
        ?.inputModalities,
    ).toEqual(["text"]);
  });
});

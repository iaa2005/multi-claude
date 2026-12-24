import { describe, expect, it } from "vitest";
import { formatContextWindow, parseContextWindow } from "@/lib/contextWindow";

describe("contextWindow", () => {
  it.each([
    ["4M", 4_000_000],
    ["4m", 4_000_000],
    ["1.5M", 1_500_000],
    ["1,5 М", 1_500_000],
    ["256k", 256_000],
    ["262144", 262_144],
    ["4 000 000", 4_000_000],
    ["4,000,000", 4_000_000],
  ])("parses %s", (text, tokens) => {
    expect(parseContextWindow(text)).toBe(tokens);
  });

  it.each(["", "4", "0", "-1M", "abc", "4G", "1M2"])("rejects %j", (text) => {
    expect(parseContextWindow(text)).toBeNull();
  });

  it.each([200_000, 262_144, 1_000_000, 1_048_576, 1_050_000, 4_000_000])(
    "formats %d without losing precision",
    (tokens) => {
      expect(parseContextWindow(formatContextWindow(tokens))).toBe(tokens);
    },
  );
});

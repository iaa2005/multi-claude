import { describe, it, expect } from "vitest";
import { isValidUserAgentHeader } from "@/lib/userAgent";

// Aligned with the byte-level rules of the backend parse_custom_user_agent /
// http::HeaderValue::from_str: valid = b>=32 && b!=127 || b=='\t'. That is,
// only control characters (0x00–0x1F except \t, and 0x7F) are invalid; visible
// ASCII and non-ASCII are both valid. Control characters are built with
// String.fromCharCode, to avoid embedding raw bytes in the source.
const NUL = String.fromCharCode(0);
const DEL = String.fromCharCode(0x7f);

describe("isValidUserAgentHeader", () => {
  it("treats empty / whitespace-only as valid (unset)", () => {
    expect(isValidUserAgentHeader("")).toBe(true);
    expect(isValidUserAgentHeader("   ")).toBe(true);
  });

  it("accepts visible ASCII (trimmed)", () => {
    expect(isValidUserAgentHeader("claude-cli/2.1.161")).toBe(true);
    expect(isValidUserAgentHeader("  claude-cli/2.1.161  ")).toBe(true);
  });

  it("accepts non-ASCII — matches backend HeaderValue byte rule", () => {
    expect(isValidUserAgentHeader("claude-cli/1.0 中文")).toBe(true);
  });

  it("accepts internal tab", () => {
    expect(isValidUserAgentHeader("claude\tcli")).toBe(true);
  });

  it("rejects control characters (newline / null / DEL)", () => {
    expect(isValidUserAgentHeader("claude\ncli")).toBe(false);
    expect(isValidUserAgentHeader(`claude${NUL}cli`)).toBe(false);
    expect(isValidUserAgentHeader(`claude${DEL}cli`)).toBe(false);
  });
});

// The frontend uses AppId uniformly as the app identifier (consistent with the
// backend command parameter `app`)
export type AppId =
  | "claude"
  | "claude-desktop"
  | "claude-science"
  | "codex"
  | "gemini"
  | "grokbuild"
  | "opencode"
  | "openclaw"
  | "hermes"
  | "pi"
  | "mcode";

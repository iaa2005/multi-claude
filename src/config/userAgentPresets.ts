/**
 * Custom User-Agent presets.
 *
 * The values come from curl tests in PR #3671 of the UA allowlist of Kimi
 * Coding Plan (api.kimi.com/coding):
 * `claude-cli/*`, `claude-code/*` and `Kilo-Code/*` pass; `codex-cli` and
 * `kimi-cli` get a 403.
 * The allowlist only checks the UA name prefix, not the version number, so
 * static values are enough and they won't expire when Claude Code is upgraded.
 * Correction 2026-09-09: Kimi Code now officially supports direct Codex
 * connections; a real codex_cli_rs/0.153.4 calling
 * api.kimi.com/coding/v1/responses passed throughout. The 403 conclusion above
 * only held for the Chat/Anthropic path of that time; the Codex preset has
 * moved to a native Responses direct connection and no longer needs to disguise
 * itself with these presets.
 *
 * The first entry is the full format the official Claude Code CLI actually
 * sends (see `claude-cli/2.1.2 (external, cli)` used for detection in
 * `stream_check.rs`), closest to a real client and the most reliable at passing
 * strict UA checks; the rest are short variants.
 *
 * These presets are mainly for the scenario where "a coding agent not on the
 * allowlist (Codex/Gemini/Hermes/OpenClaw etc.) wants to reach an upstream with
 * UA restrictions": the forwarded request is disguised as a client already on
 * the allowlist. Whether to use them is the user's explicit choice.
 */
export const USER_AGENT_PRESETS: readonly string[] = [
  "claude-cli/2.1.161 (external, cli)",
  "claude-cli/2.1.161",
  "claude-code/1.0.0",
  "claude-code/0.1.0",
  "Kilo-Code/1.0",
];

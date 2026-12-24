const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/**
 * The server-side check of auto mode is only supported by the official
 * endpoint; through a gateway, Claude Code pops up a notice needing
 * confirmation in every session. Set to "0" to use Claude Code's own check
 * instead, and the notice no longer appears.
 */
export const CLAUDE_AUTO_MODE_SERVER_ENV = "CLAUDE_CODE_AUTO_MODE_SERVER";

/**
 * Fill in the gateway default when adding a Claude provider: except for
 * official and cloud providers (Bedrock, Vertex direct, where the server-side
 * check ships with the platform), turn off the server-side check of auto mode
 * by default. A preset that writes it itself takes precedence.
 */
export function withClaudeGatewayDefaults(
  fields: Record<string, unknown>,
  category: string | undefined,
): Record<string, unknown> {
  if (category === "official" || category === "cloud_provider") {
    return fields;
  }
  const env = isRecord(fields.env) ? fields.env : {};
  if (CLAUDE_AUTO_MODE_SERVER_ENV in env) {
    return fields;
  }
  return { ...fields, env: { ...env, [CLAUDE_AUTO_MODE_SERVER_ENV]: "0" } };
}

/**
 * When adding a Claude provider, lay the preset's fields (only key fields and
 * exclusive fields) over the current live for display, matching the result
 * after switching: the preset's top-level keys and `env` keys override the
 * same-named keys of live, and the rest keeps live's content and order. How key
 * fields are recognized is decided by the backend; this only does the overlay.
 */
export function overlayClaudeProviderFields(
  base: Record<string, unknown>,
  fields: Record<string, unknown>,
): Record<string, unknown> {
  const result: Record<string, unknown> = { ...base };
  for (const [key, value] of Object.entries(fields)) {
    if (key !== "env") {
      result[key] = value;
    }
  }
  if ("env" in base || "env" in fields) {
    result.env = {
      ...(isRecord(base.env) ? base.env : {}),
      ...(isRecord(fields.env) ? fields.env : {}),
    };
  }
  return result;
}

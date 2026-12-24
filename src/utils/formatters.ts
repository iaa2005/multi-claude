/**
 * Format a JSON string
 * @param value - raw JSON string
 * @returns formatted JSON string (2-space indent)
 * @throws if the JSON format is invalid
 */
export function formatJSON(value: string): string {
  const trimmed = value.trim();
  if (!trimmed) {
    return "";
  }
  const parsed = JSON.parse(trimmed);
  return JSON.stringify(parsed, null, 2);
}

/**
 * Smart parsing of MCP JSON config.
 * Supports two formats:
 * 1. A plain config object: { "command": "npx", "args": [...], ... }
 * 2. Wrapped with a key name:  "server-name": { "command": "npx", ... }  or  {
 *    "server-name": {...} }
 *
 * @param jsonText - JSON string
 * @returns { id?: string, config: object, formattedConfig: string }
 * @throws if the JSON format is invalid
 */
export function parseSmartMcpJson(jsonText: string): {
  id?: string;
  config: any;
  formattedConfig: string;
} {
  let trimmed = jsonText.trim();
  if (!trimmed) {
    return { config: {}, formattedConfig: "" };
  }

  // If it is a key-value fragment ("key": {...}), wrap it into a complete
  // object
  if (trimmed.startsWith('"') && !trimmed.startsWith("{")) {
    trimmed = `{${trimmed}}`;
  }

  const parsed = JSON.parse(trimmed);

  // If it is a single-key object whose value is an object, extract the key name
  // and config
  const keys = Object.keys(parsed);
  if (
    keys.length === 1 &&
    parsed[keys[0]] &&
    typeof parsed[keys[0]] === "object" &&
    !Array.isArray(parsed[keys[0]])
  ) {
    const id = keys[0];
    const config = parsed[id];
    return {
      id,
      config,
      formattedConfig: JSON.stringify(config, null, 2),
    };
  }

  // Otherwise use as is
  return {
    config: parsed,
    formattedConfig: JSON.stringify(parsed, null, 2),
  };
}

/**
 * TOML formatting is disabled
 *
 * Reason: smol-toml's parse/stringify loses all comments and the original
 * layout.
 * Since TOML is often used for config files, comments are important
 * documentation, and losing them would cause a serious user experience problem.
 *
 * Future options:
 * - Use @ltd/j-toml (supports preserving comments, but needs an extra
 *   dependency and a complex API)
 * - Implement a lightweight solution that only formats indentation/whitespace
 * - Use toml-eslint-parser + a custom generator
 *
 * For now the recommendation is: rely on the existing TOML syntax validation
 * (useCodexTomlValidation) and provide no formatting.
 */

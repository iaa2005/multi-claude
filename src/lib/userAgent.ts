/**
 * Custom User-Agent validity check.
 *
 * Strictly consistent with the backend `parse_custom_user_agent` (based on
 * `http::HeaderValue::from_str`): HeaderValue judges validity by **bytes**,
 * with the rule `b >= 32 && b != 127 || b == '\t'`. That is:
 * - tabs (\t), visible ASCII (0x20–0x7E), and any non-ASCII characters (all
 *   UTF-8 bytes ≥ 0x80) are valid;
 * - only control characters are invalid: 0x00–0x1F except \t (including
 *   newlines) and 0x7F (DEL).
 *
 * An empty string (empty after trim) counts as "not set" and is valid.
 */
export function isValidUserAgentHeader(value: string): boolean {
  const trimmed = value.trim();
  if (trimmed === "") return true;
  // eslint-disable-next-line no-control-regex
  return !/[\x00-\x08\x0a-\x1f\x7f]/.test(trimmed);
}

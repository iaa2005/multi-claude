/**
 * Normalizes URL-safe Base64 (RFC 4648 §5) to the standard alphabet `atob`
 * recognizes, and restores `+` eaten by URL parsing (it turns into a space).
 *
 * The standard Base64 alphabet has no `-` or `_`, so these two replacements do
 * not affect standard input.
 *
 * ⚠️ This must stay semantically consistent with the backend
 * `deeplink/utils.rs::decode_base64_param`. The backend tries the four engines
 * STANDARD / STANDARD_NO_PAD / URL_SAFE / URL_SAFE_NO_PAD in turn; if the
 * frontend only recognized the standard alphabet, the same link would produce
 * the mismatch "the confirmation dialog shows opaque Base64 or an empty list
 * while the backend decodes and saves the real content", that is, the user
 * clicks confirm without seeing the payload.
 */
function toStandardBase64Alphabet(value: string): string {
  return value.replace(/ /g, "+").replace(/-/g, "+").replace(/_/g, "/");
}

function trimOuterLineBreaks(value: string): string {
  return value.replace(/^[\r\n]+|[\r\n]+$/g, "");
}

/**
 * Decode Base64 encoded UTF-8 string
 *
 * This function handles various Base64 edge cases that can occur when
 * Base64 strings are passed through URLs:
 * - Spaces (URL parsing may convert '+' to space)
 * - Missing padding ('=' characters)
 * - Standard and URL-safe alphabets (RFC 4648 §4 and §5)
 *
 * @param str - Base64 encoded string
 * @returns Decoded UTF-8 string
 */
export function decodeBase64Utf8(str: string): string {
  try {
    // Keep spaces intact until they are restored to `+`. Using `trim()` here
    // would discard a URL-decoded `+` at either edge and diverge from the
    // backend decoder, which trims only CR/LF characters.
    let cleaned = toStandardBase64Alphabet(trimOuterLineBreaks(str));

    // Try to decode with standard Base64 first
    try {
      const binString = atob(cleaned);
      const bytes = Uint8Array.from(binString, (m) => m.codePointAt(0)!);
      return new TextDecoder("utf-8", { fatal: false }).decode(bytes);
    } catch (e1) {
      // If standard fails, try adding padding
      const remainder = cleaned.length % 4;
      if (remainder !== 0) {
        cleaned += "=".repeat(4 - remainder);
      }
      const binString = atob(cleaned);
      const bytes = Uint8Array.from(binString, (m) => m.codePointAt(0)!);
      return new TextDecoder("utf-8", { fatal: false }).decode(bytes);
    }
  } catch (e) {
    console.error("Base64 decode error:", e, "Input:", str);
    // Last resort fallback using deprecated but sometimes working method
    try {
      return decodeURIComponent(
        escape(atob(toStandardBase64Alphabet(trimOuterLineBreaks(str)))),
      );
    } catch {
      // If all else fails, return original string
      return str;
    }
  }
}

/**
 * Unify common Chinese/full-width/curly quotes into ASCII quotes to avoid TOML
 * parse failures.
 * - Double quotes: ” “ „ ‟ ＂ → "
 * - Single quotes: ’ ‘ ＇ → '
 * To be conservative, don't replace book title marks/corner brackets (《》, 「」
 * etc.), to avoid wrongly affecting the meaning of the content.
 */
export const normalizeQuotes = (text: string): string => {
  if (!text) return text;
  return (
    text
      // Double quote family → "
      .replace(/[“”„‟＂]/g, '"')
      // Single quote family → '
      .replace(/[‘’＇]/g, "'")
  );
};

/**
 * Normalization specifically for TOML text; currently equivalent to
 * normalizeQuotes, can be extended later (e.g. whitespace, line endings).
 */
export const normalizeTomlText = (text: string): string =>
  normalizeQuotes(text);

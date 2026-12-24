/** A 1M window: Claude clients' `[1M]` marker starts here (same as the backend's `ONE_M_WINDOW`). */
export const ONE_M_WINDOW = 1_000_000;

/** Anything smaller is most likely a missing unit (`4` meant as `4M`), so it is rejected. */
const MIN_WINDOW = 1_000;

/**
 * A window as typed by the user: `4M`, `1.5M`, `256K`, or an exact token count
 * (spaces, underscores and commas may group digits). K and M are powers of
 * 1000, matching what the picker shows. Returns `null` when the text is not
 * recognised.
 */
export function parseContextWindow(text: string): number | null {
  const compact = text.trim().replace(/[\s_]/g, "");
  const match = /^(\d+(?:[.,]\d+)?)([kкmм])$/i.exec(compact);
  let tokens: number;
  if (match) {
    const unit = /[kк]/i.test(match[2]) ? 1_000 : 1_000_000;
    tokens = Math.round(Number(match[1].replace(",", ".")) * unit);
  } else if (/^(\d+|\d{1,3}(,\d{3})+)$/.test(compact)) {
    tokens = Number(compact.replace(/,/g, ""));
  } else {
    return null;
  }
  return Number.isSafeInteger(tokens) && tokens >= MIN_WINDOW ? tokens : null;
}

/** Short form of a window. Abbreviates only when no precision is lost, otherwise writes the exact number, so `parseContextWindow` always reads the same value back. */
export function formatContextWindow(tokens: number): string {
  if (tokens >= ONE_M_WINDOW && tokens % 10_000 === 0) {
    return `${tokens / ONE_M_WINDOW}M`;
  }
  if (tokens >= 1_000 && tokens % 1_000 === 0) return `${tokens / 1_000}K`;
  return String(tokens);
}

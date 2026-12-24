import { extractErrorMessage } from "@/utils/errorUtils";

/** Error code of the backend `LiveWriteError::EditConflict`. */
export const LIVE_EDIT_CONFLICT_CODE = "LIVE_EDIT_CONFLICT";

export interface LiveEditConflict {
  /** Key paths changed by another program during editing, e.g. `hooks`, `env.DEBUG`. */
  keys: string[];
}

/**
 * On editor save, these keys had been changed by another program (e.g. Claude
 * Code) after the window was opened. The backend returns a JSON string, and the
 * frontend uses it to let the user choose which side to keep.
 */
export function parseLiveEditConflict(error: unknown): LiveEditConflict | null {
  const message = extractErrorMessage(error);
  if (!message.includes(LIVE_EDIT_CONFLICT_CODE)) return null;
  try {
    const parsed = JSON.parse(message) as { code?: unknown; keys?: unknown };
    if (
      parsed.code !== LIVE_EDIT_CONFLICT_CODE ||
      !Array.isArray(parsed.keys)
    ) {
      return null;
    }
    return { keys: parsed.keys.map(String) };
  } catch {
    return null;
  }
}

import { useSyncExternalStore } from "react";
import type { HermesMemoryKind } from "@/types";

/**
 * Drafts of the Hermes memory page. The save button is in the header (rendered
 * in App) and the editing area is in the panel; the two are not in the same
 * subtree, so drafts are shared in this small store:
 * - draft: content in the editing area; saved: content last read or saved
 *   successfully. Different = unsaved changes.
 * - One draft per memory, not lost when switching tabs; cleared when leaving
 *   the memory page (panel unmounts), and the files are reread on return.
 */
export interface HermesMemoryDraftState {
  active: HermesMemoryKind;
  draft: Partial<Record<HermesMemoryKind, string>>;
  saved: Partial<Record<HermesMemoryKind, string>>;
}

const initialState = (): HermesMemoryDraftState => ({
  active: "memory",
  draft: {},
  saved: {},
});

let state = initialState();
const listeners = new Set<() => void>();

function update(next: Partial<HermesMemoryDraftState>) {
  state = { ...state, ...next };
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const getState = () => state;

export const hermesMemoryDrafts = {
  getState,
  subscribe,
  setActive(kind: HermesMemoryKind) {
    if (state.active !== kind) update({ active: kind });
  },
  /** Fill into the draft the first time the file content is read; later rereads do not overwrite content being edited. */
  hydrate(kind: HermesMemoryKind, content: string) {
    if (state.saved[kind] !== undefined) return;
    update({
      draft: { ...state.draft, [kind]: content },
      saved: { ...state.saved, [kind]: content },
    });
  },
  edit(kind: HermesMemoryKind, content: string) {
    update({ draft: { ...state.draft, [kind]: content } });
  },
  /** Save succeeded: the saved-out content is authoritative (if edited again during saving, it still counts as having unsaved changes). */
  markSaved(kind: HermesMemoryKind, content: string) {
    update({ saved: { ...state.saved, [kind]: content } });
  },
  reset() {
    update(initialState());
  },
};

export function isHermesMemoryDirty(
  current: HermesMemoryDraftState,
  kind: HermesMemoryKind,
) {
  const draft = current.draft[kind];
  return draft !== undefined && draft !== current.saved[kind];
}

export function useHermesMemoryDrafts() {
  return useSyncExternalStore(subscribe, getState, getState);
}

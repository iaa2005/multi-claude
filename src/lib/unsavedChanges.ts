import { useCallback, useEffect, useRef } from "react";
import type { SyntheticEvent } from "react";

/**
 * "Unsaved changes" registration of full-page editors.
 *
 * The editor covers only the content area; the sidebar, tray and ⌘, can still
 * leave the current page, which unmounts the editor and discards the draft. The
 * editor registers here that the user touched the form, and the shell's
 * navigation entries ask first before leaving. After a successful save or close
 * the editor unmounts and the registration is withdrawn.
 */
const dirtyEditors = new Set<object>();

export const hasUnsavedChanges = () => dirtyEditors.size > 0;

/** Clear the registration after the user confirms discarding, so later navigation does not ask again */
export const discardUnsavedChanges = () => dirtyEditors.clear();

/**
 * These controls count as a change once clicked: checkboxes, switches, radios,
 * dropdown options, segmented buttons. Controls that only toggle display (show
 * key, form / JSON) are excluded by placing them in `data-unsaved-ignore`.
 */
const EDIT_CONTROL_SELECTOR = [
  '[role="checkbox"]',
  '[role="switch"]',
  '[role="radio"]',
  '[role="option"]',
  '[role="menuitemcheckbox"]',
  '[role="menuitemradio"]',
  "[aria-pressed]",
].join(",");

/**
 * Attached to the editor content area: registers unsaved changes on text input,
 * native select changes and clicks on the controls above. React synthetic
 * events bubble along the component tree, so dropdown options rendered into
 * body are received too. When `enabled` is false nothing is registered (e.g.
 * adding a provider while still choosing a preset).
 */
export function useUnsavedChangesTracker(enabled = true) {
  const token = useRef({}).current;
  useEffect(() => {
    if (!enabled) dirtyEditors.delete(token);
    return () => {
      dirtyEditors.delete(token);
    };
  }, [enabled, token]);

  const markDirty = useCallback(() => {
    if (enabled) dirtyEditors.add(token);
  }, [enabled, token]);

  const onClickCapture = useCallback(
    (event: SyntheticEvent) => {
      const target = event.target as Element | null;
      if (
        target?.closest?.(EDIT_CONTROL_SELECTOR) &&
        !target.closest("[data-unsaved-ignore]")
      ) {
        markDirty();
      }
    },
    [markDirty],
  );

  return {
    onInputCapture: markDirty,
    onChangeCapture: markDirty,
    onClickCapture,
  };
}

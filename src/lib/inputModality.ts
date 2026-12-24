/**
 * Records whether the user last used the keyboard or the pointer: add
 * data-keyboard to <html> when a "focus moving" key such as Tab / arrow keys is
 * pressed (Enter, space and Esc do not count: typing and pressing Enter in an
 * input should not give later clicks a focus ring), and remove it on mouse /
 * touch press. index.css draws focus rings only under data-keyboard, so
 * clicking buttons and tabs with the mouse does not leave a theme color outline
 * (WebView sometimes triggers :focus-visible on clicks too).
 */
const NAVIGATION_KEYS = new Set([
  "Tab",
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "Home",
  "End",
  "PageUp",
  "PageDown",
]);

export function initializeInputModality() {
  const root = document.documentElement;
  window.addEventListener(
    "keydown",
    (event) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      if (NAVIGATION_KEYS.has(event.key)) root.dataset.keyboard = "";
    },
    true,
  );
  window.addEventListener(
    "pointerdown",
    () => {
      delete root.dataset.keyboard;
    },
    true,
  );
}

/** Whether the latest operation was keyboard (a navigation key was pressed and the mouse not clicked since) */
export function isKeyboardModality() {
  return document.documentElement.hasAttribute("data-keyboard");
}

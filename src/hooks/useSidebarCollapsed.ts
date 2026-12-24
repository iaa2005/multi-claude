import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { isMac } from "@/lib/platform";

/** When the window is narrower than this width the sidebar collapses into an icon rail automatically (if the user chose manually, the manual choice wins). */
export const SIDEBAR_AUTO_COLLAPSE_WIDTH = 960;

const STORAGE_KEY = "cc-switch-sidebar-collapsed";

export const SIDEBAR_EXPANDED_WIDTH = 288;
/** Width of the icon rail when collapsed: the macOS traffic lights (bigger in newer versions) need about 74px, so widen to 84 on Mac */
export const sidebarRailWidth = () => (isMac() ? 84 : 72);

const TOGGLE_DURATION_MS = 200;
const TOGGLE_EASING = "cubic-bezier(0.2, 0, 0, 1)";
let running: {
  animation: Animation;
  cover: HTMLElement;
  edge: () => number;
} | null = null;

/**
 * Sidebar open/close doesn't transition width: a width animation reflows on the
 * main thread every frame, and WKWebView main thread rendering is also limited
 * to around 60fps, which looks choppy on ProMotion screens.
 * Instead the sidebar and content area are laid out at the final width in one
 * step (only one layout), and then a transform animation of a cover plate draws
 * "the sidebar edge moving": transform runs on the compositor and can keep up
 * with 120Hz. The plate is inserted between the sidebar and the content area,
 * and its width is the difference between the two sidebar widths:
 * - expanding: the plate has the content area's background color; it first
 *   covers the extra part of the sidebar, then slides right under the content
 *   area, revealing the sidebar;
 * - collapsing: the plate has the sidebar's background color; it first covers
 *   the left part of the content area, then slides left under the sidebar,
 *   revealing the content.
 * The plate's edge is the divider line during this time.
 */
function animateToggle(nav: HTMLElement, fromWidth: number, toWidth: number) {
  const main = document.getElementById("content-area");
  if (!main || typeof main.animate !== "function") return;
  if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;

  // Toggling again before the previous slide finished: continue sliding from
  // the edge position currently visible, without jumping
  const startEdge = running ? running.edge() : fromWidth;
  if (running) {
    // The cancel event is dispatched asynchronously, so clean up the old plate
    // and stacking level here synchronously, to avoid it tearing down the new
    // animation when it arrives late
    const previous = running;
    running = null;
    previous.animation.cancel();
    previous.cover.remove();
  }
  nav.style.removeProperty("z-index");
  main.style.removeProperty("z-index");
  if (startEdge === toWidth) return;

  const expanding = toWidth > startEdge;
  const left = Math.min(startEdge, toWidth);
  const width = Math.abs(toWidth - startEdge);
  const line = "hsl(var(--border))";
  const cover = document.createElement("div");
  cover.setAttribute("aria-hidden", "true");
  Object.assign(cover.style, {
    position: "fixed",
    top: "0",
    bottom: "0",
    left: `${left}px`,
    width: `${width}px`,
    zIndex: "1",
    pointerEvents: "none",
    background: expanding ? "var(--bg-app)" : "var(--bg-sidebar)",
    boxShadow: expanding ? `-1px 0 0 0 ${line}` : `1px 0 0 0 ${line}`,
  });
  nav.after(cover);
  // The side the plate slides into stays above it; when collapsing, main is not
  // raised, and its isolate keeps the z-indexed elements in the content area
  // (sticky table headers, FullScreenPanel) under the plate together
  (expanding ? main : nav).style.zIndex = "2";

  const animation = cover.animate(
    [
      { transform: "none" },
      { transform: `translateX(${expanding ? width : -width}px)` },
    ],
    { duration: TOGGLE_DURATION_MS, easing: TOGGLE_EASING },
  );
  const edge = () => {
    const transform = getComputedStyle(cover).transform;
    const x =
      transform && transform !== "none"
        ? new DOMMatrixReadOnly(transform).m41
        : 0;
    return (expanding ? left : left + width) + x;
  };
  running = { animation, cover, edge };
  const cleanup = () => {
    if (running?.animation !== animation) return;
    running = null;
    cover.remove();
    nav.style.removeProperty("z-index");
    main.style.removeProperty("z-index");
  };
  animation.onfinish = cleanup;
  animation.oncancel = cleanup;
}

export const sidebarWidth = (collapsed: boolean) =>
  collapsed ? sidebarRailWidth() : SIDEBAR_EXPANDED_WIDTH;

function readManualPreference(): boolean | null {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved === "true") return true;
    if (saved === "false") return false;
  } catch {
    // If it can't be read, decide automatically by window width
  }
  return null;
}

function isNarrowWindow(): boolean {
  return (
    typeof window !== "undefined" &&
    window.innerWidth < SIDEBAR_AUTO_COLLAPSE_WIDTH
  );
}

/**
 * Sidebar expand / collapse: by default follows the window width (collapses
 * below 960), and after a manual toggle with ⌘\ or the button the manual choice
 * is remembered.
 * Only used inside Sidebar: with the state in App, every toggle would re-render
 * the whole page and the animation would drop its first frame.
 */
export function useSidebarCollapsed(navRef: RefObject<HTMLElement | null>) {
  const [manual, setManual] = useState<boolean | null>(readManualPreference);
  const [narrow, setNarrow] = useState(isNarrowWindow);

  useEffect(() => {
    const onResize = () => setNarrow(isNarrowWindow());
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const collapsed = manual ?? narrow;
  // Only manual toggles slide; auto-collapse from dragging the window goes
  // straight to the final position
  const animateFrom = useRef<number | null>(null);

  useLayoutEffect(() => {
    const from = animateFrom.current;
    animateFrom.current = null;
    if (from !== null && navRef.current) {
      animateToggle(navRef.current, from, sidebarWidth(collapsed));
    }
  }, [collapsed, navRef]);

  const toggle = useCallback(() => {
    const next = !collapsed;
    animateFrom.current = sidebarWidth(collapsed);
    setManual(next);
    try {
      localStorage.setItem(STORAGE_KEY, String(next));
    } catch {
      // Failing to remember it doesn't affect this toggle
    }
  }, [collapsed]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key === "\\") {
        event.preventDefault();
        toggle();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [toggle]);

  return { collapsed, toggle };
}

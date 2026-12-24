import * as React from "react";
import { cn } from "@/lib/utils";

interface IndicatorRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * Slider of segmented controls / tabs: measures the position of the selected
 * item (the child matched by selector) relative to the container, and lets an
 * absolutely positioned indicator slide over from the previous item. The
 * container needs position: relative. No transition is added before the first
 * measurement, so that it does not fly in from the top left corner when the
 * page opens; re-measured with ResizeObserver when the window or text changes.
 */
export function useSlidingIndicator<T extends HTMLElement>(
  selector: string,
  value: unknown,
) {
  const ref = React.useRef<T>(null);
  const [rect, setRect] = React.useState<IndicatorRect | null>(null);
  const [animate, setAnimate] = React.useState(false);

  React.useLayoutEffect(() => {
    const container = ref.current;
    if (!container) return;
    const measure = () => {
      const target = container.querySelector<HTMLElement>(selector);
      const next = target
        ? {
            x: target.offsetLeft,
            y: target.offsetTop,
            width: target.offsetWidth,
            height: target.offsetHeight,
          }
        : null;
      // While the sidebar opens or closes, the container changes width every
      // frame and the selected item's position most likely has not moved: do
      // not trigger a re-render if unchanged
      setRect((prev) =>
        prev &&
        next &&
        prev.x === next.x &&
        prev.y === next.y &&
        prev.width === next.width &&
        prev.height === next.height
          ? prev
          : next,
      );
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(container);
    for (const child of Array.from(container.children)) observer.observe(child);
    return () => observer.disconnect();
  }, [selector, value]);

  React.useEffect(() => {
    if (!rect || animate) return;
    const frame = requestAnimationFrame(() => setAnimate(true));
    return () => cancelAnimationFrame(frame);
  }, [rect, animate]);

  return { ref, rect, animate };
}

const MOTION =
  "transition-[transform,width,height] duration-200 ease-out motion-reduce:transition-none";

/** The slider moves left / top, not transform; see SegmentThumb for the reason. */
const THUMB_MOTION =
  "transition-[left,top,width,height] duration-200 ease-out motion-reduce:transition-none";

/**
 * The raised white block of a segmented control, laid under the selected item.
 * The button itself must be relative + paint no background. It does not slide
 * with transform: WebKit creates a compositing layer for a transform
 * transition, and the button lying over the slider gets promoted to a layer
 * too; layers are aligned to whole pixels, so the icon jitters by half a pixel
 * when the slide starts and ends.
 */
export function SegmentThumb({
  rect,
  animate,
  className,
}: {
  rect: IndicatorRect | null;
  animate: boolean;
  /** Border radius etc., matching the selected item */
  className?: string;
}) {
  if (!rect) return null;
  return (
    <span
      aria-hidden="true"
      className={cn(
        "pointer-events-none absolute bg-surface shadow-v7-sm",
        animate && THUMB_MOTION,
        className,
      )}
      style={{
        left: rect.x,
        top: rect.y,
        width: rect.width,
        height: rect.height,
      }}
    />
  );
}

/** The underline of tabs: sits against the bottom edge of the container and slides only its horizontal position and width. */
export function TabUnderline({
  rect,
  animate,
  className,
}: {
  rect: IndicatorRect | null;
  animate: boolean;
  className?: string;
}) {
  if (!rect) return null;
  return (
    <span
      aria-hidden="true"
      className={cn(
        "pointer-events-none absolute bottom-0 left-0 h-0.5 rounded-full bg-fg-1",
        animate && MOTION,
        className,
      )}
      style={{ transform: `translateX(${rect.x}px)`, width: rect.width }}
    />
  );
}

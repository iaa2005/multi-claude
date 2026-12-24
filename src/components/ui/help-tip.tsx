import * as React from "react";
import * as PopoverPrimitive from "@radix-ui/react-popover";
import { CircleHelp } from "lucide-react";
import { cn } from "@/lib/utils";

/**
 * Explanation card (v7 round 8 "?"; spec in
 * docs/research/2026-09-30-ui-design-v7/HELP_BRIEF.md).
 *
 * - Opens after 300ms of hover, closes 200ms after moving away (moving into the
 *   card doesn't close it); opens immediately on keyboard focus. Only
 *   recognizes keyboard focus (:focus-visible): when a popover opens, Radix
 *   automatically puts focus on the first focusable element inside, which is
 *   often the "?", and opening a popover by mouse shouldn't pop up the card
 *   along the way.
 * - Click to pin; Escape or clicking elsewhere closes.
 * - Doesn't steal focus (modal=false); no buttons, forms or links in the card.
 * - Only rules and term explanations; consequences such as losing things or
 *   needing a restart go on buttons, confirmation dialogs or toasts, not here.
 *
 * The dark small bubble (tooltip.tsx) only reports names for icon-only buttons
 * and holds no explanatory sentences.
 */

const OPEN_DELAY = 300;
const CLOSE_DELAY = 200;

/** Whether focus came from the keyboard (Tab / arrow keys); when the browser doesn't recognize :focus-visible, treat it as keyboard */
function isKeyboardFocus(element: HTMLElement) {
  try {
    return element.matches(":focus-visible");
  } catch {
    return true;
  }
}

function useHoverCard() {
  const [open, setOpen] = React.useState(false);
  const [pinned, setPinned] = React.useState(false);
  const timer = React.useRef<number | undefined>(undefined);

  const clear = () => {
    if (timer.current !== undefined) {
      window.clearTimeout(timer.current);
      timer.current = undefined;
    }
  };

  React.useEffect(() => clear, []);

  const schedule = (next: boolean, delay: number) => {
    clear();
    timer.current = window.setTimeout(() => setOpen(next), delay);
  };

  return {
    open: open || pinned,
    pinned,
    onPointerEnter: () => {
      if (!pinned) schedule(true, OPEN_DELAY);
    },
    onPointerLeave: () => {
      if (!pinned) schedule(false, CLOSE_DELAY);
    },
    onFocus: (event: React.FocusEvent<HTMLElement>) => {
      if (!isKeyboardFocus(event.currentTarget)) return;
      clear();
      setOpen(true);
    },
    onBlur: () => {
      if (!pinned) {
        clear();
        setOpen(false);
      }
    },
    onClick: () => {
      clear();
      setPinned((value) => !value);
      setOpen(true);
    },
    onOpenChange: (next: boolean) => {
      // Escape / clicking elsewhere
      if (!next) {
        clear();
        setPinned(false);
        setOpen(false);
      }
    },
  };
}

interface HelpCardProps {
  id: string;
  title?: React.ReactNode;
  children: React.ReactNode;
  side?: "top" | "bottom";
  align?: "start" | "end";
  onPointerEnter: () => void;
  onPointerLeave: () => void;
}

function HelpCard({
  id,
  title,
  children,
  side = "bottom",
  align = "start",
  onPointerEnter,
  onPointerLeave,
}: HelpCardProps) {
  return (
    <PopoverPrimitive.Portal>
      <PopoverPrimitive.Content
        id={id}
        role="tooltip"
        side={side}
        align={align}
        sideOffset={6}
        alignOffset={-8}
        collisionPadding={8}
        onOpenAutoFocus={(event) => event.preventDefault()}
        onCloseAutoFocus={(event) => event.preventDefault()}
        onPointerEnter={onPointerEnter}
        onPointerLeave={onPointerLeave}
        className="z-[120] w-max max-w-[300px] rounded-[8px] border border-border bg-surface px-3 pb-2.5 pt-[9px] text-caption text-fg-1 shadow-v7-md outline-none data-[state=open]:animate-in data-[state=open]:fade-in-0 data-[state=closed]:animate-out data-[state=closed]:fade-out-0"
      >
        {title ? (
          <span className="mb-0.5 block font-semibold">{title}</span>
        ) : null}
        {children}
      </PopoverPrimitive.Content>
    </PopoverPrimitive.Portal>
  );
}

export interface HelpTipProps {
  /** Card title, also the accessible name of the "?" button. Written as a question or a noun. */
  title: string;
  /** Body, one sentence, ≤ 80 characters. */
  children: React.ReactNode;
  side?: "top" | "bottom";
  align?: "start" | "end";
  className?: string;
}

/** The "?" button placed after the word being explained. */
export function HelpTip({
  title,
  children,
  side,
  align,
  className,
}: HelpTipProps) {
  const id = React.useId();
  const descId = `${id}-desc`;
  const hover = useHoverCard();

  return (
    <PopoverPrimitive.Root open={hover.open} onOpenChange={hover.onOpenChange}>
      {/* The card mounts only when open; screen readers read this always-present copy */}
      <span id={descId} className="sr-only">
        {children}
      </span>
      <PopoverPrimitive.Trigger asChild>
        <button
          type="button"
          aria-label={title}
          aria-describedby={descId}
          onPointerEnter={hover.onPointerEnter}
          onPointerLeave={hover.onPointerLeave}
          onFocus={hover.onFocus}
          onBlur={hover.onBlur}
          onClick={(event) => {
            event.preventDefault();
            hover.onClick();
          }}
          className={cn(
            "-my-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full align-middle text-fg-3 transition-colors hover:bg-subtle hover:text-fg-1 data-[state=open]:bg-subtle data-[state=open]:text-fg-1",
            className,
          )}
        >
          <CircleHelp className="h-3.5 w-3.5" strokeWidth={1.5} />
        </button>
      </PopoverPrimitive.Trigger>
      <HelpCard
        id={id}
        title={title}
        side={side}
        align={align}
        onPointerEnter={hover.onPointerEnter}
        onPointerLeave={hover.onPointerLeave}
      >
        {children}
      </HelpCard>
    </PopoverPrimitive.Root>
  );
}

export interface DisabledReasonProps {
  /** Why it can't be clicked. When empty, render the child as is. */
  reason?: React.ReactNode;
  /** A button. When there is a reason it is set to aria-disabled (not the native disabled, otherwise it can't receive hover or enter the Tab order), and clicks have no effect. */
  children: React.ReactElement<{
    onClick?: React.MouseEventHandler;
    "aria-disabled"?: boolean | "true" | "false";
    "aria-describedby"?: string;
    disabled?: boolean;
    className?: string;
  }>;
  side?: "top" | "bottom";
  align?: "start" | "end";
}

/**
 * The disable reason hangs on the button itself: the explanation card appears
 * on hovering / focusing the button. Disable reasons in overlays such as menus,
 * dialogs and drawers are still written as a visible second line, without using
 * this component.
 */
export function DisabledReason({
  reason,
  children,
  side,
  align,
}: DisabledReasonProps) {
  const id = React.useId();
  const descId = `${id}-desc`;
  const hover = useHoverCard();

  if (!reason) return children;

  const button = React.cloneElement(children, {
    disabled: false,
    "aria-disabled": "true",
    "aria-describedby": descId,
    onClick: (event: React.MouseEvent) => {
      event.preventDefault();
      hover.onClick();
    },
    className: cn(children.props.className, "cursor-not-allowed opacity-45"),
  });

  return (
    <PopoverPrimitive.Root open={hover.open} onOpenChange={hover.onOpenChange}>
      <PopoverPrimitive.Anchor asChild>
        <span
          className="inline-flex"
          onPointerEnter={hover.onPointerEnter}
          onPointerLeave={hover.onPointerLeave}
          onFocus={hover.onFocus}
          onBlur={hover.onBlur}
        >
          {button}
          <span id={descId} className="sr-only">
            {reason}
          </span>
        </span>
      </PopoverPrimitive.Anchor>
      <HelpCard
        id={id}
        side={side}
        align={align}
        onPointerEnter={hover.onPointerEnter}
        onPointerLeave={hover.onPointerLeave}
      >
        {reason}
      </HelpCard>
    </PopoverPrimitive.Root>
  );
}

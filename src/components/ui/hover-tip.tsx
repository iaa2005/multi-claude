import * as React from "react";
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from "@/components/ui/tooltip";
import { isKeyboardModality } from "@/lib/inputModality";

export interface HoverTipProps {
  /** Tooltip content: says what the button does, one short sentence. When empty, render the child as is. */
  content?: React.ReactNode;
  /** A focusable element (button); needs to accept a ref. */
  children: React.ReactElement;
  side?: "top" | "bottom" | "left" | "right";
  align?: "start" | "center" | "end";
  /** Closes once the mouse leaves the trigger element; the tooltip itself receives no pointer events. */
  disableHoverableContent?: boolean;
}

/** The "…" at the end of copy is the convention for menu items that "会弹出对话框" (open a dialog); in a tooltip it looks truncated, so remove it. */
function stripEllipsis(content: React.ReactNode): React.ReactNode {
  return typeof content === "string"
    ? content.replace(/\s*(…|\.{3})$/, "")
    : content;
}

/** Radix's onFocus skips opening when defaultPrevented (composeEventHandlers) */
function keepClosedUnlessKeyboard(event: React.FocusEvent) {
  if (!isKeyboardModality()) event.preventDefault();
}

/**
 * Global hover tooltip: shows a dark pill immediately on hover. Brings its own
 * 0-delay Provider, so it works anywhere. All icon-only buttons use it to
 * report the action; the button itself still needs an aria-label.
 *
 * Only recognizes keyboard focus: when a menu / popover closes, Radix returns
 * focus to the trigger button, and that returned focus must not count as hover,
 * otherwise the "⋯" tooltip would pop up and stay (with the mouse not on it at
 * all).
 */
export function HoverTip({
  content,
  children,
  side = "bottom",
  align = "center",
  disableHoverableContent,
}: HoverTipProps) {
  if (content === undefined || content === null || content === "") {
    return children;
  }
  return (
    <TooltipProvider delayDuration={0} skipDelayDuration={0}>
      <Tooltip disableHoverableContent={disableHoverableContent}>
        <TooltipTrigger asChild onFocus={keepClosedUnlessKeyboard}>
          {children}
        </TooltipTrigger>
        <TooltipContent
          side={side}
          align={align}
          className={
            disableHoverableContent ? "pointer-events-none" : undefined
          }
        >
          {stripEllipsis(content)}
        </TooltipContent>
      </Tooltip>
    </TooltipProvider>
  );
}

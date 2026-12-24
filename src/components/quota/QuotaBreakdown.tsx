import type { ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import { cn } from "@/lib/utils";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import { TONE_TEXT } from "./QuotaLines";
import type {
  QuotaBreakdown,
  QuotaBreakdownItem,
  QuotaLine,
} from "./quotaRules";

/**
 * Quota that doesn't fit on one line (several stored resets): the whole line
 * (that segment on a card) is a button that opens to list the details one by
 * one (the expiry date of each, same-day expiries merged into one). Shared by
 * the auth center, the card quota column and the expanded quota bar.
 *
 * `className` goes to the button, using the layout of the caller's original
 * line; it extends 4px on each side to leave room for the hover background
 * without moving the text.
 */
export function QuotaBreakdownRow({
  line,
  breakdown,
  className,
  align = "start",
  children,
}: {
  line: QuotaLine;
  breakdown: QuotaBreakdown;
  className?: string;
  /** Which side of the button the popup aligns with: the card quota column is on the right, so use end */
  align?: "start" | "end";
  children: ReactNode;
}) {
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          aria-label={breakdown.openLabel}
          // On cards, don't let the click bubble to the card
          onClick={(event) => event.stopPropagation()}
          className={cn(
            className,
            "group/breakdown -mx-1 rounded-control px-1 text-start transition-colors hover:bg-subtle focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring data-[state=open]:bg-subtle",
          )}
        >
          {children}
        </button>
      </PopoverTrigger>
      <PopoverContent
        align={align}
        sideOffset={6}
        aria-label={breakdown.title}
        className="w-[236px] rounded-panel border-border bg-surface p-3 shadow-v7-md"
      >
        <div className="mb-2 flex items-baseline justify-between gap-3 text-caption">
          <span className="font-medium text-fg-1">{breakdown.title}</span>
          <span className="whitespace-nowrap tabular-nums text-fg-2">
            {line.value ?? line.text}
          </span>
        </div>
        <BreakdownItems items={breakdown.items} />
        {breakdown.footer && (
          <BreakdownItems
            items={breakdown.footer}
            className="mt-2 border-t border-border pt-2"
          />
        )}
      </PopoverContent>
    </Popover>
  );
}

/** The ⌄ after the description text, flipped when open */
export function QuotaBreakdownChevron() {
  return (
    <ChevronDown
      aria-hidden
      className="h-3 w-3 shrink-0 transition-transform group-hover/breakdown:text-fg-1 group-data-[state=open]/breakdown:rotate-180"
      strokeWidth={1.5}
    />
  );
}

function BreakdownItems({
  items,
  className,
}: {
  items: QuotaBreakdownItem[];
  className?: string;
}) {
  return (
    <ul className={cn("flex flex-col gap-1 text-caption", className)}>
      {items.map((item) => (
        <li key={item.key} className="flex items-center gap-2">
          <span
            className={cn(
              "whitespace-nowrap",
              item.tone === "normal" ? "text-fg-1" : TONE_TEXT[item.tone],
            )}
          >
            {item.label}
          </span>
          <span className="min-w-0 flex-1 truncate text-fg-3">{item.hint}</span>
          <span className="whitespace-nowrap text-end tabular-nums text-fg-2">
            {item.value}
          </span>
        </li>
      ))}
    </ul>
  );
}

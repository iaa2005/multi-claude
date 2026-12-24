import * as React from "react";
import { cn } from "@/lib/utils";
import { SegmentThumb, useSlidingIndicator } from "./sliding-indicator";

/**
 * Segmented control (v7 AUTHORING 「分段控件」 (Segmented control) + R1): a button
 * group + aria-pressed, not a tablist. Track --bg-subtle with 3px inner
 * padding; selected item --bg-card + small shadow. Inner radius = outer radius
 * − padding. The selected block is a separate slider (SegmentThumb) that slides
 * over from the previous item when switching.
 */
export interface SegmentedItem<T extends string> {
  value: T;
  label: React.ReactNode;
  icon?: React.ComponentType<{
    className?: string;
    strokeWidth?: number | string;
  }>;
  /** Extra content following the text (e.g. the 「生效中」 (active) dot on a mode tab) */
  trailing?: React.ReactNode;
  /** Extra styles for items other than the selected one (e.g. a mode cell that is active but not being viewed gets the mode's soft background) */
  className?: string;
  disabled?: boolean;
}

export interface SegmentedControlProps<T extends string> {
  items: SegmentedItem<T>[];
  value: T;
  onValueChange: (value: T) => void;
  "aria-label": string;
  /** 36: mode tabs, sub-page switching under the page header; 28: small toggles inside panels */
  size?: "md" | "sm";
  className?: string;
}

export function SegmentedControl<T extends string>({
  items,
  value,
  onValueChange,
  size = "md",
  className,
  ...rest
}: SegmentedControlProps<T>) {
  const indicator = useSlidingIndicator<HTMLDivElement>(
    '[aria-pressed="true"]',
    value,
  );
  return (
    <div
      ref={indicator.ref}
      role="group"
      aria-label={rest["aria-label"]}
      className={cn(
        "relative inline-flex items-stretch bg-subtle p-[3px]",
        size === "md" ? "h-9 rounded-[10px]" : "h-7 rounded-[8px]",
        className,
      )}
    >
      <SegmentThumb
        rect={indicator.rect}
        animate={indicator.animate}
        className={size === "md" ? "rounded-[7px]" : "rounded-[5px]"}
      />
      {items.map((item) => {
        const pressed = item.value === value;
        const Icon = item.icon;
        return (
          <button
            key={item.value}
            type="button"
            aria-pressed={pressed}
            disabled={item.disabled}
            onClick={() => onValueChange(item.value)}
            className={cn(
              "relative inline-flex items-center justify-center gap-1.5 whitespace-nowrap font-medium text-fg-2 transition-colors duration-150 hover:text-fg-1 disabled:cursor-not-allowed disabled:opacity-45",
              size === "md"
                ? "rounded-[7px] px-3.5 text-body"
                : "rounded-[5px] px-2.5 text-caption",
              item.className,
              pressed && "text-fg-1",
            )}
          >
            {Icon ? (
              <Icon
                className={size === "md" ? "h-4 w-4" : "h-3.5 w-3.5"}
                strokeWidth={2}
              />
            ) : null}
            {item.label}
            {item.trailing}
          </button>
        );
      })}
    </div>
  );
}

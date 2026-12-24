import * as React from "react";
import { cn } from "@/lib/utils";
import { TabUnderline, useSlidingIndicator } from "./sliding-indicator";

/**
 * Underline tabs: page-level navigation (swaps the whole content block, e.g.
 * the "请求日志 / 供应商 / …" (Request log / Providers / …) of the usage page, the
 * "供应商 / 工作区 / 配置" (Providers / Workspace / Config) of OpenClaw). Segmented
 * controls are reserved for modes and in-page filters; don't mix the two.
 */
export interface PageTabItem<T extends string> {
  value: T;
  label: React.ReactNode;
  disabled?: boolean;
}

export interface PageTabsProps<T extends string> {
  items: PageTabItem<T>[];
  value: T;
  onValueChange: (value: T) => void;
  "aria-label": string;
  /** Extra content on the right of the tab row (filters, action buttons) */
  trailing?: React.ReactNode;
  /** Generate ids for tab buttons so the tabpanel can point back with aria-labelledby */
  idPrefix?: string;
  /** Pass when associating with a tabpanel */
  controls?: string;
  /**
   * default: first-level tabs (36 high, 13px); sm: second-level tabs under
   * first-level ones (32 high, 12px, no full-row baseline, a line only under
   * the selected item), so the hierarchy is clear when the two layers are
   * stacked.
   */
  size?: "default" | "sm";
  className?: string;
}

export function PageTabs<T extends string>({
  items,
  value,
  onValueChange,
  trailing,
  idPrefix,
  controls,
  size = "default",
  className,
  ...rest
}: PageTabsProps<T>) {
  const small = size === "sm";
  const refs = React.useRef<Partial<Record<T, HTMLButtonElement | null>>>({});
  const enabled = items.filter((item) => !item.disabled);
  const indicator = useSlidingIndicator<HTMLDivElement>(
    '[aria-selected="true"]',
    value,
  );

  const onKeyDown = (event: React.KeyboardEvent<HTMLButtonElement>) => {
    const index = enabled.findIndex((item) => item.value === value);
    let next = -1;
    if (event.key === "ArrowRight") next = (index + 1) % enabled.length;
    else if (event.key === "ArrowLeft")
      next = (index - 1 + enabled.length) % enabled.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = enabled.length - 1;
    if (next < 0) return;
    event.preventDefault();
    const target = enabled[next].value;
    onValueChange(target);
    refs.current[target]?.focus();
  };

  return (
    <div
      className={cn(
        small
          ? "flex h-8 items-end gap-3"
          : "flex h-9 items-end gap-4 border-b border-border",
        className,
      )}
    >
      <div
        ref={indicator.ref}
        role="tablist"
        aria-label={rest["aria-label"]}
        className={cn(
          "relative flex h-full items-end",
          small ? "gap-3" : "gap-4",
        )}
      >
        {/* The underline is a separate element that slides on switching; first-level tabs overlap the full-row baseline */}
        <TabUnderline
          rect={indicator.rect}
          animate={indicator.animate}
          className={small ? undefined : "-bottom-px"}
        />
        {items.map((item) => {
          const selected = item.value === value;
          return (
            <button
              key={item.value}
              ref={(element) => {
                refs.current[item.value] = element;
              }}
              type="button"
              role="tab"
              id={idPrefix ? `${idPrefix}-${item.value}` : undefined}
              aria-selected={selected}
              aria-controls={controls}
              tabIndex={selected ? 0 : -1}
              disabled={item.disabled}
              onClick={() => onValueChange(item.value)}
              onKeyDown={onKeyDown}
              className={cn(
                "h-full whitespace-nowrap border-b-2 px-0.5 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:text-fg-3",
                small
                  ? "inline-flex items-center gap-1.5 text-caption"
                  : "-mb-px text-body",
                "border-transparent",
                selected
                  ? "font-semibold text-fg-1"
                  : "font-medium text-fg-2 hover:text-fg-1",
              )}
            >
              {item.label}
            </button>
          );
        })}
      </div>
      {trailing && (
        <>
          <div className="flex-1" />
          <div className="flex h-full items-center">{trailing}</div>
        </>
      )}
    </div>
  );
}

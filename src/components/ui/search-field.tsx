import * as React from "react";
import { Search, X } from "lucide-react";
import { Input } from "@/components/ui/input";
import { HoverTip } from "@/components/ui/hover-tip";
import { cn } from "@/lib/utils";

export interface SearchFieldProps
  extends Omit<
    React.InputHTMLAttributes<HTMLInputElement>,
    "value" | "onChange" | "type"
  > {
  value: string;
  onValueChange: (value: string) => void;
  /** Name of the clear button (hover tip + aria-label) */
  clearLabel: string;
  /** Outer container (fixed width, margins); the input's own styles follow Input */
  containerClassName?: string;
}

/**
 * Search box (docs/design-system.html 「输入」 (Inputs)): height 32, radius 6, a
 * 14px magnifier on the left, and a clear button on the right when there is
 * text; Esc clears first, and only when empty is it handed to the outer layer
 * (close the drawer / dialog).
 */
export const SearchField = React.forwardRef<HTMLInputElement, SearchFieldProps>(
  (
    {
      value,
      onValueChange,
      clearLabel,
      containerClassName,
      className,
      onKeyDown,
      ...props
    },
    ref,
  ) => {
    const inputRef = React.useRef<HTMLInputElement>(null);
    React.useImperativeHandle(ref, () => inputRef.current as HTMLInputElement);
    return (
      <div role="search" className={cn("relative min-w-0", containerClassName)}>
        <Search
          aria-hidden="true"
          strokeWidth={1.5}
          className="pointer-events-none absolute start-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-fg-3"
        />
        <Input
          ref={inputRef}
          type="text"
          value={value}
          onChange={(event) => onValueChange(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Escape" && value) {
              event.stopPropagation();
              event.preventDefault();
              onValueChange("");
              return;
            }
            onKeyDown?.(event);
          }}
          spellCheck={false}
          className={cn("pe-8 ps-8", className)}
          {...props}
        />
        {value && (
          <HoverTip content={clearLabel}>
            <button
              type="button"
              onClick={() => {
                onValueChange("");
                inputRef.current?.focus();
              }}
              aria-label={clearLabel}
              className="absolute end-1 top-1/2 flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded-control text-fg-3 transition-colors hover:bg-subtle hover:text-fg-1"
            >
              <X aria-hidden="true" className="h-3.5 w-3.5" strokeWidth={1.5} />
            </button>
          </HoverTip>
        )}
      </div>
    );
  },
);
SearchField.displayName = "SearchField";

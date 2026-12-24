import * as React from "react";
import { cn } from "@/lib/utils";

/**
 * Appearance shared by inputs / textareas ("输入" (Input) in
 * docs/design-system.html): radius 6, border-strong outline, theme color
 * outline + 3px glow on focus, red outline on error. Native controls that can't
 * use Input / Textarea directly assemble this.
 */
export const fieldClass =
  "w-full rounded-control border border-border-strong bg-surface px-2.5 text-body text-fg-1 transition-[border-color,box-shadow] placeholder:text-fg-3 focus:border-ring focus:outline-none focus:ring-[3px] focus:ring-ring/20 dark:focus:ring-ring/15 focus-visible:outline-none aria-[invalid=true]:border-danger disabled:cursor-not-allowed disabled:opacity-50";

export type InputProps = React.InputHTMLAttributes<HTMLInputElement>;

const Input = React.forwardRef<HTMLInputElement, InputProps>(
  ({ className, type, ...props }, ref) => {
    return (
      <input
        type={type}
        className={cn(
          fieldClass,
          "flex h-8 py-1 file:border-0 file:bg-transparent file:text-body file:font-medium file:text-fg-1",
          className,
        )}
        autoComplete="off"
        autoCorrect="off"
        autoCapitalize="off"
        spellCheck={false}
        ref={ref}
        {...props}
      />
    );
  },
);
Input.displayName = "Input";

export { Input };

import * as React from "react";
import { Slot } from "@radix-ui/react-slot";
import { cva, type VariantProps } from "class-variance-authority";
import { cn } from "@/lib/utils";

const buttonVariants = cva(
  "inline-flex items-center justify-center gap-1.5 whitespace-nowrap rounded-control text-body font-medium transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50",
  {
    variants: {
      variant: {
        // Old variants all map to v7 styles (no more blue / green buttons)
        default:
          "border border-transparent bg-action font-semibold text-action-fg hover:bg-action-hover",
        destructive:
          "border border-transparent bg-danger text-white hover:brightness-110",
        outline:
          "border border-border-strong bg-surface text-fg-1 hover:bg-subtle",
        secondary: "text-fg-2 hover:bg-subtle hover:text-fg-1",
        ghost: "text-fg-2 hover:bg-subtle hover:text-fg-1",
        mcp: "border border-transparent bg-action font-semibold text-action-fg hover:bg-action-hover",
        link: "text-action-text underline-offset-4 hover:underline",
        // ── v7 (btn-* in tokens.css): only one solid button per view, the rest
        // use neutral ──
        // Neutral solid: header primary action (action color; future theme
        // color changes only touch this set of variables)
        // The theme color's contrast with white text is low, so use 600 weight
        // uniformly
        solid:
          "border border-transparent bg-action font-semibold text-action-fg hover:bg-action-hover",
        // Neutral outline: "切换" (Switch), "添加" (Add), "设为默认" (Set as default),
        // etc. on cards
        neutral:
          "border border-border-strong bg-surface text-fg-1 hover:bg-subtle disabled:opacity-100 disabled:border-border disabled:bg-transparent disabled:text-fg-3",
        // Transparent: secondary actions with ⌄ / › in the header
        quiet: "border border-transparent text-fg-1 hover:bg-subtle",
        // Mode color solid: only for the primary action of mode switching
        direct:
          "border border-transparent bg-direct-solid text-direct-on font-semibold hover:brightness-110",
        route:
          "border border-transparent bg-route-solid text-route-on font-semibold hover:brightness-110",
        stack:
          "border border-transparent bg-stack-solid text-stack-on font-semibold hover:brightness-110",
      },
      size: {
        // Old sizes all map to the three v7 levels ("按钮" (Buttons) in
        // docs/design-system.html): default = regular (32), sm = compact (28),
        // icon = 32 square, lg only for a few large buttons (36)
        default:
          "h-8 px-3.5 transition-[background-color,filter,scale] active:scale-[0.96] [&[aria-haspopup]]:active:scale-100",
        sm: "h-7 px-3 transition-[background-color,filter,scale] active:scale-[0.96] [&[aria-haspopup]]:active:scale-100",
        lg: "h-9 px-4 transition-[background-color,filter,scale] active:scale-[0.96] [&[aria-haspopup]]:active:scale-100",
        icon: "h-8 w-8 p-0 transition-[background-color,color,scale] active:scale-[0.96] [&[aria-haspopup]]:active:scale-100",
        // v7: height 28 (in cards and dialogs) / height 32 (header, mode
        // switch) / 28 square icon button. The press shrink applies only to
        // buttons that "执行动作" (perform an action); triggers opening menus /
        // popovers (aria-haspopup) don't shrink, since the popover has its own
        // entrance animation
        compact:
          "h-7 rounded-control px-3 text-body font-medium transition-[background-color,filter,scale] active:scale-[0.96] [&[aria-haspopup]]:active:scale-100",
        regular:
          "h-8 rounded-control px-3.5 text-body font-medium transition-[background-color,filter,scale] active:scale-[0.96] [&[aria-haspopup]]:active:scale-100",
        "icon-compact":
          "h-7 w-7 rounded-control p-0 text-fg-2 hover:text-fg-1 transition-[background-color,color,scale] active:scale-[0.96] [&[aria-haspopup]]:active:scale-100",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  },
);

export interface ButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement>,
    VariantProps<typeof buttonVariants> {
  asChild?: boolean;
}

const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(
  ({ className, variant, size, asChild = false, ...props }, ref) => {
    const Comp = asChild ? Slot : "button";
    return (
      <Comp
        className={cn(buttonVariants({ variant, size, className }))}
        ref={ref}
        {...props}
      />
    );
  },
);
Button.displayName = "Button";

export { Button, buttonVariants };

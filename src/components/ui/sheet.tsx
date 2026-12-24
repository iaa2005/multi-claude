import * as React from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { ChevronLeft, X } from "lucide-react";
import { AppPageHeader } from "@/components/shell/AppPageHeader";
import { Button } from "@/components/ui/button";
import { DRAG_REGION_ATTR } from "@/lib/platform";
import { useUnsavedChangesTracker } from "@/lib/unsavedChanges";
import { cn } from "@/lib/utils";

/**
 * Right-side drawer (v7: radius 14, large shadow, width 420 / 560 by content).
 * Based on Radix Dialog: Escape closes it, the background cannot be operated
 * while it is open, and focus returns to the trigger button after closing.
 */
const Sheet = DialogPrimitive.Root;
const SheetTrigger = DialogPrimitive.Trigger;
const SheetClose = DialogPrimitive.Close;

interface SheetContentProps
  extends React.ComponentPropsWithoutRef<typeof DialogPrimitive.Content> {
  width?: number;
  /** Accessible name of the close button in the top right */
  closeLabel: string;
  /**
   * Clicking the overlay closes it. Off by default, consistent with
   * DialogContent: drawers are mostly forms, the overlay takes up most of the
   * window, and one stray click would throw away the draft. Turn it on only for
   * drawers with no draft to lose (read-only details, switches that save on
   * click).
   */
  dismissOnOutsideClick?: boolean;
}

const SheetContent = React.forwardRef<
  React.ElementRef<typeof DialogPrimitive.Content>,
  SheetContentProps
>(
  (
    {
      className,
      children,
      width = 420,
      closeLabel,
      style,
      dismissOnOutsideClick = false,
      onInteractOutside,
      ...props
    },
    ref,
  ) => (
    <DialogPrimitive.Portal>
      <DialogPrimitive.Overlay className="fixed inset-0 z-50 bg-overlay data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0" />
      <DialogPrimitive.Content
        ref={ref}
        style={{ width, ...style }}
        className={cn(
          "fixed inset-y-0 end-0 z-50 flex max-w-[100vw] flex-col overflow-hidden rounded-s-dialog border-s border-border bg-surface text-fg-1 shadow-v7-lg outline-none duration-200 data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:slide-out-to-right-4 data-[state=open]:slide-in-from-right-4",
          className,
        )}
        onInteractOutside={(event) => {
          onInteractOutside?.(event);
          if (!dismissOnOutsideClick) event.preventDefault();
        }}
        {...props}
      >
        {children}
        <DialogPrimitive.Close
          aria-label={closeLabel}
          className="absolute end-3 top-3 inline-flex h-7 w-7 items-center justify-center rounded-control text-fg-2 transition-colors hover:bg-subtle hover:text-fg-1"
        >
          <X className="h-4 w-4" strokeWidth={1.5} />
        </DialogPrimitive.Close>
      </DialogPrimitive.Content>
    </DialogPrimitive.Portal>
  ),
);
SheetContent.displayName = "SheetContent";

/** Registers changes made in a full-page editor; `display: contents` does not affect layout */
function UnsavedChangesScope({ children }: { children: React.ReactNode }) {
  return (
    <div className="contents" {...useUnsavedChangesTracker()}>
      {children}
    </div>
  );
}

/**
 * Full-page version of SheetContent: covers the content area, the header has a
 * back button (same as FullScreenPanel), and the content fills the window. Use
 * it with `<Sheet modal={false}>`: the sidebar and the window drag region stay
 * usable; clicking outside does not close it.
 */
const SheetPageContent = React.forwardRef<
  React.ElementRef<typeof DialogPrimitive.Content>,
  Omit<
    React.ComponentPropsWithoutRef<typeof DialogPrimitive.Content>,
    "title"
  > & {
    title: React.ReactNode;
    /** Accessible name of the back button */
    closeLabel: string;
  }
>(({ title, closeLabel, children, ...props }, ref) => (
  <DialogPrimitive.Portal
    container={document.getElementById("content-area") ?? undefined}
  >
    <DialogPrimitive.Content
      ref={ref}
      className="absolute inset-0 z-[60] flex flex-col bg-app text-fg-1 outline-none"
      onInteractOutside={(event) => event.preventDefault()}
      {...props}
    >
      <AppPageHeader
        variant="app"
        truncateTitle
        title={
          <DialogPrimitive.Title asChild>
            <span {...DRAG_REGION_ATTR}>{title}</span>
          </DialogPrimitive.Title>
        }
        leading={
          <DialogPrimitive.Close asChild>
            <Button
              variant="quiet"
              size="icon-compact"
              className="h-8 w-8"
              aria-label={closeLabel}
            >
              <ChevronLeft className="h-4 w-4" strokeWidth={1.5} />
            </Button>
          </DialogPrimitive.Close>
        }
      />
      <UnsavedChangesScope>{children}</UnsavedChangesScope>
    </DialogPrimitive.Content>
  </DialogPrimitive.Portal>
));
SheetPageContent.displayName = "SheetPageContent";

const SheetHeader = ({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) => (
  <div
    className={cn("shrink-0 space-y-1 pe-12 ps-5 pt-4", className)}
    {...props}
  />
);

const SheetBody = ({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) => (
  <div
    className={cn(
      "min-h-0 flex-1 overflow-y-auto scroll-stable overscroll-contain px-5 py-4",
      className,
    )}
    {...props}
  />
);

const SheetFooter = ({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) => (
  <div
    className={cn(
      "flex shrink-0 items-center justify-end gap-2 border-t border-border px-5 py-3",
      className,
    )}
    {...props}
  />
);

const SheetTitle = React.forwardRef<
  React.ElementRef<typeof DialogPrimitive.Title>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Title>
>(({ className, ...props }, ref) => (
  <DialogPrimitive.Title
    ref={ref}
    className={cn("text-section", className)}
    {...props}
  />
));
SheetTitle.displayName = "SheetTitle";

const SheetDescription = React.forwardRef<
  React.ElementRef<typeof DialogPrimitive.Description>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Description>
>(({ className, ...props }, ref) => (
  <DialogPrimitive.Description
    ref={ref}
    className={cn("text-caption text-fg-2", className)}
    {...props}
  />
));
SheetDescription.displayName = "SheetDescription";

export {
  Sheet,
  SheetTrigger,
  SheetClose,
  SheetContent,
  SheetPageContent,
  SheetHeader,
  SheetBody,
  SheetFooter,
  SheetTitle,
  SheetDescription,
};

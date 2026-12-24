import { Toaster as SonnerToaster } from "sonner";
import { useTheme } from "@/components/theme-provider";

export function Toaster() {
  const { theme } = useTheme();

  // Map the app theme to Sonner's theme
  // If it is "system", Sonner handles it itself
  const sonnerTheme = theme === "system" ? "system" : theme;

  return (
    <SonnerToaster
      position="bottom-center"
      theme={sonnerTheme}
      toastOptions={{
        duration: 2000,
        // unstyled: the selectors of sonner's built-in styles are more specific
        // than Tailwind classes and would override the background and close
        // button position here, so the whole toast is drawn ourselves
        // (positioning, stacking and slide in/out are still handled by sonner).
        // Don't add a position class to the toast: sonner stacks with absolute
        // + transform, and changing it to relative makes toasts fly all over.
        unstyled: true,
        classNames: {
          toast:
            "group flex w-full items-center gap-2.5 rounded-panel border border-border bg-surface py-2.5 pe-3.5 ps-3 text-body text-fg-1 shadow-v7-lg",
          content: "flex min-w-0 flex-1 flex-col gap-0.5",
          title: "text-body font-medium",
          description: "text-caption text-fg-2",
          // State is distinguished by icon color: success green, error red,
          // warning amber, info gray
          icon: "flex h-4 w-4 shrink-0 items-center justify-center [&>svg]:h-4 [&>svg]:w-4",
          success: "[&_[data-icon]]:text-success",
          error: "[&_[data-icon]]:text-danger",
          warning: "[&_[data-icon]]:text-warning",
          info: "[&_[data-icon]]:text-fg-2",
          loading: "[&_[data-icon]]:text-fg-2",
          // The close button is in the top right, overlapping the corner (top
          // left in RTL)
          closeButton:
            "absolute -end-2 -top-2 flex h-5 w-5 items-center justify-center rounded-full border border-border bg-surface text-fg-2 shadow-v7-sm transition-colors hover:text-fg-1 [&>svg]:h-3 [&>svg]:w-3",
          actionButton:
            "h-6 shrink-0 rounded-control px-2 text-caption font-medium text-action-text transition-colors hover:bg-subtle",
          cancelButton:
            "h-6 shrink-0 rounded-control px-2 text-caption text-fg-2 transition-colors hover:bg-subtle",
        },
      }}
    />
  );
}

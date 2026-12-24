import React from "react";
import { createPortal } from "react-dom";
import { motion, AnimatePresence, useReducedMotion } from "framer-motion";
import { ChevronLeft } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { HoverTip } from "@/components/ui/hover-tip";
import { AppPageHeader } from "@/components/shell/AppPageHeader";
import { isTextEditableTarget } from "@/utils/domUtils";
import { useUnsavedChangesTracker } from "@/lib/unsavedChanges";
import { cn } from "@/lib/utils";

interface FullScreenPanelProps {
  isOpen: boolean;
  title: string;
  /** Gray text after the title (app name) */
  subtitle?: React.ReactNode;
  /** Screen reader text of the back button, "返回" (Back) by default */
  backLabel?: string;
  /** Right side of the header */
  actions?: React.ReactNode;
  onClose: () => void;
  children: React.ReactNode;
  footer?: React.ReactNode;
  /** Defaults to no motion to avoid revealing the underlying page during a fade. */
  motionPreset?: "none" | "fade" | "slide-from-right";
  /**
   * Padding/spacing classes overriding the content scroll container. Default
   * `px-6 py-6 space-y-6`. Merged through `cn` (twMerge); passing e.g. `pt-3`
   * overrides only the top padding and keeps the rest.
   */
  contentClassName?: string;
  /**
   * Edit form: after the user changed content, confirm before leaving the
   * current page from the sidebar, tray or ⌘,. Turned on only for edit pages;
   * pages such as the auth center and speed test do not need it.
   */
  trackUnsavedChanges?: boolean;
}

/** The content area in the shell (the App's <main id="content-area">): the sub-page covers only it, leaving the sidebar */
const CONTENT_AREA_ID = "content-area";

let bodyScrollLockCount = 0;
let bodyOverflowBeforeFirstLock: string | null = null;

const lockBodyScroll = () => {
  if (bodyScrollLockCount === 0) {
    bodyOverflowBeforeFirstLock = document.body.style.overflow;
    document.body.style.overflow = "hidden";
  }
  bodyScrollLockCount += 1;
};

const unlockBodyScroll = () => {
  bodyScrollLockCount = Math.max(0, bodyScrollLockCount - 1);
  if (bodyScrollLockCount === 0) {
    document.body.style.overflow = bodyOverflowBeforeFirstLock ?? "";
    bodyOverflowBeforeFirstLock = null;
  }
};

/**
 * Reusable full-screen panel component
 * Handles portal rendering, header with back button, and footer
 * Uses solid theme colors without transparency
 */
export const FullScreenPanel: React.FC<FullScreenPanelProps> = ({
  isOpen,
  title,
  subtitle,
  backLabel,
  actions,
  onClose,
  children,
  footer,
  contentClassName,
  motionPreset = "none",
  trackUnsavedChanges = false,
}) => {
  // The component may stay mounted after the panel closes: register only when
  // open and unregister on close
  const unsavedChangesHandlers = useUnsavedChangesTracker(
    trackUnsavedChanges && isOpen,
  );
  const { t } = useTranslation();
  const prefersReducedMotion = useReducedMotion();
  const disableMotion = motionPreset === "none" || prefersReducedMotion;
  const shouldSlideFromRight =
    motionPreset === "slide-from-right" && !prefersReducedMotion;

  React.useEffect(() => {
    if (!isOpen) return;

    lockBodyScroll();
    return unlockBodyScroll;
  }, [isOpen]);

  // ESC key closes the panel
  const onCloseRef = React.useRef(onClose);

  React.useEffect(() => {
    onCloseRef.current = onClose;
  }, [onClose]);

  React.useEffect(() => {
    if (!isOpen) return;

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        // If a child component (e.g. Radix's Select/Dialog/Dropdown) already
        // consumed ESC, do not close the whole panel
        if (event.defaultPrevented) {
          return;
        }

        if (isTextEditableTarget(event.target)) {
          return; // Let inputs handle ESC themselves (e.g. clearing, blurring)
        }

        event.stopPropagation(); // Stop the event from bubbling to window, to avoid triggering the global listener of App.tsx
        onCloseRef.current();
      }
    };

    // Listen in the bubbling phase so child components (such as Radix UI)
    // handle ESC first
    window.addEventListener("keydown", handleKeyDown, false);
    return () => {
      window.removeEventListener("keydown", handleKeyDown, false);
    };
  }, [isOpen]);

  const host =
    typeof document !== "undefined"
      ? document.getElementById(CONTENT_AREA_ID)
      : null;

  return createPortal(
    <AnimatePresence>
      {isOpen && (
        <motion.div
          initial={
            disableMotion
              ? false
              : shouldSlideFromRight
                ? { x: "100%" }
                : { opacity: 0 }
          }
          animate={shouldSlideFromRight ? { x: 0 } : { opacity: 1 }}
          exit={
            disableMotion
              ? { opacity: 1 }
              : shouldSlideFromRight
                ? { x: "100%" }
                : { opacity: 0 }
          }
          transition={
            shouldSlideFromRight
              ? { duration: 0.26, ease: [0.22, 1, 0.36, 1] }
              : { duration: disableMotion ? 0 : 0.2 }
          }
          className={cn(
            "inset-0 z-[60] flex flex-col bg-app",
            host ? "absolute" : "fixed",
          )}
        >
          <AppPageHeader
            variant="app"
            title={title}
            // Titles often contain user-chosen names of unlimited length; they
            // must be able to shrink and truncate, otherwise they push the
            // window buttons out of the visible area
            truncateTitle
            subtitle={subtitle}
            actions={actions}
            leading={
              <HoverTip content={backLabel ?? t("common.back")}>
                <Button
                  type="button"
                  variant="quiet"
                  size="icon-compact"
                  className="h-8 w-8"
                  onClick={onClose}
                  aria-label={backLabel ?? t("common.back")}
                >
                  <ChevronLeft className="h-4 w-4" strokeWidth={1.5} />
                </Button>
              </HoverTip>
            }
          />

          <div className="flex-1 overflow-y-auto scroll-stable">
            <div
              className={cn("w-full space-y-6 px-6 py-6", contentClassName)}
              {...unsavedChangesHandlers}
            >
              {children}
            </div>
          </div>

          {footer && (
            <div className="flex h-14 shrink-0 items-center justify-end gap-2 border-t border-border px-6">
              {footer}
            </div>
          )}
        </motion.div>
      )}
    </AnimatePresence>,
    host ?? document.body,
  );
};

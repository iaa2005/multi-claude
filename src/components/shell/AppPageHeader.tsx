import { createContext, useContext, type ReactNode } from "react";
import { DRAG_REGION_ATTR, DRAG_REGION_STYLE } from "@/lib/platform";
import { cn } from "@/lib/utils";

/** Provided by the shell: Linux self-drawn window buttons must be attached to the far right of every screen's header. */
export const WindowControlsContext = createContext<ReactNode>(null);

const NO_DRAG = { WebkitAppRegion: "no-drag" } as React.CSSProperties;

interface AppPageHeaderProps {
  /** An actionable element before the title (the back button of a secondary page); one of this or icon */
  leading?: ReactNode;
  icon?: ReactNode;
  title: ReactNode;
  /** App pages use a 16px name + 13px page name; global pages and settings use an 18px page title */
  variant?: "app" | "page";
  /** The page name of an app page (such as "供应商" (Providers)), in gray text after the app name */
  subtitle?: ReactNode;
  /** The "?" after the title, Beta badge, counts, etc. */
  titleExtra?: ReactNode;
  /** Action area on the right: the primary button goes last, with ⋯ after it */
  actions?: ReactNode;
  /** The title may be long (such as the session name on the reader page): the title takes the remaining width and truncates when it doesn't fit */
  truncateTitle?: boolean;
  className?: string;
}

/**
 * Content area header: 52 high, the whole bar can drag the window, icon + title
 * on the left, actions on the right.
 */
export function AppPageHeader({
  leading,
  icon,
  title,
  variant = "page",
  subtitle,
  titleExtra,
  actions,
  truncateTitle = false,
  className,
}: AppPageHeaderProps) {
  const windowControls = useContext(WindowControlsContext);
  return (
    <header
      className={cn(
        "flex h-[52px] shrink-0 items-center gap-5 border-b border-border pe-4 ps-6",
        className,
      )}
      {...DRAG_REGION_ATTR}
      style={DRAG_REGION_STYLE as React.CSSProperties}
    >
      {/* Tauri only recognizes the drag attribute on the pressed element itself: the title area, title and spacer all need it for the whole bar to drag the window */}
      <div
        {...DRAG_REGION_ATTR}
        className={cn(
          "flex min-w-0 items-center gap-2.5",
          truncateTitle ? "flex-1" : "shrink-0",
        )}
      >
        {leading && (
          <span className="-ms-2 flex shrink-0 items-center" style={NO_DRAG}>
            {leading}
          </span>
        )}
        {icon && (
          <span
            aria-hidden="true"
            className="flex h-[22px] w-[22px] shrink-0 items-center justify-center text-fg-1"
          >
            {icon}
          </span>
        )}
        <h1
          {...DRAG_REGION_ATTR}
          className={cn(
            "m-0 whitespace-nowrap",
            variant === "app" ? "text-title" : "text-page",
            truncateTitle && "min-w-0 truncate",
          )}
        >
          {title}
        </h1>
        {(subtitle || titleExtra) && (
          <div className="flex items-center gap-1" style={NO_DRAG}>
            {subtitle && (
              <span className="whitespace-nowrap text-body text-fg-3">
                {subtitle}
              </span>
            )}
            {titleExtra}
          </div>
        )}
      </div>
      {!truncateTitle && <div {...DRAG_REGION_ATTR} className="flex-1" />}
      {actions && (
        <div
          className="flex min-w-0 shrink items-center justify-end gap-2"
          style={NO_DRAG}
        >
          {actions}
        </div>
      )}
      {windowControls && (
        <div className="flex shrink-0 items-center gap-1" style={NO_DRAG}>
          {windowControls}
        </div>
      )}
    </header>
  );
}

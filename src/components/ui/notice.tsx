import * as React from "react";
import {
  AlertTriangle,
  CircleAlert,
  Info,
  Layers,
  Route,
  X,
  type LucideIcon,
} from "lucide-react";
import { cn } from "@/lib/utils";

/**
 * Notice bar (v7 AUTHORING "通知条" (Notice bar)): radius 10, a 16px icon on the
 * left, no left border accent color. Stacked in one column in the app page's
 * notice slot (NoticeSlot), top to bottom by severity.
 */
export type NoticeTone =
  | "neutral"
  | "warning"
  | "danger"
  | "route"
  | "stack"
  | "direct";

const TONE: Record<
  NoticeTone,
  { box: string; icon: string; Icon: LucideIcon }
> = {
  neutral: { box: "bg-subtle", icon: "text-fg-2", Icon: Info },
  warning: {
    box: "bg-warning-soft",
    icon: "text-warning-text",
    Icon: AlertTriangle,
  },
  danger: {
    box: "bg-danger-soft",
    icon: "text-danger-text",
    Icon: CircleAlert,
  },
  route: { box: "bg-route-soft", icon: "text-route-text", Icon: Route },
  stack: { box: "bg-stack-soft", icon: "text-stack-text", Icon: Layers },
  direct: { box: "bg-direct-soft", icon: "text-direct-text", Icon: Info },
};

export interface NoticeProps {
  tone?: NoticeTone;
  icon?: LucideIcon;
  /** First line, 13px */
  title: React.ReactNode;
  /** Second line, 12px --text-2 */
  children?: React.ReactNode;
  /** Button on the right (use Button size="compact") */
  actions?: React.ReactNode;
  /** Pass when closable; the accessible name of the close button */
  onDismiss?: () => void;
  dismissLabel?: string;
  className?: string;
}

export function Notice({
  tone = "neutral",
  icon,
  title,
  children,
  actions,
  onDismiss,
  dismissLabel,
  className,
}: NoticeProps) {
  const style = TONE[tone];
  const Icon = icon ?? style.Icon;
  return (
    <div
      className={cn(
        "flex gap-2.5 rounded-panel py-2.5 pe-3.5 ps-[19px] text-body text-fg-1",
        // With only one line, the whole row is vertically centered; with a
        // second line, the icon aligns with the first line
        children ? "items-start" : "items-center",
        style.box,
        className,
      )}
    >
      <Icon
        aria-hidden="true"
        strokeWidth={1.5}
        className={cn("h-4 w-4 shrink-0", children && "mt-0.5", style.icon)}
      />
      <div className="min-w-0 flex-1">
        <div>{title}</div>
        {children ? (
          <div className="mt-0.5 text-caption text-fg-2">{children}</div>
        ) : null}
      </div>
      {actions ? (
        <div className="flex shrink-0 items-center gap-2 self-center">
          {actions}
        </div>
      ) : null}
      {onDismiss ? (
        <button
          type="button"
          aria-label={dismissLabel}
          onClick={onDismiss}
          className="-me-1 inline-flex h-6 w-6 shrink-0 items-center justify-center self-center rounded-control text-fg-2 transition-colors hover:bg-black/5 hover:text-fg-1 dark:hover:bg-white/10"
        >
          <X className="h-4 w-4" strokeWidth={1.5} />
        </button>
      ) : null}
    </div>
  );
}

/**
 * Notice slot: an always-rendered role="status" container (R4), so that hints
 * appearing after an action are read out when put in. Don't use role="alert"
 * for hints present as soon as the page opens.
 */
export function NoticeSlot({
  children,
  className,
}: {
  children?: React.ReactNode;
  className?: string;
}) {
  return (
    <div
      role="status"
      className={cn("flex flex-col gap-2 empty:hidden", className)}
    >
      {children}
    </div>
  );
}

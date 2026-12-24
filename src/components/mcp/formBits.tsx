import * as React from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronRight, CircleAlert } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  SegmentThumb,
  useSlidingIndicator,
} from "@/components/ui/sliding-indicator";
import { fieldClass } from "@/components/ui/input";
import { cn } from "@/lib/utils";

/** v7 dialog shell: width 480 (or passed in), padding 24, radius 14. */
export function V7Dialog({
  open,
  onOpenChange,
  width = 480,
  className,
  children,
  describedBy,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  width?: number;
  className?: string;
  children: React.ReactNode;
  /** Pass undefined when there is no DialogDescription to turn off Radix's warning */
  describedBy?: string;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      {open && (
        <DialogContent
          zIndex="alert"
          aria-describedby={describedBy}
          style={{ maxWidth: width }}
          className={cn(
            "max-h-[calc(100vh-48px)] gap-4 rounded-dialog border-border bg-surface p-6 text-fg-1 shadow-v7-lg sm:rounded-dialog",
            className,
          )}
        >
          {children}
        </DialogContent>
      )}
    </Dialog>
  );
}

/**
 * Confirmation dialog: consequences in the body, cancel focused by default;
 * irreversible actions (danger) use a red confirm button, recoverable ones pass
 * danger={false}. details go below the body (the body is a <p>; block content
 * such as lists goes here).
 */
export function V7ConfirmDialog({
  open,
  title,
  body,
  details,
  confirmLabel,
  danger = true,
  pending = false,
  onConfirm,
  onCancel,
}: {
  open: boolean;
  title: string;
  body: React.ReactNode;
  details?: React.ReactNode;
  confirmLabel: string;
  danger?: boolean;
  pending?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  return (
    <V7Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next && !pending) onCancel();
      }}
    >
      <div className="flex flex-col gap-1.5">
        <DialogTitle className="text-section [overflow-wrap:anywhere]">
          {title}
        </DialogTitle>
        <DialogDescription className="text-body text-fg-2">
          {body}
        </DialogDescription>
      </div>
      {details}
      <div className="flex flex-wrap justify-end gap-2 pt-1">
        <Button
          type="button"
          variant="neutral"
          size="regular"
          autoFocus
          disabled={pending}
          onClick={onCancel}
        >
          {t("common.cancel")}
        </Button>
        <Button
          type="button"
          variant={danger ? "destructive" : "solid"}
          size="regular"
          disabled={pending}
          onClick={onConfirm}
        >
          {confirmLabel}
        </Button>
      </div>
    </V7Dialog>
  );
}

/** Small pieces shared by the MCP / Skills drawers and dialogs (v7 form fields: height 32, radius 8, error outline --danger). */

/** Same look as Input (fieldClass in ui/input.tsx), with a light background when read-only */
export const FIELD_CLASS = cn(
  fieldClass,
  "h-8 min-w-0 read-only:bg-subtle read-only:text-fg-2 dark:[color-scheme:dark]",
);

export const MONO_FIELD_CLASS = cn(FIELD_CLASS, "font-mono text-caption");

/** Unified look of native checkboxes / radios (ui-checkbox / ui-radio in index.css) */
export const CHECKBOX_CLASS = "ui-checkbox";
export const RADIO_CLASS = "ui-radio";

export const LABEL_CLASS = "text-body font-medium text-fg-1";

export function FieldError({
  id,
  children,
}: {
  id?: string;
  children: React.ReactNode;
}) {
  return (
    <span
      id={id}
      className="flex items-start gap-1 text-caption text-danger-text"
    >
      <CircleAlert
        aria-hidden="true"
        className="mt-0.5 h-3.5 w-3.5 shrink-0"
        strokeWidth={1.5}
      />
      <span>{children}</span>
    </span>
  );
}

export function RequiredMark({ srText }: { srText: string }) {
  return (
    <>
      <span aria-hidden="true" className="ms-0.5 text-danger-text">
        *
      </span>
      <span className="sr-only">{srText}</span>
    </>
  );
}

/** Expand button of a collapsible section (R expand style: aria-expanded + aria-controls) */
export function DisclosureButton({
  open,
  controls,
  onToggle,
  children,
  hint,
}: {
  open: boolean;
  controls: string;
  onToggle: () => void;
  children: React.ReactNode;
  hint?: React.ReactNode;
}) {
  const Icon = open ? ChevronDown : ChevronRight;
  return (
    <button
      type="button"
      aria-expanded={open}
      aria-controls={controls}
      onClick={onToggle}
      className="-ms-1 inline-flex h-8 items-center gap-1.5 self-start whitespace-nowrap rounded-control pe-2 ps-1 text-body font-medium text-fg-1 transition-colors hover:bg-subtle"
    >
      <Icon aria-hidden="true" className="h-3.5 w-3.5" strokeWidth={2} />
      {children}
      {hint && (
        <span className="text-caption font-normal text-fg-2">{hint}</span>
      )}
    </button>
  );
}

/** Small segmented control (height 28, used for "跳过 / 覆盖" (Skip / Overwrite) in batch paste) */
export function MiniSegmented<T extends string>({
  items,
  value,
  onValueChange,
  label,
}: {
  items: Array<{ value: T; label: string }>;
  value: T;
  onValueChange: (value: T) => void;
  label: string;
}) {
  const indicator = useSlidingIndicator<HTMLDivElement>(
    '[aria-pressed="true"]',
    value,
  );
  return (
    <div
      role="group"
      aria-label={label}
      ref={indicator.ref}
      className="relative flex h-7 shrink-0 gap-0.5 rounded-[7px] bg-subtle p-0.5"
    >
      <SegmentThumb
        rect={indicator.rect}
        animate={indicator.animate}
        className="rounded-[5px]"
      />
      {items.map((item) => {
        const pressed = item.value === value;
        return (
          <button
            key={item.value}
            type="button"
            aria-pressed={pressed}
            onClick={() => onValueChange(item.value)}
            className={cn(
              "relative h-6 rounded-[5px] px-2.5 text-caption font-medium text-fg-2 transition-colors",
              pressed && "font-semibold text-fg-1",
            )}
          >
            {item.label}
          </button>
        );
      })}
    </div>
  );
}

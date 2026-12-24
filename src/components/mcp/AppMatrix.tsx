import * as React from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, Check } from "lucide-react";
import { toast } from "@/lib/toast";
import * as PopoverPrimitive from "@radix-ui/react-popover";
import type { AppId } from "@/lib/api/types";
import { Button } from "@/components/ui/button";
import { HelpTip } from "@/components/ui/help-tip";
import { HoverTip } from "@/components/ui/hover-tip";
import { AppGlyph, APP_DISPLAY_NAME } from "@/components/shell/AppGlyph";
import { SearchField } from "@/components/ui/search-field";
import { cn } from "@/lib/utils";

/**
 * "App matrix" shared by MCP and Skills: rows = server / Skill, columns = apps.
 * Neutral checkmarks (no green); write failures show a retryable ⚠; clicking a
 * column header opens the batch popover, and after a batch an undo toast is
 * shown.
 */

// ─── Batch scope (decided only here) ─────────────────────────────────────────
export type BulkScopeKind = "all" | "search" | "filter";

/**
 * The rows a batch operation actually acts on, and how the popover describes
 * this scope. Column header batch acts only on the currently searched /
 * filtered rows (the way of artboard McpBulk, deliberately changing the old
 * "act on the whole set even while searching"); the popover states the scope,
 * and undo is offered after execution.
 */
export function resolveBulkScope<T>(
  allRows: readonly T[],
  visibleRows: readonly T[],
  narrowedBy: "search" | "filter" | null,
): { rows: readonly T[]; kind: BulkScopeKind } {
  if (!narrowedBy) {
    return { rows: allRows, kind: "all" };
  }
  return { rows: visibleRows, kind: narrowedBy };
}

// ─── Column highlight (when hover / keyboard focus is on a column, its header
// lights up and shows the app name) ─────────────
/**
 * Only the header subscribes to the current column; cells get a stable setter,
 * so hovering does not rerender the whole table.
 */
const MatrixColumnSetterContext = React.createContext<
  (app: AppId, active: boolean) => void
>(() => {});
const MatrixActiveColumnContext = React.createContext<AppId | null>(null);

export function MatrixColumnHighlight({
  children,
}: {
  children: React.ReactNode;
}) {
  const [active, setActive] = React.useState<AppId | null>(null);
  const setColumn = React.useCallback((app: AppId, on: boolean) => {
    setActive((prev) => (on ? app : prev === app ? null : prev));
  }, []);
  return (
    <MatrixColumnSetterContext.Provider value={setColumn}>
      <MatrixActiveColumnContext.Provider value={active}>
        {children}
      </MatrixActiveColumnContext.Provider>
    </MatrixColumnSetterContext.Provider>
  );
}

/** Keyboard focus only: when the batch popover opened by mouse click is closed and focus returns to the header, the name should not pop up */
function isKeyboardFocus(element: Element) {
  try {
    return element.matches(":focus-visible");
  } catch {
    return true;
  }
}

function useColumnTracking(app: AppId | undefined) {
  const setColumn = React.useContext(MatrixColumnSetterContext);
  return React.useMemo(() => {
    if (!app) return {};
    return {
      onMouseEnter: () => setColumn(app, true),
      onMouseLeave: () => setColumn(app, false),
      onFocus: (event: React.FocusEvent<HTMLElement>) => {
        if (isKeyboardFocus(event.target)) setColumn(app, true);
      },
      onBlur: () => setColumn(app, false),
    };
  }, [app, setColumn]);
}

// ─── Cells ─────────────────────────────────────────────────────────────
export type MatrixCellState = "on" | "off" | "fail";

interface MatrixCellProps {
  state: MatrixCellState;
  /** Column: highlight this column's header on hover / focus */
  app?: AppId;
  /** "serena · Codex: enabled" */
  label: string;
  onClick: () => void;
  disabled?: boolean;
}

/**
 * Checkbox: the three states on, off and write failed are the same 16px rounded
 * box and the same 28px hit area, only the fill and inner symbol change (off =
 * faint outlined empty box, on = solid action color + check, failed = warning
 * outline + ⚠).
 */
export function MatrixCell({
  state,
  app,
  label,
  onClick,
  disabled,
}: MatrixCellProps) {
  const tracking = useColumnTracking(app);
  return (
    <span className="flex w-9 shrink-0 justify-center" {...tracking}>
      <HoverTip content={label}>
        <button
          type="button"
          aria-pressed={state === "on"}
          aria-label={label}
          disabled={disabled}
          data-state={state}
          onClick={(event) => {
            event.stopPropagation();
            onClick();
          }}
          className="group/cell flex h-7 w-7 items-center justify-center rounded-control outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-45"
        >
          <span
            aria-hidden="true"
            className={cn(
              // Same look as ui-checkbox: 1.5px outline, white background; on =
              // theme color background + check (the check grows from the
              // center)
              "flex h-4 w-4 items-center justify-center rounded-[4px] border-[1.5px] transition-colors duration-150",
              state === "on" &&
                "border-action bg-action text-action-fg group-hover/cell:border-action-hover group-hover/cell:bg-action-hover",
              state === "off" &&
                "border-border-strong bg-surface group-hover/cell:border-fg-3",
              state === "fail" &&
                "border-warning bg-warning-soft text-warning-text",
            )}
          >
            {state === "fail" ? (
              <AlertTriangle className="h-3 w-3" strokeWidth={2.25} />
            ) : (
              <Check
                className={cn(
                  "h-3 w-3 transition-transform duration-[120ms] ease-out motion-reduce:transition-none",
                  state === "on" ? "scale-100" : "scale-0",
                )}
                strokeWidth={3}
              />
            )}
          </span>
        </button>
      </HoverTip>
    </span>
  );
}

// ─── Column header + batch popover
// ─────────────────────────────────────────────────────
interface MatrixColumnHeaderProps {
  app: AppId;
  /** Number in the column header: how many of all rows are enabled */
  enabledCount: number;
  totalCount: number;
  /** Number of rows in the batch scope / enabled / write failures */
  scopeTotal: number;
  scopeEnabled: number;
  scopeFailed: number;
  scopeKind: BulkScopeKind;
  /** 「MCP」「Skill」 */
  noun: string;
  onEnableRest: () => void;
  onDisableAll: () => void;
  /** Extra text button in the popover (Skills: "只看在 Codex 启用的" (show only those enabled in Codex)) */
  extraAction?: { label: string; onClick: () => void };
  /** "?" next to the title (Pi: how enablement is determined) */
  help?: { title: string; body: React.ReactNode };
  /** title of the column header (Pi explains it is judged by directory) */
  title?: string;
  disabled?: boolean;
}

export function MatrixColumnHeader({
  app,
  enabledCount,
  totalCount,
  scopeTotal,
  scopeEnabled,
  scopeFailed,
  scopeKind,
  noun,
  onEnableRest,
  onDisableAll,
  extraAction,
  help,
  title,
  disabled,
}: MatrixColumnHeaderProps) {
  const { t } = useTranslation();
  const [open, setOpen] = React.useState(false);
  const countId = React.useId();
  const name = APP_DISPLAY_NAME[app];
  const rest = scopeTotal - scopeEnabled;
  const allOn = scopeTotal > 0 && rest === 0;
  const noneOn = scopeEnabled === 0;

  const tracking = useColumnTracking(app);
  const activeColumn = React.useContext(MatrixActiveColumnContext);
  // Lights up on hover / keyboard focus on this column (header or any cell);
  // when the popover is open the name is already in the popover title
  const highlighted = activeColumn === app || open;
  const showName = activeColumn === app && !open;

  const run = (action: () => void) => {
    setOpen(false);
    action();
  };

  return (
    <PopoverPrimitive.Root open={open} onOpenChange={setOpen}>
      <span
        className="relative flex w-9 shrink-0 justify-center"
        data-column={app}
        {...tracking}
      >
        <HoverTip content={title} side="top">
          <PopoverPrimitive.Trigger asChild>
            <button
              type="button"
              disabled={disabled}
              aria-label={t("appMatrix.columnAria", {
                app: name,
                on: enabledCount,
                total: totalCount,
                noun,
              })}
              data-highlighted={highlighted ? "" : undefined}
              className={cn(
                "flex h-10 w-[34px] flex-col items-center justify-center gap-0.5 rounded-control text-fg-2 outline-none transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-60",
                highlighted && "bg-selected text-fg-1",
              )}
            >
              <AppGlyph
                app={app}
                size={16}
                badgeClassName={highlighted ? "bg-selected" : "bg-subtle"}
              />
              <span
                className={cn(
                  "text-badge tabular-nums",
                  highlighted ? "font-semibold" : "font-medium",
                )}
              >
                {enabledCount}
              </span>
            </button>
          </PopoverPrimitive.Trigger>
        </HoverTip>
        {showName && (
          // The name is already in the header's accessible name; here it is
          // only for the eyes
          <span
            aria-hidden="true"
            data-testid="matrix-column-name"
            className="pointer-events-none absolute left-1/2 top-full z-20 mt-0.5 -translate-x-1/2 whitespace-nowrap rounded-control bg-inverse px-2 py-0.5 text-caption font-medium text-inverse-fg shadow-v7-sm"
          >
            {name}
          </span>
        )}
      </span>
      <PopoverPrimitive.Portal>
        <PopoverPrimitive.Content
          align="end"
          sideOffset={4}
          collisionPadding={8}
          className="z-[110] flex w-[260px] flex-col gap-2.5 rounded-panel border border-border bg-surface px-3.5 pb-3.5 pt-3 text-fg-1 shadow-v7-md outline-none data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 data-[side=bottom]:slide-in-from-top-2 data-[side=left]:slide-in-from-right-2 data-[side=right]:slide-in-from-left-2 data-[side=top]:slide-in-from-bottom-2"
        >
          <div className="flex items-center gap-2">
            <AppGlyph app={app} size={16} badgeClassName="bg-surface" />
            <span className="text-body font-semibold">{name}</span>
            {help && <HelpTip title={help.title}>{help.body}</HelpTip>}
          </div>
          <div className="flex flex-col">
            <span id={countId} className="text-caption text-fg-2">
              {t("appMatrix.pop.count", {
                on: scopeEnabled,
                total: scopeTotal,
                noun,
              })}
            </span>
            {scopeFailed > 0 && (
              <span className="text-caption text-warning-text">
                {t("appMatrix.pop.failCount", { count: scopeFailed })}
              </span>
            )}
          </div>
          <div className="flex flex-wrap gap-2">
            <Button
              type="button"
              variant="neutral"
              size="compact"
              aria-disabled={allOn || scopeTotal === 0}
              aria-describedby={allOn ? countId : undefined}
              className="aria-disabled:cursor-not-allowed aria-disabled:opacity-45"
              onClick={() => {
                if (allOn || scopeTotal === 0) return;
                run(onEnableRest);
              }}
            >
              {allOn
                ? t("appMatrix.pop.enableAll")
                : t("appMatrix.pop.enableRest", { count: rest })}
            </Button>
            <Button
              type="button"
              variant="neutral"
              size="compact"
              aria-disabled={noneOn}
              aria-describedby={noneOn ? countId : undefined}
              className="aria-disabled:cursor-not-allowed aria-disabled:opacity-45"
              onClick={() => {
                if (noneOn) return;
                run(onDisableAll);
              }}
            >
              {t("appMatrix.pop.disableAll")}
            </Button>
          </div>
          {extraAction && (
            <button
              type="button"
              onClick={() => run(extraAction.onClick)}
              className="self-start text-body font-medium text-fg-1 underline underline-offset-[3px] hover:text-fg-2"
            >
              {extraAction.label}
            </button>
          )}
          <span className="text-caption text-fg-3">
            {scopeKind === "search"
              ? t("appMatrix.pop.scopeSearch", { count: scopeTotal })
              : scopeKind === "filter"
                ? t("appMatrix.pop.scopeFilter", { count: scopeTotal })
                : t("appMatrix.pop.scopeAll", { count: scopeTotal })}
          </span>
        </PopoverPrimitive.Content>
      </PopoverPrimitive.Portal>
    </PopoverPrimitive.Root>
  );
}

// ─── Search box ─────────────────────────────────────────────────────────────
interface MatrixSearchProps {
  value: string;
  onValueChange: (value: string) => void;
  placeholder: string;
  ariaLabel: string;
  /** Screen reader announces "N found" when there is content */
  status?: string;
  className?: string;
  onEnter?: () => void;
  inputId?: string;
}

export function MatrixSearch({
  value,
  onValueChange,
  placeholder,
  ariaLabel,
  status,
  className,
  onEnter,
  inputId,
}: MatrixSearchProps) {
  const { t } = useTranslation();
  return (
    <>
      <SearchField
        id={inputId}
        value={value}
        onValueChange={onValueChange}
        clearLabel={t("appMatrix.clearSearch")}
        placeholder={placeholder}
        aria-label={ariaLabel}
        autoComplete="off"
        containerClassName={className}
        onKeyDown={(event) => {
          if (event.key === "Enter" && onEnter) {
            event.preventDefault();
            onEnter();
          }
        }}
      />
      <span role="status" className="sr-only">
        {status}
      </span>
    </>
  );
}

// ─── Small badges
// ─────────────────────────────────────────────────────────────
export function NeutralBadge({
  children,
  mono,
  className,
}: {
  children: React.ReactNode;
  mono?: boolean;
  className?: string;
}) {
  return (
    <span
      className={cn(
        "inline-flex h-[18px] shrink-0 items-center whitespace-nowrap rounded-full border border-border-strong px-1.5 text-badge font-medium text-fg-2",
        mono && "font-mono",
        className,
      )}
    >
      {children}
    </span>
  );
}

// ─── Undoable batch toast ───────────────────────────────────────────────────
export function showUndoToast(
  text: string,
  undoLabel: string,
  onUndo?: () => void,
  severity: "success" | "warning" | "error" = "success",
) {
  if (!onUndo) {
    toast[severity](text, { closeButton: true });
    return;
  }
  toast[severity](text, {
    closeButton: true,
    duration: 8000,
    action: { label: undoLabel, onClick: onUndo },
  });
}

import { useEffect, useState, type MouseEvent, type ReactNode } from "react";
import { Check, Clock, RefreshCw, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "@/lib/utils";
import { HoverTip } from "@/components/ui/hover-tip";
import {
  barPercent,
  cardRows,
  FAILED_LINE_KEY,
  countdownStr,
  formatRelativeTime,
  lineHint,
  resetText,
  type QuotaLine,
  type QuotaTone,
} from "./quotaRules";
import { QuotaBreakdownChevron, QuotaBreakdownRow } from "./QuotaBreakdown";

/** Keep v3's green / orange / red: all gray makes the quota tiers indistinguishable (user feedback) */
export const TONE_TEXT: Record<QuotaTone, string> = {
  normal: "text-green-600 dark:text-green-400",
  muted: "text-fg-3",
  warning: "text-orange-500 dark:text-orange-400",
  danger: "text-red-500 dark:text-red-400",
  plain: "",
};

export const TONE_FILL: Record<QuotaTone, string> = {
  normal: "bg-chart-1",
  muted: "bg-chart-1",
  warning: "bg-warning",
  danger: "bg-danger",
  plain: "bg-chart-1",
};

/**
 * Color only the value (the "88%" in "5 hours remaining 88%"), while the tier
 * name and "remaining" follow the outer gray text; when the sentence has no
 * separate value (used up, expired, not found), color the whole sentence. No
 * color when className isn't passed
 */
export function TonedText({
  text,
  line,
  className = TONE_TEXT[line.tone],
}: {
  text: string;
  line: Pick<QuotaLine, "tone" | "emphasis">;
  className?: string;
}) {
  if (!className) return <>{text}</>;
  const at = line.emphasis ? text.lastIndexOf(line.emphasis) : -1;
  if (at < 0) return <span className={className}>{text}</span>;
  const end = at + line.emphasis!.length;
  return (
    <>
      {text.slice(0, at)}
      <span className={className}>{line.emphasis}</span>
      {text.slice(end)}
    </>
  );
}

/** Refresh "x minutes ago" and the reset countdown every 30 seconds */
export function useNow(active: boolean) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (!active) return;
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(timer);
  }, [active]);
  return now;
}

/** The earliest upcoming reset in a line (merged lines have several tiers each with its own, write the nearest); null when there is none or all have passed */
function rowCountdown(row: QuotaLine[], now: number) {
  let earliest: string | null = null;
  for (const line of row) {
    if (!countdownStr(line.resetsAt, now)) continue;
    if (!earliest || Date.parse(line.resetsAt!) < Date.parse(earliest)) {
      earliest = line.resetsAt!;
    }
  }
  return countdownStr(earliest, now);
}

/**
 * "⏱ 2h30m" after a quota line (cards, auth center): fixed width, left aligned,
 * so the clocks of several lines align vertically; when a line has no reset
 * time, leave an empty placeholder so the right edges don't stagger
 */
export function ResetSlot({
  countdown,
  className = "ms-1.5",
}: {
  countdown: string | null;
  className?: string;
}) {
  const { t } = useTranslation();
  return (
    <span
      className={cn(
        "inline-flex w-[52px] shrink-0 items-center gap-0.5 text-fg-3",
        className,
      )}
    >
      {countdown && (
        <>
          <Clock aria-hidden className="h-2.5 w-2.5 shrink-0" strokeWidth={2} />
          <span className="sr-only">
            {t("subscription.resetsIn", { time: countdown })}
          </span>
          <span aria-hidden>{countdown}</span>
        </>
      )}
    </span>
  );
}

/** After clicking to requery, the icon spins at least this long: requests often take less than a second, too short to see that it queried */
export const MIN_REFRESH_SPIN_MS = 600;
/** How long ✓ / ✗ stays after the query finishes */
export const REFRESH_RESULT_MS = 1000;

type RefreshPhase =
  | { kind: "idle" }
  | {
      kind: "spinning";
      since: number;
      /** The Promise returned by onRefresh has a result (counted as yes from the start when no Promise is returned) */
      settled: boolean;
      /** This request itself failed */
      rejected: boolean;
    }
  | { kind: "succeeded" }
  | { kind: "failed" };

/** Result of react-query refetch(): isError is true when the request fails (even if the UI still keeps the last successful value) */
function isRejectedResult(result: unknown): boolean {
  return (
    typeof result === "object" &&
    result !== null &&
    (result as { isError?: unknown }).isError === true
  );
}

/**
 * Requery triggered by click: spin from the click until the query finishes and
 * MIN_REFRESH_SPIN_MS has passed, then change to ✓ or ✗ according to the result
 * and stay a while. ✗ can't be omitted: when it wasn't found to begin with and
 * clicking again fails again, the red text is identical before and after, and
 * without it it looks like nothing was clicked.
 *
 * Success and failure are judged both ways: the quota column changed to "quota
 * not found", or the result of refetch() is a failure. The latter covers
 * transient failures within the "keep the last successful value" window (the UI
 * still shows the old value, and looking only at quota lines would wrongly tick
 * ✓).
 * Conclude only once both the Promise has a result and loading has cleared (new
 * quota lines are rendered).
 *
 * Only recognizes clicks; background polling / window focus requeries don't
 * spin (they just fade as usual), so several cards don't flash together
 */
function useClickRefreshFeedback(loading: boolean, failed: boolean) {
  const [phase, setPhase] = useState<RefreshPhase>({ kind: "idle" });
  useEffect(() => {
    if (phase.kind === "idle") return;
    if (phase.kind === "spinning") {
      if (loading || !phase.settled) return;
      const wait = Math.max(0, phase.since + MIN_REFRESH_SPIN_MS - Date.now());
      const outcome = failed || phase.rejected ? "failed" : "succeeded";
      const timer = setTimeout(() => setPhase({ kind: outcome }), wait);
      return () => clearTimeout(timer);
    }
    const timer = setTimeout(
      () => setPhase({ kind: "idle" }),
      REFRESH_RESULT_MS,
    );
    return () => clearTimeout(timer);
  }, [phase, loading, failed]);

  const start = (result: unknown) => {
    const since = Date.now();
    const thenable =
      typeof (result as PromiseLike<unknown> | undefined)?.then === "function";
    setPhase({ kind: "spinning", since, settled: !thenable, rejected: false });
    if (!thenable) return;
    const settle = (rejected: boolean) =>
      setPhase((current) =>
        current.kind === "spinning" && current.since === since
          ? { ...current, settled: true, rejected }
          : current,
      );
    Promise.resolve(result).then(
      (value) => settle(isRejectedResult(value)),
      () => settle(true),
    );
  };

  return { phase: phase.kind, start };
}

interface QuotaLinesProps {
  lines: QuotaLine[];
  max?: number;
  queriedAt?: number | null;
  loading?: boolean;
  /** When it returns the refetch() Promise, the ✓ / ✗ after a click also reflects the success of the request itself */
  onRefresh?: () => unknown;
}

/**
 * The quota column on the right of the card (v7): at most two lines, right
 * aligned, normally gray; with many tiers the first line is the tier with the
 * shortest window and the rest are merged into one line, each segment colored
 * separately (cardRows). Click to requery; hover shows each tier, update time
 * and reset time.
 * When requery is possible, hover / keyboard focus reveals ↻ left of the first
 * line; after clicking it spins until the query finishes, then changes to ✓ / ✗
 * for a second according to the result.
 */
export function QuotaLines({
  lines,
  max = 2,
  queriedAt,
  loading = false,
  onRefresh,
}: QuotaLinesProps) {
  const { t } = useTranslation();
  const now = useNow(Boolean(queriedAt) || lines.some((line) => line.resetsAt));
  const refresh = useClickRefreshFeedback(
    loading,
    lines.some((line) => line.key === FAILED_LINE_KEY),
  );
  const spinning = refresh.phase === "spinning";
  // After clicking, ↻ isn't revealed again until the mouse leaves / focus
  // leaves: otherwise as soon as ✓ disappears, the mouse still resting there
  // would summon ↻ again
  const [quiet, setQuiet] = useState(false);
  // In the split layout there is more than one refresh area, so hover is
  // tracked with state instead (see below)
  const [hovered, setHovered] = useState(false);
  const ResultIcon = refresh.phase === "failed" ? X : Check;
  const rows = cardRows(lines, max);
  if (rows.length === 0) return null;

  const title = [
    ...lines.map((line) => lineHint(t, line, now)),
    queriedAt
      ? t("quota.updatedAt", { time: formatRelativeTime(queriedAt, now, t) })
      : null,
    onRefresh ? t("quota.clickToRefresh") : null,
  ]
    .filter(Boolean)
    .join("\n");

  // If any tier has a reset time, reserve the countdown cell after every line
  // (v7 originally only put it in the hover note, where it couldn't be seen)
  const showReset = rows.some((row) => rowCountdown(row, now));
  const resetSlot = (row: QuotaLine[]) =>
    showReset ? <ResetSlot countdown={rowCountdown(row, now)} /> : null;

  const rowNodes = rows.map((row) => (
    <span
      key={row.map((line) => line.key).join("+")}
      className="flex max-w-full items-center justify-end"
    >
      {row.length === 1 ? (
        <span className="min-w-0 truncate text-fg-2">
          <TonedText text={row[0].text} line={row[0]} />
        </span>
      ) : (
        <span className="min-w-0 truncate text-fg-2">
          {row.map((line, index) => (
            <span key={line.key}>
              {index > 0 && " · "}
              <TonedText text={line.short ?? line.text} line={line} />
            </span>
          ))}
        </span>
      )}
      {resetSlot(row)}
    </span>
  ));

  const className = cn(
    "flex shrink-0 flex-col items-end text-caption leading-[18px] tabular-nums whitespace-nowrap",
    // The text is still 136 wide, with the countdown cell (52 + gap) added on
    // top
    showReset ? "w-[194px]" : "w-[136px]",
    loading && !spinning && "opacity-60",
  );

  if (!onRefresh) {
    return (
      <span className={className} title={title}>
        {rowNodes}
      </span>
    );
  }

  // Use aria-disabled rather than disabled: a disabled button may not receive
  // mouseleave in Chromium, and moving the mouse away while spinning would
  // leave quiet stuck
  const busy = loading || spinning;
  const refreshProps = {
    "aria-busy": busy,
    "aria-disabled": busy,
    onClick: (event: MouseEvent) => {
      event.stopPropagation();
      if (busy) return;
      setQuiet(true);
      refresh.start(onRefresh());
    },
    onMouseEnter: () => setHovered(true),
    onMouseLeave: () => {
      setHovered(false);
      setQuiet(false);
    },
    onBlur: () => setQuiet(false),
  };
  const split = rows.some((row) => row.some((line) => line.breakdown));
  const icon =
    refresh.phase === "succeeded" || refresh.phase === "failed" ? (
      <ResultIcon
        aria-hidden
        data-testid={`quota-refresh-${refresh.phase}`}
        className={cn(
          "h-[11px] w-[11px] shrink-0 motion-safe:animate-in motion-safe:fade-in-0 motion-safe:zoom-in-75",
          refresh.phase === "failed" ? "text-danger-text" : "text-fg-3",
        )}
        strokeWidth={2}
      />
    ) : (
      <RefreshCw
        aria-hidden
        data-testid="quota-refresh-icon"
        className={cn(
          "h-[11px] w-[11px] shrink-0 text-fg-3 group-hover:text-fg-2",
          spinning
            ? "motion-safe:animate-spin"
            : quiet
              ? "hidden"
              : split
                ? hovered
                  ? "block"
                  : "hidden group-focus-visible:block"
                : "hidden group-hover:block group-focus-visible:block",
        )}
        strokeWidth={1.75}
      />
    );

  if (split) {
    return (
      <SplitQuotaColumn
        rows={rows}
        className={className}
        title={title}
        icon={icon}
        showReset={showReset}
        resetSlot={resetSlot}
        refreshProps={refreshProps}
      />
    );
  }

  // ↻ goes left of the first line: the column is right aligned, so its
  // appearing / disappearing only occupies the blank space on the left and the
  // text doesn't move
  const [firstRow, ...restRows] = rowNodes;
  return (
    <button
      type="button"
      className={cn(
        className,
        "group rounded-control text-end transition-opacity focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
      )}
      title={title}
      {...refreshProps}
    >
      <span className="flex max-w-full items-center justify-end gap-1">
        {icon}
        <span className="flex min-w-0 flex-col items-end">{firstRow}</span>
      </span>
      {restRows}
    </button>
  );
}

interface RefreshProps {
  "aria-busy": boolean;
  "aria-disabled": boolean;
  onClick: (event: MouseEvent) => void;
  onMouseEnter: () => void;
  onMouseLeave: () => void;
  onBlur: () => void;
}

/**
 * When one segment can open details ("Weekly 64% · Reset 3 times ⌄"): that
 * segment becomes a dropdown on its own and the rest still requery on click.
 * A button can't be nested in a button, so the whole column is split into
 * several pieces: the first refresh piece is a real button (keyboard and screen
 * readers recognize it), later refresh pieces only take mouse clicks, and the
 * dropdown segment is its own button.
 * When the dropdown segment occupies its own line and a countdown cell is
 * reserved, ⌄ goes into that cell, vertically aligned with the ⏱ of the line
 * above.
 */
function SplitQuotaColumn({
  rows,
  className,
  title,
  icon,
  showReset,
  resetSlot,
  refreshProps,
}: {
  rows: QuotaLine[][];
  className: string;
  title: string;
  icon: ReactNode;
  showReset: boolean;
  resetSlot: (row: QuotaLine[]) => ReactNode;
  refreshProps: RefreshProps;
}) {
  const { t } = useTranslation();
  const refreshText = rows
    .flat()
    .filter((line) => !line.breakdown)
    .map((line) => line.text)
    .join(", ");
  let mainPlaced = false;

  return (
    <div className={className}>
      {rows.map((row, rowIndex) => {
        const merged = row.length > 1;
        // This line has only the dropdown segment: ⌄ occupies the icon position
        // of the countdown cell, and the remaining width is left blank
        const chevronInSlot = showReset && !merged && Boolean(row[0].breakdown);
        // Consecutive ordinary segments are merged into one refresh area;
        // segments with details form their own piece
        const parts: { breakdown: boolean; lines: QuotaLine[] }[] = [];
        for (const line of row) {
          const last = parts[parts.length - 1];
          if (!line.breakdown && last && !last.breakdown) last.lines.push(line);
          else
            parts.push({ breakdown: Boolean(line.breakdown), lines: [line] });
        }
        let segment = 0;
        const segmentText = (line: QuotaLine) => {
          const node = (
            <span key={line.key}>
              {segment > 0 && " · "}
              <TonedText
                text={(merged && line.short) || line.text}
                line={line}
              />
            </span>
          );
          segment += 1;
          return node;
        };

        return (
          <span
            key={row.map((line) => line.key).join("+")}
            className="flex max-w-full items-center justify-end text-fg-2"
          >
            {parts.map((part) => {
              if (part.breakdown) {
                const line = part.lines[0];
                const separator = segment > 0;
                segment += 1;
                return (
                  <span key={line.key} className="flex shrink-0 items-center">
                    {separator && <span>&nbsp;·&nbsp;</span>}
                    <QuotaBreakdownRow
                      line={line}
                      breakdown={line.breakdown!}
                      align="end"
                      className="flex items-center gap-0.5"
                    >
                      <TonedText
                        text={(merged && line.short) || line.text}
                        line={line}
                      />
                      {chevronInSlot ? (
                        <span className="ms-1 flex">
                          <QuotaBreakdownChevron />
                        </span>
                      ) : (
                        <QuotaBreakdownChevron />
                      )}
                    </QuotaBreakdownRow>
                    {/* Same width as the "ms-1.5 + 52-wide countdown cell" of the line above: gap-0.5 + ms-1 + ⌄ 12 + 40 */}
                    {chevronInSlot && <span className="w-10" />}
                  </span>
                );
              }
              const key = part.lines.map((line) => line.key).join("+");
              const text = part.lines.map(segmentText);
              if (!mainPlaced) {
                mainPlaced = true;
                return (
                  <button
                    key={key}
                    type="button"
                    title={title}
                    aria-label={`${refreshText} · ${t("quota.clickToRefresh")}`}
                    className="group flex min-w-0 items-center gap-1 rounded-control text-end focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    {...refreshProps}
                  >
                    {rowIndex === 0 && icon}
                    <span className="min-w-0 truncate">{text}</span>
                  </button>
                );
              }
              return (
                <span
                  key={key}
                  aria-hidden
                  title={title}
                  className="min-w-0 cursor-pointer truncate"
                  onClick={refreshProps.onClick}
                  onMouseEnter={refreshProps.onMouseEnter}
                  onMouseLeave={refreshProps.onMouseLeave}
                >
                  {text}
                </span>
              );
            })}
            {!chevronInSlot && resetSlot(row)}
          </span>
        );
      })}
    </div>
  );
}

interface QuotaBarsProps {
  /** The name of each tier and its line (the name in its own column) */
  rows: { label: string; line: QuotaLine; note?: string }[];
  title?: ReactNode;
  queriedAt?: number | null;
  loading?: boolean;
  onRefresh?: () => void;
  footer?: ReactNode;
  className?: string;
}

const BAR_ROW_CLASS = "flex h-[18px] items-center gap-2 text-caption";

/** Expanded quota bar (auth center, expanded multi-plan): the bar length follows the value (remaining or used, see barPercent) */
export function QuotaBars({
  rows,
  title,
  queriedAt,
  loading = false,
  onRefresh,
  footer,
  className,
}: QuotaBarsProps) {
  const { t } = useTranslation();
  const now = useNow(
    Boolean(queriedAt) || rows.some(({ line }) => line.resetsAt),
  );

  return (
    <div
      className={cn(
        "rounded-panel border border-border bg-surface px-3.5 py-2.5",
        className,
      )}
    >
      {(title || queriedAt || onRefresh) && (
        <div className="mb-1.5 flex items-center justify-between gap-2 text-caption">
          <span className="font-medium text-fg-2">{title}</span>
          <span className="flex items-center gap-1 text-fg-3">
            {queriedAt
              ? t("quota.updatedAt", {
                  time: formatRelativeTime(queriedAt, now, t),
                })
              : null}
            {onRefresh && (
              <HoverTip content={t("subscription.refresh")}>
                <button
                  type="button"
                  onClick={onRefresh}
                  disabled={loading}
                  className="rounded-control p-1 text-fg-3 hover:bg-subtle hover:text-fg-1 disabled:opacity-50"
                  aria-label={t("subscription.refresh")}
                >
                  <RefreshCw
                    className={cn("h-3 w-3", loading && "animate-spin")}
                  />
                </button>
              </HoverTip>
            )}
          </span>
        </div>
      )}
      <div className="flex flex-col gap-1">
        {rows.map(({ label, line, note }) => {
          const width = barPercent(line);
          // There is room when expanded, so the reset time is written right
          // after the value (on cards it is only in the hover note)
          const trailing = [resetText(t, line, now), note]
            .filter(Boolean)
            .join(" · ");
          const cells = (
            <>
              <span className="w-[72px] shrink-0 truncate text-fg-2">
                {label}
              </span>
              {line.caption ? (
                <span className="flex w-[120px] shrink-0 items-center gap-0.5 text-fg-3">
                  <span className="truncate">{line.caption}</span>
                  {line.breakdown && <QuotaBreakdownChevron />}
                </span>
              ) : (
                <span
                  role="meter"
                  aria-label={`${label}: ${line.value ?? line.text}`}
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={Math.round(width)}
                  className="relative h-1 w-[120px] shrink-0 overflow-hidden rounded-full bg-chart-grid"
                >
                  <span
                    className={cn(
                      "absolute inset-y-0 start-0 rounded-full",
                      TONE_FILL[line.tone],
                    )}
                    style={{ width: `${width}%` }}
                  />
                </span>
              )}
              {/* There is already a quota bar beside it, so the value isn't colored when normal */}
              <span className="shrink-0 text-end tabular-nums whitespace-nowrap text-fg-1">
                <TonedText
                  text={line.value ?? line.text}
                  line={line}
                  className={line.tone === "normal" ? "" : TONE_TEXT[line.tone]}
                />
              </span>
              {trailing && (
                <span className="min-w-0 truncate text-fg-3">{trailing}</span>
              )}
            </>
          );
          return line.breakdown ? (
            <QuotaBreakdownRow
              key={line.key}
              line={line}
              breakdown={line.breakdown}
              className={BAR_ROW_CLASS}
            >
              {cells}
            </QuotaBreakdownRow>
          ) : (
            <div key={line.key} className={BAR_ROW_CLASS} title={line.detail}>
              {cells}
            </div>
          );
        })}
      </div>
      {footer}
    </div>
  );
}

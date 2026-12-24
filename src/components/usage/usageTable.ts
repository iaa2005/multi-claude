/**
 * Styles shared by the tables in usage statistics (request log, providers,
 * models, pricing): column header 12px --text-2, row height 36, divider
 * --border; the table area scrolls horizontally by itself and the page does not
 * overflow. All columns (including numeric ones) are left-aligned, with the
 * same rule for headers and content.
 */
export const usageTable = {
  /** Outer layer: the table scrolls horizontally here in narrow windows */
  scroller: "w-full overflow-x-auto",
  table: "w-full border-collapse text-body tabular-nums",
  headRow: "h-9 border-b border-border text-caption text-fg-2",
  th: "whitespace-nowrap px-1.5 text-start font-medium first:ps-2 last:pe-2",
  row: "h-9 border-b border-border",
  rowInteractive:
    "h-9 cursor-pointer border-b border-border transition-colors hover:bg-subtle",
  td: "whitespace-nowrap px-1.5 first:ps-2 last:pe-2",
  mono: "font-mono text-caption",
  muted: "text-fg-3",
  empty: "py-10 text-center text-body text-fg-3",
  skeleton: "h-[240px] animate-pulse rounded-panel bg-subtle",
} as const;

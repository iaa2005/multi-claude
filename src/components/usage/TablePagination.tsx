import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { HoverTip } from "@/components/ui/hover-tip";
import { fmtInt, getLocaleFromLanguage } from "./format";

interface TablePaginationProps {
  /** Page number starting from 0 */
  page: number;
  totalPages: number;
  /** Total number of entries, shown on the left */
  total: number;
  onPageChange: (page: number) => void;
}

const NAV_BUTTON =
  "inline-flex h-7 w-7 items-center justify-center rounded-control text-fg-2 transition-colors hover:bg-subtle hover:text-fg-1 disabled:pointer-events-none disabled:opacity-45";

/** Pagination bar shared by the tables of the usage page: total, previous page, typeable page number, next page. */
export function TablePagination({
  page,
  totalPages,
  total,
  onPageChange,
}: TablePaginationProps) {
  const { t, i18n } = useTranslation();
  const locale = getLocaleFromLanguage(
    i18n.resolvedLanguage || i18n.language || "en",
  );
  const [pageDraft, setPageDraft] = useState<string | null>(null);

  // Discard uncommitted input when the page number changes from outside
  // (paging, filter reset)
  useEffect(() => {
    setPageDraft(null);
  }, [page]);

  const commitPageDraft = () => {
    if (pageDraft == null) return;
    const trimmed = pageDraft.trim();
    setPageDraft(null);
    if (!/^\d+$/.test(trimmed)) return;
    const parsed = Number(trimmed);
    if (parsed < 1 || parsed > totalPages) return;
    onPageChange(parsed - 1);
  };

  return (
    <div className="flex h-10 items-center gap-2 text-caption text-fg-3">
      <span className="tabular-nums">{t("usage.totalRecords", { total })}</span>
      <div className="flex-1" />
      <HoverTip content={t("usage.prevPage")}>
        <button
          type="button"
          className={NAV_BUTTON}
          aria-label={t("usage.prevPage")}
          disabled={page === 0}
          onClick={() => onPageChange(Math.max(0, page - 1))}
        >
          <ChevronLeft className="h-4 w-4" />
        </button>
      </HoverTip>
      <span className="flex items-center gap-1 tabular-nums text-fg-2">
        <input
          type="text"
          inputMode="numeric"
          aria-label={t("usage.pageInputPlaceholder")}
          className="h-6 w-9 rounded-[4px] border border-transparent bg-transparent text-center text-caption text-fg-1 transition-[border-color,box-shadow] hover:border-border-strong focus:border-ring focus:bg-surface focus:outline-none focus:ring-[3px] focus:ring-ring/20"
          value={pageDraft ?? String(page + 1)}
          onChange={(event) => setPageDraft(event.target.value)}
          onFocus={(event) => event.target.select()}
          onBlur={commitPageDraft}
          onKeyDown={(event) => {
            if (event.key === "Enter") commitPageDraft();
            if (event.key === "Escape") setPageDraft(null);
          }}
        />
        <span>/ {fmtInt(totalPages, locale)}</span>
      </span>
      <HoverTip content={t("usage.nextPage")}>
        <button
          type="button"
          className={NAV_BUTTON}
          aria-label={t("usage.nextPage")}
          disabled={page >= totalPages - 1}
          onClick={() => onPageChange(Math.min(totalPages - 1, page + 1))}
        >
          <ChevronRight className="h-4 w-4" />
        </button>
      </HoverTip>
    </div>
  );
}

export const TABLE_PAGE_SIZE = 20;

/**
 * Frontend pagination: for tables (providers, models, pricing) that get all
 * data at once and paginate on the client. When `resetKey` changes (time range
 * / filter changed) it goes back to the first page; auto refresh only replaces
 * data, not the key, so it stays on the current page, pulling the page number
 * back to the last page when there is less data.
 */
export function useClientPagination<T>(
  rows: readonly T[],
  resetKey: string = "",
  pageSize: number = TABLE_PAGE_SIZE,
) {
  const [page, setPage] = useState(0);
  const totalPages = Math.max(1, Math.ceil(rows.length / pageSize));

  useEffect(() => {
    setPage(0);
  }, [resetKey]);

  const currentPage = Math.min(page, totalPages - 1);
  const pageRows = rows.slice(
    currentPage * pageSize,
    (currentPage + 1) * pageSize,
  );

  return {
    page: currentPage,
    setPage,
    totalPages,
    total: rows.length,
    pageRows,
  };
}

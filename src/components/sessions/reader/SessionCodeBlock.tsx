import { memo, useCallback, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import { copyText } from "@/lib/clipboard";
import { toast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { highlightText } from "../utils";

/** Border and background shared by inline `code` and code blocks, so the two look consistent */
export const SESSION_CODE_SURFACE = "border border-border bg-subtle";

/** Inline code style (shared by Markdown body and plain-text prompts) */
export const SESSION_INLINE_CODE_CLASS = cn(
  SESSION_CODE_SURFACE,
  "rounded-[4px] px-1 py-px font-mono text-[0.92em] text-fg-1",
);

export interface SessionCodeBlockProps {
  /** Raw code (without fences) */
  code: string;
  /** Language tag on the fence; the label shows `text` when empty */
  language?: string;
  /** Search term: hits are highlighted with `<mark>` */
  searchQuery?: string;
  /** Custom copy behavior; when not passed, write to the clipboard and show a toast */
  onCopy?: (code: string) => void;
  className?: string;
}

/**
 * Code block of the session reading page: the top bar shows the language label
 * and copy button, and the body scrolls horizontally.
 * Used by Markdown rendering, fenced code in plain-text prompts and step
 * details.
 */
export const SessionCodeBlock = memo(function SessionCodeBlock({
  code,
  language,
  searchQuery,
  onCopy,
  className,
}: SessionCodeBlockProps) {
  const { t } = useTranslation();
  const label = language?.trim() || "text";

  const handleCopy = useCallback(async () => {
    if (onCopy) {
      onCopy(code);
      return;
    }
    try {
      await copyText(code);
      toast.success(
        t("sessionManager.codeCopied", { defaultValue: "已复制代码" }),
      );
    } catch {
      toast.error(t("common.error", { defaultValue: "复制失败" }));
    }
  }, [code, onCopy, t]);

  let body: ReactNode = code;
  if (searchQuery) body = highlightText(code, searchQuery);

  return (
    <div
      className={cn(
        "my-2 max-w-full overflow-hidden rounded-[8px]",
        SESSION_CODE_SURFACE,
        className,
      )}
    >
      <div className="flex h-[30px] items-center justify-between border-b border-border pe-1 ps-3">
        <span className="truncate font-mono text-caption text-fg-2">
          {label}
        </span>
        <button
          type="button"
          aria-label={t("sessionManager.copyCode", {
            defaultValue: "复制代码",
          })}
          onClick={() => void handleCopy()}
          className="h-6 shrink-0 rounded-control px-2 text-caption text-fg-2 transition-colors hover:bg-selected hover:text-fg-1 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {t("sessionManager.copyShort", { defaultValue: "复制" })}
        </button>
      </div>
      <div
        tabIndex={0}
        role="region"
        aria-label={t("sessionManager.codeRegion", {
          defaultValue: "{{lang}} 代码",
          lang: label,
        })}
        className="overflow-x-auto px-3 py-2 outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
      >
        <pre className="m-0 whitespace-pre font-mono text-caption text-fg-1">
          <code data-language={language || undefined}>{body}</code>
        </pre>
      </div>
    </div>
  );
});

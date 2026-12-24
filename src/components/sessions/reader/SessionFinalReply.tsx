import { memo, useCallback, useMemo, useState } from "react";
import { Copy } from "lucide-react";
import { useTranslation } from "react-i18next";

import { HoverTip } from "@/components/ui/hover-tip";
import { cn } from "@/lib/utils";
import { highlightText } from "../utils";
import { useReaderContext } from "./context";
import { useReaderT } from "./i18n";
import {
  COLLAPSE_THRESHOLD,
  COLLAPSED_LENGTH,
  CollapseToggle,
  rowIconButton,
} from "./SessionQuestion";
import { SessionImage, SessionImageGrid } from "./SessionImage";
import {
  createCollapsedMarkdownPreview,
  hasHighlightableMarkdownMatch,
  SessionMarkdown,
} from "./SessionMarkdown";
import { formatCost, formatTokens } from "./toolSummary";
import type { TurnFinal } from "./turns";

const SNIPPET_RADIUS = 60;

/** 60 characters before and after a hit in the raw text (fallback display when the hit is hidden somewhere invisible such as a link address) */
const rawSnippets = (text: string, query: string, limit = 3) => {
  const haystack = text.toLowerCase();
  const needle = query.trim().toLowerCase();
  const snippets: string[] = [];
  let at = haystack.indexOf(needle);
  while (at >= 0 && snippets.length < limit) {
    const start = Math.max(0, at - SNIPPET_RADIUS);
    const end = Math.min(text.length, at + needle.length + SNIPPET_RADIUS);
    snippets.push(
      `${start > 0 ? "…" : ""}${text.slice(start, end).replace(/\s+/g, " ")}${end < text.length ? "…" : ""}`,
    );
    at = haystack.indexOf(needle, end);
  }
  return snippets;
};

export interface SessionFinalReplyProps {
  final: TurnFinal;
  /** Find hit: long replies expand automatically (rule 11) */
  forceExpanded: boolean;
}

/**
 * Final reply: role line (glyph + Agent name + time + model), Markdown body
 * (visual focus, no background), folded to 1500 characters when over 3000,
 * copy.
 */
export const SessionFinalReply = memo(function SessionFinalReply({
  final,
  forceExpanded,
}: SessionFinalReplyProps) {
  const { t } = useTranslation();
  const rt = useReaderT();
  const { style, projectDir, searchQuery, onCopy } = useReaderContext();
  const [expanded, setExpanded] = useState(false);
  const text = final.text;
  const long = text.length > COLLAPSE_THRESHOLD;
  const open = expanded || forceExpanded;
  const shown =
    long && !open
      ? createCollapsedMarkdownPreview(text, COLLAPSED_LENGTH)
      : text;

  const hiddenMatches = useMemo(() => {
    const query = searchQuery?.trim();
    if (!query || !text.toLowerCase().includes(query.toLowerCase())) return [];
    if (hasHighlightableMarkdownMatch(text, query, projectDir)) return [];
    return rawSnippets(text, query);
  }, [projectDir, searchQuery, text]);

  const renderLocalImage = useCallback(
    (path: string, alt: string) => (
      <SessionImage
        image={{
          source: { kind: "local_file", path },
          mediaType: "",
          size: 0,
          alt,
        }}
        alt={alt || path}
        variant="result"
        className="my-1"
      />
    ),
    [],
  );

  const cost = style.showStepCost ? final.cost : undefined;

  return (
    <div className="group/final relative min-w-0 px-1.5 py-1">
      {/* Agent name, time and model are already shown on the line beside the avatar; only the hover copy stays here */}
      <div className="absolute end-0 top-0">
        <HoverTip
          content={t("sessionManager.copyShort", { defaultValue: "复制" })}
        >
          <button
            type="button"
            aria-label={t("sessionManager.copyReply", {
              defaultValue: "复制这条回复",
            })}
            onClick={() =>
              onCopy(
                text,
                t("sessionManager.messageCopied", {
                  defaultValue: "已复制这条消息",
                }),
              )
            }
            className={cn(rowIconButton, "group-hover/final:opacity-100")}
          >
            <Copy aria-hidden className="h-3.5 w-3.5" strokeWidth={1.5} />
          </button>
        </HoverTip>
      </div>
      <div className="pe-7">
        {text && (
          <SessionMarkdown
            content={shown}
            searchQuery={searchQuery}
            projectDir={projectDir}
            renderLocalImage={renderLocalImage}
          />
        )}
        {long && !forceExpanded && (
          <CollapseToggle
            expanded={expanded}
            total={text.length}
            onToggle={() => setExpanded((value) => !value)}
          />
        )}
        <SessionImageGrid
          images={final.images}
          variant="result"
          className="mt-2"
        />
        {cost && (cost.tokens !== undefined || cost.costUsd !== undefined) && (
          <div className="mt-1.5 text-caption tabular-nums text-fg-3">
            {cost.tokens !== undefined &&
              rt("summaryTokens", { tokens: formatTokens(cost.tokens) })}
            {cost.tokens !== undefined && cost.costUsd !== undefined && " · "}
            {cost.costUsd !== undefined && formatCost(cost.costUsd)}
          </div>
        )}
        {hiddenMatches.length > 0 && searchQuery && (
          <div className="mt-2 rounded-[8px] border border-border px-3 py-2 text-caption text-fg-2">
            <div className="mb-1 font-medium text-fg-3">{rt("rawMatch")}</div>
            {hiddenMatches.map((snippet, index) => (
              <p
                key={index}
                className="m-0 break-words font-mono [overflow-wrap:anywhere]"
              >
                {highlightText(snippet, searchQuery.trim())}
              </p>
            ))}
          </div>
        )}
      </div>
    </div>
  );
});

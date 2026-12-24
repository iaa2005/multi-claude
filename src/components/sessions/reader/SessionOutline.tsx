import { memo, useEffect, useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";

import { cn } from "@/lib/utils";
import { formatMessageTime } from "../utils";
import { useReaderT } from "./i18n";
import { SessionAgentAvatar } from "./SessionAgentAvatar";
import { isFailureStep } from "./toolSummary";
import type { SessionTurn } from "./turns";

/** Maximum characters shown per outline entry: more is only truncated to two lines anyway, so there is no need to pass the whole segment to the DOM */
const SNIPPET_CHARS = 160;

/** Strip Markdown markers, keeping only readable text as the outline summary */
const toSnippet = (text: string) =>
  text
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/!\[[^\]]*\]\([^)]*\)/g, " ")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    // Only strip Markdown markers; _ and - often appear in identifiers
    // (tokio_util, foo-bar), so keep them
    .replace(/[#>*`~|]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, SNIPPET_CHARS);

interface OutlineEntry {
  turn: SessionTurn;
  question?: string;
  reply?: string;
  steps: number;
  failed: boolean;
}

export interface SessionOutlineProps {
  turns: SessionTurn[];
  /** The turn the body is currently on (index into turns), highlighted and scrolled into view */
  activeTurn: number;
  onJumpQuestion: (turn: SessionTurn) => void;
  onJumpReply: (turn: SessionTurn) => void;
}

/**
 * Conversation outline on the right: each turn is split into two entries, "你"
 * (You) and the Agent, with people on the right and the Agent on the left as in
 * the body, so who said what is clear at a glance; clicking one jumps to the
 * matching place in the body, and scrolling the body highlights the current
 * turn along the way.
 */
export const SessionOutline = memo(function SessionOutline({
  turns,
  activeTurn,
  onJumpQuestion,
  onJumpReply,
}: SessionOutlineProps) {
  const { t } = useTranslation();
  const rt = useReaderT();
  const listRef = useRef<HTMLOListElement>(null);

  const entries = useMemo<OutlineEntry[]>(
    () =>
      turns
        // Turns with only events (model switch, compaction, etc.), with no
        // question and no Agent output, don't enter the outline
        .filter(
          (turn) =>
            turn.question ||
            turn.final ||
            turn.steps.length > 0 ||
            turn.aborted,
        )
        .map((turn) => ({
          turn,
          question: turn.question ? toSnippet(turn.question.text) : undefined,
          reply: turn.final ? toSnippet(turn.final.text) : undefined,
          steps: turn.steps.length,
          failed: turn.aborted || turn.steps.some(isFailureStep),
        })),
    [turns],
  );

  // When the body scrolls to another turn, scroll the matching outline entry
  // into view; only scroll the outline itself, without moving outer containers
  useEffect(() => {
    const list = listRef.current;
    const item = list?.querySelector<HTMLElement>(
      `[data-outline-turn="${activeTurn}"]`,
    );
    if (!list || !item) return;
    const top = item.offsetTop - list.offsetTop;
    const bottom = top + item.offsetHeight;
    if (top < list.scrollTop) {
      list.scrollTop = top;
    } else if (bottom > list.scrollTop + list.clientHeight) {
      list.scrollTop = bottom - list.clientHeight;
    }
  }, [activeTurn]);

  return (
    <nav
      aria-label={rt("outlineTitle")}
      className="flex min-h-0 w-[260px] shrink-0 flex-col border-s border-border max-lg:hidden"
    >
      <div className="flex h-9 shrink-0 items-center px-4 text-caption font-semibold text-fg-2">
        {rt("outlineTitle")}
        <span className="ms-1.5 font-normal tabular-nums text-fg-3">
          {entries.length}
        </span>
      </div>
      <ol
        ref={listRef}
        className="m-0 min-h-0 flex-1 list-none overflow-y-auto scroll-stable overscroll-contain px-2 pb-4"
      >
        {entries.map((entry) => {
          const active = entry.turn.index === activeTurn;
          return (
            <li
              key={entry.turn.key}
              data-outline-turn={entry.turn.index}
              className={cn(
                "relative mb-1 flex flex-col gap-1 rounded-panel px-1.5 py-1.5 transition-colors",
                active && "bg-subtle",
              )}
            >
              {active && (
                <span
                  aria-hidden
                  className="absolute inset-y-2 start-0 w-[2px] rounded-full bg-[var(--reader-accent)]"
                />
              )}

              {entry.question !== undefined && (
                <button
                  type="button"
                  onClick={() => onJumpQuestion(entry.turn)}
                  aria-current={active ? "true" : undefined}
                  className="group/outline flex min-w-0 flex-col items-end gap-0.5 self-end rounded-control text-end focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <span className="text-[11px] tabular-nums text-fg-3">
                    {t("sessionManager.you", { defaultValue: "你" })}
                    {entry.turn.question?.ts
                      ? ` · ${formatMessageTime(entry.turn.question.ts)}`
                      : ""}
                  </span>
                  {/* Human input: a small bubble on the right, same color as the questions in the body */}
                  <span
                    className="line-clamp-2 max-w-[200px] break-words rounded-[10px] rounded-se-[3px] px-2 py-1 text-start text-caption text-fg-1 transition-[filter] group-hover/outline:brightness-110"
                    style={{
                      background:
                        "color-mix(in srgb, var(--reader-accent) 14%, var(--bg-subtle))",
                    }}
                  >
                    {entry.question || rt("outlineEmptyQuestion")}
                  </span>
                </button>
              )}

              <button
                type="button"
                onClick={() => onJumpReply(entry.turn)}
                className="group/outline flex min-w-0 items-start gap-1.5 rounded-control text-start focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                {/* AI output: on the left, with the Agent avatar, no background on the body */}
                <span className="mt-0.5 origin-top-left scale-[0.72]">
                  <SessionAgentAvatar />
                </span>
                <span className="-ms-1.5 flex min-w-0 flex-1 flex-col gap-0.5">
                  <span className="flex items-center gap-1 text-[11px] tabular-nums text-fg-3">
                    {entry.steps > 0 &&
                      rt("outlineSteps", { count: entry.steps })}
                    {entry.failed && (
                      <span
                        aria-label={rt("outlineFailed")}
                        className="h-1.5 w-1.5 rounded-full bg-danger"
                      />
                    )}
                  </span>
                  <span
                    className={cn(
                      "line-clamp-2 break-words text-caption transition-colors group-hover/outline:text-fg-1",
                      entry.reply ? "text-fg-2" : "italic text-fg-3",
                    )}
                  >
                    {entry.reply ||
                      (entry.turn.aborted
                        ? rt("outlineAborted")
                        : rt("outlineNoReply"))}
                  </span>
                </span>
              </button>
            </li>
          );
        })}
      </ol>
    </nav>
  );
});

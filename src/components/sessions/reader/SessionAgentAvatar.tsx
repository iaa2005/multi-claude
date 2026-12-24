import { memo } from "react";

import type { SessionMessage } from "@/types";

import { AppGlyph } from "@/components/shell/AppGlyph";
import { formatMessageTime, isSessionAppId } from "../utils";
import { useReaderContext } from "./context";
import type { SessionTurn } from "./turns";

/**
 * Agent avatar on the left: shown once to the left of the first line of each
 * round of Agent output.
 * Known sources use the app icon; the rest fall back to the glyph in the style
 * or the first character of the Agent name.
 */
export const SessionAgentAvatar = memo(function SessionAgentAvatar() {
  const { providerId, style, appName } = useReaderContext();
  const known = providerId && isSessionAppId(providerId) ? providerId : null;
  const fallback = style.assistantGlyph || appName.trim().charAt(0) || "·";

  return (
    <span
      aria-hidden
      className="inline-flex h-7 w-7 shrink-0 select-none items-center justify-center rounded-full border border-border bg-surface"
    >
      {known ? (
        <AppGlyph app={known} size={16} badgeClassName="bg-surface" />
      ) : (
        <span className="font-mono text-caption font-semibold leading-none text-[var(--reader-accent)]">
          {fallback}
        </span>
      )}
    </span>
  );
});

/** Start time of this round of Agent output: the message time of the first step, or the final reply time when there are no steps */
export const agentTurnTs = (
  turn: SessionTurn | undefined,
  messages: SessionMessage[],
): number | undefined => {
  if (!turn) return undefined;
  for (const step of turn.steps) {
    const index = "messageIndex" in step ? step.messageIndex : undefined;
    const ts = index !== undefined ? messages[index]?.ts : undefined;
    if (ts) return ts;
  }
  return turn.final?.ts;
};

/** The line right of the avatar: Agent name · time · model, the same height as the avatar */
export const SessionAgentHeader = memo(function SessionAgentHeader({
  ts,
  model,
}: {
  ts?: number;
  model?: string;
}) {
  const { appName } = useReaderContext();
  return (
    <div className="flex h-7 min-w-0 items-center gap-1.5 px-1.5 text-caption">
      <span className="shrink-0 font-semibold text-fg-1">{appName}</span>
      {ts ? (
        <time
          dateTime={new Date(ts).toISOString()}
          title={new Date(ts).toLocaleString()}
          className="shrink-0 tabular-nums text-fg-3"
        >
          {formatMessageTime(ts)}
        </time>
      ) : null}
      {model && (
        <span className="min-w-0 truncate font-mono text-fg-3">· {model}</span>
      )}
    </div>
  );
});

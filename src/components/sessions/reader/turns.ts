import type {
  EventBlock,
  ImageRef,
  SessionBlock,
  SessionMessage,
  ThinkingBlock,
  ToolCallBlock,
  ToolResultBlock,
  ToolStatus,
  TurnIndex,
} from "@/types";
import { countMatches } from "../utils";
import { AGENT_READER_STYLES, type AgentReaderStyle } from "./agentStyles";
import {
  isFailureStep,
  mergeSteps,
  summarizeTurn,
  type TurnSummary,
} from "./toolSummary";

/**
 * Turn structure of the session reader page and the virtual list row model.
 *
 * Pure functions: SessionMessage[] → SessionTurn[] (question → execution
 * process steps → final reply) → ReaderRow[] (handed to useVirtualizer). All
 * collapse rules are expressed here; the components only render by rows.
 */

// ─── turn structure
// ────────────────────────────────────────────────────────────

/** tokens / cost of OpenCode step-finish, merged into the meta of the last step of that segment (or the final reply) */
export interface StepCost {
  tokens?: number;
  costUsd?: number;
  reason?: string;
}

interface StepBase {
  /** Stable key: used for expansion state, search hits and virtual list row keys */
  id: string;
  cost?: StepCost;
}

export interface ToolStep extends StepBase {
  kind: "tool";
  /** The message containing the call; for orphan results, the message containing the result */
  messageIndex: number;
  /** Absent means an unpaired result (Grok Build and the like), shown as a generic "工具输出" (Tool output) */
  call?: ToolCallBlock;
  result?: ToolResultBlock;
  resultMessageIndex?: number;
  /** Take the result status when there is a result; pending without one (calls recovered from legacy content are unknown) */
  status: ToolStatus;
}

export interface ThinkingStep extends StepBase {
  kind: "thinking";
  messageIndex: number;
  block: ThinkingBlock;
}

/** In-process assistant explanation (Text before the final reply) */
export interface NoteStep extends StepBase {
  kind: "note";
  messageIndex: number;
  text: string;
}

/** In-process images (Codex ImageView, etc.) */
export interface ImageStep extends StepBase {
  kind: "image";
  messageIndex: number;
  image: ImageRef;
}

/** Events sandwiched in the middle of the execution process (subagent messages, Gemini info…) */
export interface EventStep extends StepBase {
  kind: "event";
  messageIndex: number;
  block: EventBlock;
  /** Body text following an event in the same system message (Codex agent_message) */
  body?: string;
}

/** Steps merged by the style config: Codex Explored, Claude "Called X N times" */
export interface MergedStep extends StepBase {
  kind: "merged";
  mergeKind: "explored" | "mcp";
  server?: string;
  children: ToolStep[];
  status: ToolStatus;
}

export type TimelineStep =
  | ToolStep
  | ThinkingStep
  | NoteStep
  | ImageStep
  | EventStep
  | MergedStep;

export interface TurnEvent {
  id: string;
  messageIndex: number;
  block: EventBlock;
  body?: string;
}

export interface TurnQuestion {
  messageIndex: number;
  text: string;
  images: ImageRef[];
  ts?: number;
}

export interface TurnFinal {
  messageIndex: number;
  text: string;
  images: ImageRef[];
  ts?: number;
  model?: string;
  cost?: StepCost;
}

export interface SessionTurn {
  /** turnId (when the same turnId appears again, add a `#n` suffix to keep it unique) */
  key: string;
  /** Index in the turns array */
  index: number;
  firstMessageIndex: number;
  lastMessageIndex: number;
  question?: TurnQuestion;
  /** Events before the question (model switch, compaction, slash command…) */
  leadingEvents: TurnEvent[];
  /** Execution process (already merged by style) */
  steps: TimelineStep[];
  final?: TurnFinal;
  /** Events after the final reply (interruption, Hook error, PR link…) */
  trailingEvents: TurnEvent[];
  /** Indices of injected messages (hidden by default, decision D10) */
  injected: number[];
  /** Cost of all step-finish entries of the turn (including segments that didn't land on any step) */
  stepCosts: StepCost[];
  aborted: boolean;
  ts?: number;
  endTs?: number;
}

export interface BuildTurnsOptions {
  /** Determines the merge rules; defaults to generic (no merging) */
  style?: AgentReaderStyle;
}

/** Prefix of call ids recovered from content by the old backend: such calls have no result pairing, and their status is recorded as unknown */
export const LEGACY_CALL_PREFIX = "legacy:";

const LEGACY_TOOL_LINE = /^\[Tool(?::\s*([^\]]+))?\](?:\s+(.*))?$/;

const hasText = (block: SessionBlock) =>
  block.type === "text" && block.text.trim().length > 0;

/**
 * Effective blocks of a message: use blocks when present; for the old backend
 * (blocks missing) recover from content: the whole tool role is treated as
 * unpaired output, and `[Tool: X] title` lines of the assistant are treated as
 * calls.
 */
export const effectiveBlocks = (
  message: SessionMessage,
  messageIndex: number,
): SessionBlock[] => {
  if (message.blocks && message.blocks.length > 0) return message.blocks;
  const content = message.content ?? "";
  if (!content.trim()) return [];
  if (message.role === "tool") {
    return [
      {
        type: "tool_result",
        callId: "",
        status: "unknown",
        preview: content,
        totalLen: content.length,
        lineCount: content.split("\n").length,
        truncated: false,
      },
    ];
  }
  if (message.role !== "assistant") return [{ type: "text", text: content }];

  const blocks: SessionBlock[] = [];
  let pending: string[] = [];
  const flush = () => {
    const text = pending.join("\n").trim();
    if (text) blocks.push({ type: "text", text });
    pending = [];
  };
  content.split(/\r?\n/).forEach((line) => {
    const match = LEGACY_TOOL_LINE.exec(line.trim());
    if (!match) {
      pending.push(line);
      return;
    }
    flush();
    const rawName = match[1]?.trim() || "Tool";
    blocks.push({
      type: "tool_call",
      id: `${LEGACY_CALL_PREFIX}${messageIndex}:${blocks.length}`,
      rawName,
      kind: "other",
      title: match[2]?.trim() || rawName,
      inputPreview: "",
      inputTotalLen: 0,
    });
  });
  flush();
  return blocks;
};

/**
 * Plain text of a message: concatenate Text blocks when there are blocks (the
 * backend no longer sends a content projection), and use content for the old
 * backend without blocks. A Text with full holds only the preview; the full
 * text is fetched on demand.
 */
export const messageText = (message: SessionMessage): string =>
  message.blocks && message.blocks.length > 0
    ? message.blocks
        .flatMap((block) => (block.type === "text" ? [block.text] : []))
        .join("\n\n")
    : (message.content ?? "");

/** Real user question: a non-injected user message with non-empty text or images */
const isQuestionMessage = (message: SessionMessage, index: number) =>
  message.role === "user" &&
  !message.injected &&
  effectiveBlocks(message, index).some(
    (block) => hasText(block) || block.type === "image",
  );

/** Group consecutive messages by turnId; for old data without turnId, increment by question */
const groupMessages = (messages: SessionMessage[]) => {
  const groups: { key: string; start: number; end: number }[] = [];
  const seen = new Map<string, number>();
  let autoTurn = 0;
  let lastId: string | undefined;
  messages.forEach((message, index) => {
    let id = message.turnId;
    if (!id) {
      if (isQuestionMessage(message, index)) autoTurn += 1;
      id = `auto-${autoTurn}`;
    }
    const last = groups[groups.length - 1];
    if (last && lastId === id) {
      last.end = index;
      return;
    }
    lastId = id;
    const times = seen.get(id) ?? 0;
    seen.set(id, times + 1);
    groups.push({
      key: times === 0 ? id : `${id}#${times}`,
      start: index,
      end: index,
    });
  });
  return groups;
};

const joinTexts = (blocks: SessionBlock[]) =>
  blocks
    .filter(hasText)
    .map((block) => (block as { text: string }).text)
    .join("\n\n");

/**
 * Final reply: the Text blocks after the last tool_call of the turn, in the
 * last assistant message of the turn that contains non-empty Text. If the last
 * tool_call comes after those Texts → the turn has no final reply. Returns
 * [message index, start block index].
 */
const locateFinal = (
  messages: SessionMessage[],
  blocksOf: (index: number) => SessionBlock[],
  start: number,
  end: number,
): [number, number] | undefined => {
  let lastCall: [number, number] = [-1, -1];
  for (let i = start; i <= end; i += 1) {
    if (messages[i].injected) continue;
    blocksOf(i).forEach((block, j) => {
      if (block.type === "tool_call") lastCall = [i, j];
    });
  }
  for (let i = end; i >= start; i -= 1) {
    const message = messages[i];
    if (message.role !== "assistant" || message.injected) continue;
    if (i < lastCall[0]) return undefined;
    const from = i === lastCall[0] ? lastCall[1] + 1 : 0;
    if (blocksOf(i).slice(from).some(hasText)) return [i, from];
  }
  return undefined;
};

const buildTurn = (
  messages: SessionMessage[],
  group: { key: string; start: number; end: number },
  turnIndex: number,
  style: AgentReaderStyle,
): SessionTurn => {
  const { key, start, end } = group;
  const blockCache = new Map<number, SessionBlock[]>();
  const blocksOf = (index: number) => {
    let blocks = blockCache.get(index);
    if (!blocks) {
      blocks = effectiveBlocks(messages[index], index);
      blockCache.set(index, blocks);
    }
    return blocks;
  };

  let questionIndex = -1;
  for (let i = start; i <= end; i += 1) {
    if (isQuestionMessage(messages[i], i)) {
      questionIndex = i;
      break;
    }
  }
  const finalAt = locateFinal(messages, blocksOf, start, end);

  const turn: SessionTurn = {
    key,
    index: turnIndex,
    firstMessageIndex: start,
    lastMessageIndex: end,
    leadingEvents: [],
    steps: [],
    trailingEvents: [],
    injected: [],
    stepCosts: [],
    aborted: false,
  };

  const steps: TimelineStep[] = [];
  const callSteps = new Map<string, ToolStep>();
  // All call ids of the turn: Claude Code occasionally writes the result first
  // and the call record afterwards (when async subagents start); such "early"
  // results are held until the call appears and then paired, rather than
  // treated as orphan output
  const laterCalls = new Set<string>();
  for (let i = start; i <= end; i += 1) {
    if (messages[i].injected) continue;
    blocksOf(i).forEach((block) => {
      if (block.type === "tool_call" && block.id) laterCalls.add(block.id);
    });
  }
  const earlyResults = new Map<
    string,
    { block: ToolResultBlock; messageIndex: number }
  >();
  let finalCost: StepCost | undefined;
  let segmentStart = 0;
  const finalImages: ImageRef[] = [];
  const finalTexts: SessionBlock[] = [];

  for (let i = start; i <= end; i += 1) {
    const message = messages[i];
    if (message.ts !== undefined) {
      turn.ts ??= message.ts;
      turn.endTs = message.ts;
    }
    if (message.injected) {
      turn.injected.push(i);
      continue;
    }
    let lastEventInMessage: EventStep | undefined;
    blocksOf(i).forEach((block, j) => {
      const id = `${key}:${i}:${j}`;
      const inFinal =
        finalAt !== undefined && i === finalAt[0] && j >= finalAt[1];
      switch (block.type) {
        case "text": {
          if (inFinal) {
            finalTexts.push(block);
            return;
          }
          if (i === questionIndex || !block.text.trim()) return;
          // Body text following an event in a system message is merged into
          // that event
          if (message.role === "system" && lastEventInMessage) {
            lastEventInMessage.body = block.text;
            return;
          }
          steps.push({ kind: "note", id, messageIndex: i, text: block.text });
          return;
        }
        case "image": {
          if (i === questionIndex) return;
          if (inFinal) {
            finalImages.push(block.image);
            return;
          }
          steps.push({
            kind: "image",
            id,
            messageIndex: i,
            image: block.image,
          });
          return;
        }
        case "thinking": {
          if (!block.text && !block.summary && !block.redacted) return;
          steps.push({ kind: "thinking", id, messageIndex: i, block });
          return;
        }
        case "tool_call": {
          const step: ToolStep = {
            kind: "tool",
            id,
            messageIndex: i,
            call: block,
            status: block.id.startsWith(LEGACY_CALL_PREFIX)
              ? "unknown"
              : "pending",
          };
          if (block.id && !callSteps.has(block.id)) {
            callSteps.set(block.id, step);
            const early = earlyResults.get(block.id);
            if (early) {
              earlyResults.delete(block.id);
              step.result = early.block;
              step.resultMessageIndex = early.messageIndex;
              step.status = early.block.status;
            }
          }
          steps.push(step);
          return;
        }
        case "tool_result": {
          const owner = block.callId ? callSteps.get(block.callId) : undefined;
          if (owner && !owner.result) {
            owner.result = block;
            owner.resultMessageIndex = i;
            owner.status = block.status;
            return;
          }
          if (
            !owner &&
            laterCalls.has(block.callId) &&
            !earlyResults.has(block.callId)
          ) {
            earlyResults.set(block.callId, { block, messageIndex: i });
            return;
          }
          steps.push({
            kind: "tool",
            id,
            messageIndex: i,
            result: block,
            resultMessageIndex: i,
            status: block.status,
          });
          return;
        }
        case "event": {
          if (block.kind === "aborted") turn.aborted = true;
          const beforeQuestion =
            questionIndex >= 0
              ? i <= questionIndex
              : !steps.some((step) => step.kind !== "event");
          if (beforeQuestion) {
            turn.leadingEvents.push({ id, messageIndex: i, block });
            return;
          }
          lastEventInMessage = { kind: "event", id, messageIndex: i, block };
          steps.push(lastEventInMessage);
          return;
        }
        case "step": {
          if (block.phase === "start") {
            segmentStart = steps.length;
            return;
          }
          const cost: StepCost = {
            tokens: block.tokens,
            costUsd: block.costUsd,
            reason: block.reason,
          };
          turn.stepCosts.push(cost);
          if (steps.length > segmentStart) {
            steps[steps.length - 1].cost = cost;
          } else {
            finalCost = cost;
          }
          segmentStart = steps.length;
          return;
        }
      }
    });
  }

  // No other steps after the event → it doesn't count as an in-process event;
  // move it after the final reply
  let lastWorkStep = -1;
  steps.forEach((step, index) => {
    if (step.kind !== "event") lastWorkStep = index;
  });
  const trailing = steps.splice(lastWorkStep + 1) as EventStep[];
  turn.trailingEvents = trailing.map(({ id, messageIndex, block, body }) => ({
    id,
    messageIndex,
    block,
    body,
  }));

  if (questionIndex >= 0) {
    const question = messages[questionIndex];
    const blocks = blocksOf(questionIndex);
    turn.question = {
      messageIndex: questionIndex,
      text: joinTexts(blocks),
      images: blocks.flatMap((block) =>
        block.type === "image" ? [block.image] : [],
      ),
      ts: question.ts,
    };
  }
  if (finalAt) {
    const message = messages[finalAt[0]];
    turn.final = {
      messageIndex: finalAt[0],
      text: joinTexts(finalTexts),
      images: finalImages,
      ts: message.ts,
      model: message.meta?.model,
      cost: finalCost,
    };
  }
  turn.steps = mergeSteps(steps, style);
  return turn;
};

/**
 * SessionMessage[] → SessionTurn[]. Grouped by turnId (backend: Codex native
 * turn_id, otherwise `t{n}` incremented by real user questions); for old data
 * without turnId, increment by question itself. Pairing is done by callId
 * within the turn: no result → pending; a result with no call → a generic
 * "工具输出" (Tool output) step.
 */
export const buildTurns = (
  messages: SessionMessage[],
  options: BuildTurnsOptions = {},
): SessionTurn[] => {
  const style = options.style ?? AGENT_READER_STYLES.generic;
  return groupMessages(messages).map((group, index) =>
    buildTurn(messages, group, index, style),
  );
};

// ─── TOC ──────────────────────────────────────────────────────────────────

const QUESTION_PREVIEW_CHARS = 80;

const previewText = (text: string) => {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length > QUESTION_PREVIEW_CHARS
    ? `${flat.slice(0, QUESTION_PREVIEW_CHARS)}…`
    : flat;
};

/**
 * Turn index computed on the frontend (used when the old backend / one-off
 * get_session_messages has no Header). Same as the backend: only includes turns
 * with a real user question or slash command, excluding pure injection turns.
 */
export const buildTurnIndex = (turns: SessionTurn[]): TurnIndex[] =>
  turns.flatMap((turn) => {
    const slash = turn.leadingEvents.find(
      (event) => event.block.kind === "slash_command",
    );
    if (!turn.question && !slash) return [];
    const summary = summarizeTurn(turn);
    return [
      {
        turnId: turn.key,
        firstMessageIndex: turn.firstMessageIndex,
        lastMessageIndex: turn.lastMessageIndex,
        questionPreview: previewText(
          turn.question?.text || slash?.block.text || "",
        ),
        ts: turn.question?.ts ?? turn.ts,
        stepCount: summary.stepCount,
        errorCount: summary.errorCount,
        hasFinalReply: Boolean(turn.final),
        aborted: turn.aborted,
      },
    ];
  });

// ─── Search ─────────────────────────────────────────────────────────────────

export interface SearchMatch {
  /** Index in turns */
  turn: number;
  target: "question" | "step" | "final" | "event";
  /** When target = step it is the id of the hit (sub)step; for event it is the event id */
  targetId?: string;
  count: number;
}

export interface SearchHits {
  query: string;
  total: number;
  /** Document order */
  matches: SearchMatch[];
  /** Turns whose hit is in the execution process and need the timeline expanded */
  turnKeys: Set<string>;
  /** Steps that need expanding (including the merged step itself and the hit sub-steps) */
  stepIds: Set<string>;
  /** Turns whose hit is in the question / final reply (long content must auto-expand when collapsed, rule 11) */
  questionKeys: Set<string>;
  finalKeys: Set<string>;
}

/** The searchable text of a step: title, detail, argument preview, output preview, thinking, explanation, event */
export const stepSearchText = (step: TimelineStep): string => {
  switch (step.kind) {
    case "tool":
      return [
        step.call?.title,
        step.call?.detail,
        step.call?.inputPreview,
        step.result?.preview,
      ]
        .filter(Boolean)
        .join("\n");
    case "thinking":
      return [step.block.summary, step.block.text].filter(Boolean).join("\n");
    case "note":
      return step.text;
    case "event":
      return [step.block.text, step.body].filter(Boolean).join("\n");
    default:
      return "";
  }
};

/** Search on the turn structure; an empty query returns null. Injected content doesn't take part (invisible by default) */
export const findSearchHits = (
  turns: SessionTurn[],
  query: string,
): SearchHits | null => {
  if (!query.trim()) return null;
  const hits: SearchHits = {
    query,
    total: 0,
    matches: [],
    turnKeys: new Set(),
    stepIds: new Set(),
    questionKeys: new Set(),
    finalKeys: new Set(),
  };
  const add = (match: SearchMatch) => {
    hits.total += match.count;
    hits.matches.push(match);
  };
  const eventText = (event: TurnEvent) =>
    [event.block.text, event.body].filter(Boolean).join("\n");

  turns.forEach((turn) => {
    turn.leadingEvents.forEach((event) => {
      const count = countMatches(eventText(event), query);
      if (count) {
        add({ turn: turn.index, target: "event", targetId: event.id, count });
      }
    });
    const questionCount = countMatches(turn.question?.text ?? "", query);
    if (questionCount) {
      hits.questionKeys.add(turn.key);
      add({ turn: turn.index, target: "question", count: questionCount });
    }
    const visitStep = (step: TimelineStep, parent?: MergedStep) => {
      if (step.kind === "merged") {
        step.children.forEach((child) => visitStep(child, step));
        return;
      }
      const count = countMatches(stepSearchText(step), query);
      if (!count) return;
      hits.turnKeys.add(turn.key);
      hits.stepIds.add(step.id);
      if (parent) hits.stepIds.add(parent.id);
      add({ turn: turn.index, target: "step", targetId: step.id, count });
    };
    turn.steps.forEach((step) => visitStep(step));
    const finalCount = countMatches(turn.final?.text ?? "", query);
    if (finalCount) {
      hits.finalKeys.add(turn.key);
      add({ turn: turn.index, target: "final", count: finalCount });
    }
    turn.trailingEvents.forEach((event) => {
      const count = countMatches(eventText(event), query);
      if (count) {
        add({ turn: turn.index, target: "event", targetId: event.id, count });
      }
    });
  });
  return hits;
};

// ─── Row model ───────────────────────────────────────────────────────────────

/** Maximum number of failed steps always shown in the collapsed state (rule 2) */
export const MAX_PINNED_FAILURES = 5;
/** Output preview line count when a failed step is auto-expanded (rule 2) */
export const FAILURE_PREVIEW_LINES = 6;
/** Output preview line count when a step is expanded (rule 6) */
export const STEP_PREVIEW_LINES = 12;

export type ReaderFilter = "all" | "conversation" | "changes";

export type ReaderRow =
  | {
      kind: "question";
      key: string;
      turn: number;
      messageIndex: number;
      /** Find hit: long questions expand automatically */
      forceExpanded: boolean;
    }
  | {
      kind: "timeline";
      key: string;
      turn: number;
      summary: TurnSummary;
      expanded: boolean;
      /** Number of failed steps not listed in the collapsed state beyond MAX_PINNED_FAILURES */
      hiddenFailures: number;
    }
  | {
      kind: "step";
      key: string;
      turn: number;
      step: TimelineStep;
      /** 0 = top level; 1 = sub-step of a merged step */
      depth: 0 | 1;
      /** Whether the details are expanded */
      expanded: boolean;
      /** Number of output preview lines (6 when auto-expanded on failure, otherwise 12) */
      previewLines: number;
      /** Always shown in the collapsed state because it failed */
      pinned: boolean;
    }
  | {
      kind: "final";
      key: string;
      turn: number;
      messageIndex: number;
      forceExpanded: boolean;
    }
  | {
      kind: "event";
      key: string;
      turn: number;
      /** TurnEvent.id, used to locate find hits */
      eventId: string;
      messageIndex: number;
      block: EventBlock;
      body?: string;
    }
  | { kind: "injected"; key: string; turn: number; messageIndex: number }
  | { kind: "turn_divider"; key: string; turn: number };

export interface FlattenOptions {
  /** "只看对话" (Conversation only) "只看改动" (Changes only) */
  filter?: ReaderFilter;
  /** "展开全部过程" (Expand all processes) (UI preference sessionReader.expandTimelines) */
  expandAll?: boolean;
  /** Turns the user manually toggled: true expanded / false collapsed, overriding the automatic rules */
  turnOverrides?: ReadonlyMap<string, boolean>;
  /** Steps the user manually toggled (including merged steps) */
  stepOverrides?: ReadonlyMap<string, boolean>;
  search?: SearchHits | null;
  /** "显示注入的上下文" (Show injected context) (decision D10, off by default) */
  showInjected?: boolean;
}

/** Change-type steps: edit / write or calls with a diff */
export const isChangeStep = (step: TimelineStep): step is ToolStep =>
  step.kind === "tool" &&
  (step.call?.kind === "edit" ||
    step.call?.kind === "write" ||
    Boolean(step.call?.diff));

/**
 * Whether a turn's execution process is expanded (rules 3, 4): manual toggling
 * takes precedence; otherwise it auto-expands on "展开全部" (Expand all),
 * interruption, no final reply, or a find hit inside a step; the last turn gets
 * no special treatment (decision D5).
 */
export const isTimelineExpanded = (
  turn: SessionTurn,
  options: FlattenOptions = {},
): boolean =>
  options.turnOverrides?.get(turn.key) ??
  (Boolean(options.expandAll) ||
    turn.aborted ||
    !turn.final ||
    Boolean(options.search?.turnKeys.has(turn.key)));

const stepRows = (
  turn: SessionTurn,
  step: TimelineStep,
  options: FlattenOptions,
  depth: 0 | 1,
  pinned: boolean,
): ReaderRow[] => {
  const override = options.stepOverrides?.get(step.id);
  const failure = isFailureStep(step);
  const searchHit = Boolean(options.search?.stepIds.has(step.id));
  const expanded = override ?? (failure || searchHit);
  const basePreviewLines =
    failure && override === undefined
      ? FAILURE_PREVIEW_LINES
      : STEP_PREVIEW_LINES;
  const rows: ReaderRow[] = [
    {
      kind: "step",
      key: `${turn.key}:step:${step.id}`,
      turn: turn.index,
      step,
      depth,
      expanded,
      // Find hits beyond the default visible lines (such as failed steps
      // showing only 6 lines): expand the whole preview, otherwise the hit
      // can't be seen
      previewLines:
        searchHit &&
        options.search &&
        previewTailHasQuery(step, basePreviewLines, options.search.query)
          ? Number.MAX_SAFE_INTEGER
          : basePreviewLines,
      pinned,
    },
  ];
  if (step.kind === "merged" && expanded) {
    step.children.forEach((child) =>
      rows.push(...stepRows(turn, child, options, 1, false)),
    );
  }
  return rows;
};

/** Whether there is a hit after the first `visible` lines of the tool output preview (case-insensitive, same as find) */
const previewTailHasQuery = (
  step: TimelineStep,
  visible: number,
  query: string,
): boolean => {
  if (step.kind !== "tool" || !step.result?.preview || !query) return false;
  return step.result.preview
    .split(/\r?\n/)
    .slice(visible)
    .join("\n")
    .toLowerCase()
    .includes(query.toLowerCase());
};

const eventRow = (turn: SessionTurn, event: TurnEvent): ReaderRow => ({
  kind: "event",
  key: `${turn.key}:event:${event.id}`,
  turn: turn.index,
  eventId: event.id,
  messageIndex: event.messageIndex,
  block: event.block,
  body: event.body,
});

const questionRow = (
  turn: SessionTurn,
  question: TurnQuestion,
  options: FlattenOptions,
): ReaderRow => ({
  kind: "question",
  key: `${turn.key}:question`,
  turn: turn.index,
  messageIndex: question.messageIndex,
  forceExpanded: Boolean(options.search?.questionKeys.has(turn.key)),
});

const finalRow = (
  turn: SessionTurn,
  final: TurnFinal,
  options: FlattenOptions,
): ReaderRow => ({
  kind: "final",
  key: `${turn.key}:final`,
  turn: turn.index,
  messageIndex: final.messageIndex,
  forceExpanded: Boolean(options.search?.finalKeys.has(turn.key)),
});

const timelineRows = (
  turn: SessionTurn,
  options: FlattenOptions,
): ReaderRow[] => {
  const { steps } = turn;
  if (steps.length === 0) return [];
  // Rule 5: with only 1 step and no failure, no summary row
  if (steps.length === 1 && !isFailureStep(steps[0])) {
    return stepRows(turn, steps[0], options, 0, false);
  }
  const expanded = isTimelineExpanded(turn, options);
  const failures = steps.filter(isFailureStep);
  const pinned = expanded ? [] : failures.slice(0, MAX_PINNED_FAILURES);
  const rows: ReaderRow[] = [
    {
      kind: "timeline",
      key: `${turn.key}:timeline`,
      turn: turn.index,
      summary: summarizeTurn(turn),
      expanded,
      hiddenFailures: expanded ? 0 : failures.length - pinned.length,
    },
  ];
  (expanded ? steps : pinned).forEach((step) =>
    rows.push(...stepRows(turn, step, options, 0, !expanded)),
  );
  return rows;
};

const turnRows = (turn: SessionTurn, options: FlattenOptions): ReaderRow[] => {
  const filter = options.filter ?? "all";
  const rows: ReaderRow[] = [];
  if (filter === "conversation") {
    if (turn.question) rows.push(questionRow(turn, turn.question, options));
    if (turn.final) rows.push(finalRow(turn, turn.final, options));
    return rows;
  }
  if (filter === "changes") {
    const changes = turn.steps.filter(isChangeStep);
    if (changes.length === 0) return rows;
    if (turn.question) rows.push(questionRow(turn, turn.question, options));
    changes.forEach((step) =>
      rows.push(...stepRows(turn, step, options, 0, false)),
    );
    return rows;
  }

  turn.leadingEvents.forEach((event) => rows.push(eventRow(turn, event)));
  if (options.showInjected) {
    turn.injected.forEach((messageIndex) =>
      rows.push({
        kind: "injected",
        key: `${turn.key}:injected:${messageIndex}`,
        turn: turn.index,
        messageIndex,
      }),
    );
  }
  if (turn.question) rows.push(questionRow(turn, turn.question, options));
  rows.push(...timelineRows(turn, options));
  if (turn.final) rows.push(finalRow(turn, turn.final, options));
  turn.trailingEvents.forEach((event) => rows.push(eventRow(turn, event)));
  return rows;
};

/** turn → virtual list rows; empty turns produce no rows, and a turn separator line is inserted between two adjacent turns */
export const flattenRows = (
  turns: SessionTurn[],
  options: FlattenOptions = {},
): ReaderRow[] => {
  const rows: ReaderRow[] = [];
  turns.forEach((turn) => {
    const own = turnRows(turn, options);
    if (own.length === 0) return;
    if (rows.length > 0) {
      rows.push({
        kind: "turn_divider",
        key: `${turn.key}:divider`,
        turn: turn.index,
      });
    }
    rows.push(...own);
  });
  return rows;
};

/** Jump to a turn (TOC / j k): returns the index of the first row of that turn (excluding the separator), or -1 if none */
export const findTurnRowIndex = (
  rows: ReaderRow[],
  turns: SessionTurn[],
  turnId: string,
): number => {
  const turn = turns.find((item) => item.key === turnId);
  if (!turn) return -1;
  return rows.findIndex(
    (row) => row.turn === turn.index && row.kind !== "turn_divider",
  );
};

/** Find hit → row index; when the target row is filtered out, fall back to the first row of that turn, and -1 when the whole turn is absent */
export const findMatchRowIndex = (
  rows: ReaderRow[],
  match: SearchMatch,
): number => {
  const exact = rows.findIndex((row) => {
    if (row.turn !== match.turn) return false;
    switch (match.target) {
      case "question":
        return row.kind === "question";
      case "final":
        return row.kind === "final";
      case "step":
        return row.kind === "step" && row.step.id === match.targetId;
      case "event":
        return (
          (row.kind === "event" && row.eventId === match.targetId) ||
          (row.kind === "step" && row.step.id === match.targetId)
        );
    }
  });
  if (exact >= 0) return exact;
  return rows.findIndex(
    (row) => row.turn === match.turn && row.kind !== "turn_divider",
  );
};

/** Row height estimate (§6.2), used with the dynamic measurement of useVirtualizer */
export const ROW_HEIGHT_ESTIMATE: Record<ReaderRow["kind"], number> = {
  question: 96,
  timeline: 36,
  step: 32,
  final: 160,
  event: 28,
  injected: 28,
  turn_divider: 17,
};

export const estimateRowHeight = (row: ReaderRow): number =>
  ROW_HEIGHT_ESTIMATE[row.kind];

import type {
  ThinkingBlock,
  ToolCallBlock,
  ToolKind,
  ToolStatus,
} from "@/types";
import {
  READER_VERB_I18N_PREFIX,
  type AgentReaderStyle,
  type ReaderStyleId,
} from "./agentStyles";
import type { MergedStep, SessionTurn, TimelineStep, ToolStep } from "./turns";

/**
 * One-line summary of steps / turns and the merge rules of each Agent. Only
 * produces structured data and fixed brand wording (Ran / Explored / Called…);
 * generic copy that needs translation is left to the t() passed by the caller,
 * or assembled by the components from i18n keys.
 */

export type Translate = (
  key: string,
  options?: Record<string, unknown>,
) => string;

// ─── Status ─────────────────────────────────────────────────────────────────

/** Failure-class statuses: failures and interruptions must both be always visible (rule 2) */
export const isFailureStatus = (status: ToolStatus) =>
  status === "error" || status === "interrupted";

export const isFailureStep = (step: TimelineStep) =>
  (step.kind === "tool" || step.kind === "merged") &&
  isFailureStatus(step.status);

// ─── Merging ─────────────────────────────────────────────────────────────────

const mergeKeyOf = (step: TimelineStep, style: AgentReaderStyle): string => {
  if (step.kind !== "tool" || step.status !== "success" || !step.call) {
    return "";
  }
  const { kind, server } = step.call;
  if (style.merge.readSearchRuns && (kind === "read" || kind === "search")) {
    return "explored";
  }
  if (style.merge.mcpSameServerRuns && kind === "mcp" && server) {
    return `mcp:${server}`;
  }
  return "";
};

/**
 * Merge consecutive steps according to the style config: Codex consecutive
 * successful read/search → Explored; Claude consecutive successful calls to the
 * same MCP server → Called X N times. Only successful steps are merged
 * (failures must be shown separately), and only with at least 2 steps.
 */
export const mergeSteps = (
  steps: TimelineStep[],
  style: AgentReaderStyle,
): TimelineStep[] => {
  const merged: TimelineStep[] = [];
  let run: ToolStep[] = [];
  let runKey = "";
  const flush = () => {
    if (run.length >= 2) {
      merged.push({
        kind: "merged",
        id: `${run[0].id}+merged`,
        mergeKind: runKey === "explored" ? "explored" : "mcp",
        server: runKey === "explored" ? undefined : run[0].call?.server,
        children: run,
        status: "success",
      });
    } else {
      merged.push(...run);
    }
    run = [];
    runKey = "";
  };
  steps.forEach((step) => {
    const key = mergeKeyOf(step, style);
    if (key && key === runKey) {
      run.push(step as ToolStep);
      return;
    }
    flush();
    if (key) {
      run = [step as ToolStep];
      runKey = key;
    } else {
      merged.push(step);
    }
  });
  flush();
  return merged;
};

// ─── Formatting helpers
// ─────────────────────────────────────────────────────────

/** 0.3s / 12s / 2m14s / 4m / 1h3m */
export const formatDuration = (ms: number): string => {
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const seconds = ms / 1000;
  if (seconds < 10) return `${Number(seconds.toFixed(1))}s`;
  const totalSeconds = Math.round(seconds);
  if (totalSeconds < 60) return `${totalSeconds}s`;
  if (totalSeconds < 3600) {
    const m = Math.floor(totalSeconds / 60);
    const s = totalSeconds % 60;
    return s ? `${m}m${s}s` : `${m}m`;
  }
  const h = Math.floor(totalSeconds / 3600);
  const m = Math.floor((totalSeconds % 3600) / 60);
  return m ? `${h}h${m}m` : `${h}h`;
};

/** 980 / 28.5k / 1.2M */
export const formatTokens = (tokens: number): string => {
  if (tokens < 1000) return String(tokens);
  if (tokens < 1_000_000) return `${Number((tokens / 1000).toFixed(1))}k`;
  return `${Number((tokens / 1_000_000).toFixed(1))}M`;
};

/** $0.0081 / $0.012 / $1.25 */
export const formatCost = (usd: number): string => {
  if (usd < 0.01) return `$${Number(usd.toFixed(4))}`;
  if (usd < 1) return `$${Number(usd.toFixed(3))}`;
  return `$${usd.toFixed(2)}`;
};

const escapeRegExp = (text: string) =>
  text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

const HOME_PREFIX = /(^|[\s"'(])\/(?:Users|home)\/[^/\s"']+(?=\/)/g;

/**
 * Path shortening: under projectDir show a relative path (projectDir itself
 * shows as `.`), other paths under the home directory show as `~/…`.
 * Replacement is applied to whole text, which also covers `in <path>` in search
 * titles.
 */
export const shortenPath = (text: string, projectDir?: string | null) => {
  let result = text;
  const root = projectDir?.replace(/\/+$/, "");
  if (root) {
    const escaped = escapeRegExp(root);
    result = result
      .replace(new RegExp(`${escaped}/`, "g"), "")
      .replace(new RegExp(`${escaped}(?![\\w.-])`, "g"), ".");
  }
  return result.replace(HOME_PREFIX, "$1~");
};

// ─── Step titles ─────────────────────────────────────────────────────────────

export interface StepTitle {
  /** Prefix symbol of the icon format (OpenCode's `$` `→` `←`…); an empty string for other formats */
  icon: string;
  /** Action / tool name (fixed brand wording; a translated generic verb for generic) */
  verb: string;
  /** Object: command, path, search term, URL… */
  target: string;
  /** Secondary info: description, workdir, the first argument field… */
  detail?: string;
  /** The assembled one-line title */
  text: string;
}

export interface StepTitleOptions {
  projectDir?: string | null;
  /** Translate generic verbs (`sessionManager.reader.verb.*`); returns the key as is by default */
  t?: Translate;
}

/** Generic verb key used for unpaired tool output (Grok Build) */
export const TOOL_OUTPUT_VERB_KEY = `${READER_VERB_I18N_PREFIX}output`;

/** Names overriding by raw tool name, beyond the style's own verbs */
const RAW_NAME_VERBS: Partial<Record<ReaderStyleId, Record<string, string>>> = {
  // Claude Code CLI shows Edit as Update
  claude: { Edit: "Update", MultiEdit: "Update" },
  gemini: { google_web_search: "GoogleSearch" },
  opencode: { glob: "Glob", list: "List", websearch: "WebSearch" },
};

/** Tool prefix symbols of the OpenCode TUI */
const OPENCODE_ICONS: Record<ToolKind, string> = {
  shell: "$",
  read: "→",
  search: "✱",
  edit: "←",
  write: "←",
  web: "%",
  mcp: "⚙",
  agent: "│",
  ask: "→",
  todo: "⚙",
  other: "⚙",
};

const PATH_KINDS: ReadonlySet<ToolKind> = new Set([
  "read",
  "search",
  "edit",
  "write",
]);

const translate = (text: string, t?: Translate) =>
  t && text.startsWith(READER_VERB_I18N_PREFIX) ? t(text) : text;

const verbFor = (
  call: ToolCallBlock,
  style: AgentReaderStyle,
  t?: Translate,
) => {
  const alias = RAW_NAME_VERBS[style.id]?.[call.rawName];
  if (alias) return alias;
  const verb = style.verbs[call.kind];
  return verb === undefined ? call.rawName : translate(verb, t);
};

/** Codex file change verbs: all additions Added, all deletions Deleted; multiple files show "N files" */
const codexDiffTitle = (call: ToolCallBlock, verb: string, target: string) => {
  const files = call.diff?.files ?? [];
  if (files.length === 0) return { verb, target };
  const ops = new Set(files.map((file) => file.op));
  const onlyOp = ops.size === 1 ? files[0].op : undefined;
  return {
    verb:
      onlyOp === "add" ? "Added" : onlyOp === "delete" ? "Deleted" : "Edited",
    target: files.length > 1 ? `${files.length} files` : target,
  };
};

/**
 * Step title (action + object).
 * - call (Claude): `Bash(cargo build)`, `Read(src/a.ts:1-40)`, `Update(path)`,
 *   MCP `server.tool(arg)`
 * - verb (Codex / Gemini / Pi / generic): `Ran cargo build`, `Edited 2 files`,
 *   `Called server.tool(arg)`
 * - icon (OpenCode): `$ cargo build`, `→ Read path`, `✱ Grep "p" in dir`
 */
export const formatStepTitle = (
  step: ToolStep,
  style: AgentReaderStyle,
  options: StepTitleOptions = {},
): StepTitle => {
  const { call } = step;
  if (!call) {
    const verb = translate(TOOL_OUTPUT_VERB_KEY, options.t);
    return { icon: "", verb, target: "", text: verb };
  }
  let verb = verbFor(call, style, options.t);
  let target = PATH_KINDS.has(call.kind)
    ? shortenPath(call.title, options.projectDir)
    : call.title;
  let detail = call.detail;
  if (call.kind === "read" && detail?.startsWith(":")) {
    target += detail;
    detail = undefined;
  }
  if (call.kind === "mcp" && style.titleFormat !== "icon") {
    // The MCP object is server.tool, with the first argument field put in
    // parentheses
    if (style.titleFormat === "call") {
      verb = call.title;
      target = detail ?? "";
    } else {
      target = `${call.title}(${detail ?? ""})`;
    }
    detail = undefined;
  }
  if (style.id === "codex" && (call.kind === "edit" || call.kind === "write")) {
    ({ verb, target } = codexDiffTitle(call, verb, target));
  }
  if (target === verb) target = "";

  let icon = "";
  let text: string;
  if (style.titleFormat === "call") {
    text = target ? `${verb}(${target})` : verb;
  } else if (style.titleFormat === "icon") {
    icon = call.rawName === "websearch" ? "◈" : OPENCODE_ICONS[call.kind];
    text = [icon, verb, target].filter(Boolean).join(" ");
  } else {
    text = target ? `${verb} ${target}` : verb;
  }
  return { icon, verb, target, detail, text };
};

export interface MergedTitle extends StepTitle {
  /** Number of sub-steps */
  count: number;
  /** explored: how many different files were read and how many searches made */
  reads: number;
  searches: number;
}

/** Merged step title: Codex `Explored`; Claude `Called {server} {N} times` (fixed brand wording) */
export const formatMergedTitle = (step: MergedStep): MergedTitle => {
  const count = step.children.length;
  const reads = new Set(
    step.children
      .filter((child) => child.call?.kind === "read")
      .map((child) => child.call?.title),
  ).size;
  const searches = step.children.filter(
    (child) => child.call?.kind === "search",
  ).length;
  const verb =
    step.mergeKind === "explored"
      ? "Explored"
      : `Called ${step.server} ${count} times`;
  return { icon: "", verb, target: "", text: verb, count, reads, searches };
};

// ─── Step meta ───────────────────────────────────────────────────────────

export type StatusTone = "success" | "danger" | "warning" | "muted" | "neutral";

export interface StepMeta {
  status: ToolStatus;
  /** Status symbol from the style config */
  glyph: string;
  /** Status color: success → text-success-text, danger → text-danger-text… */
  tone: StatusTone;
  exitCode?: number;
  durationMs?: number;
  /** Output line count (not given when there is a diff count) */
  lineCount?: number;
  diff?: { added: number; removed: number; files: number };
  /** OpenCode per-step tokens / cost (showStepCost) */
  tokens?: number;
  costUsd?: number;
}

const STATUS_TONE: Record<ToolStatus, StatusTone> = {
  success: "success",
  error: "danger",
  interrupted: "warning",
  pending: "muted",
  unknown: "neutral",
};

export const statusGlyph = (status: ToolStatus, style: AgentReaderStyle) =>
  status === "unknown" ? style.step.success : style.step[status];

/** Status and meta of a step row: status symbol + exit + duration + line count / +x −y + tokens/cost */
export const formatStepMeta = (
  step: ToolStep | MergedStep,
  style: AgentReaderStyle,
): StepMeta => {
  const meta: StepMeta = {
    status: step.status,
    glyph: statusGlyph(step.status, style),
    tone: STATUS_TONE[step.status],
  };
  if (step.kind === "merged") {
    const total = step.children.reduce(
      (sum, child) => sum + (child.result?.durationMs ?? 0),
      0,
    );
    if (total > 0) meta.durationMs = total;
    return meta;
  }
  const { call, result, cost } = step;
  const exitCode = result?.exitCode;
  if (
    exitCode !== undefined &&
    (style.showExitCode === "always" || exitCode !== 0)
  ) {
    meta.exitCode = exitCode;
  }
  meta.durationMs = result?.durationMs;
  const diff = call?.diff;
  if (style.showDiffCounts && diff && diff.added + diff.removed > 0) {
    meta.diff = {
      added: diff.added,
      removed: diff.removed,
      files: diff.files.length,
    };
  } else if (result && result.lineCount > 0) {
    meta.lineCount = result.lineCount;
  }
  if (style.showStepCost && cost) {
    meta.tokens = cost.tokens;
    meta.costUsd = cost.costUsd;
  }
  return meta;
};

// ─── Thinking
// ─────────────────────────────────────────────────────────────────

export interface ThinkingSummary {
  /** Character count of the visible preview; partial = there is more full text to fetch */
  chars: number;
  partial: boolean;
  durationMs?: number;
  /** Codex summary_text / Gemini subject: shown directly on that line when present (decision D6) */
  summary?: string;
  redacted: boolean;
}

export const summarizeThinking = (block: ThinkingBlock): ThinkingSummary => ({
  chars: block.text.length,
  partial: Boolean(block.full),
  durationMs: block.durationMs,
  summary: block.summary,
  redacted: Boolean(block.redacted),
});

// ─── Turn summary
// ───────────────────────────────────────────────────────────────

export interface TurnSummary {
  /** Number of tool steps (merged steps count by sub-steps) */
  stepCount: number;
  commandCount: number;
  /** Number of different files successfully changed */
  filesChanged: number;
  /** Failed + interrupted */
  errorCount: number;
  thinkingCount: number;
  /** Duration from the question to the last message of the turn; when there are no timestamps use the sum of the step durations */
  durationMs?: number;
  kindCounts: Partial<Record<ToolKind, number>>;
  /** OpenCode step-finish total (decision D13: the summary shows the total) */
  tokens?: number;
  costUsd?: number;
}

/** All tool steps in the turn (expanding merged steps) */
export const toolStepsOf = (turn: SessionTurn): ToolStep[] =>
  turn.steps.flatMap((step) =>
    step.kind === "merged" ? step.children : step.kind === "tool" ? [step] : [],
  );

const sumDefined = (values: (number | undefined)[]) => {
  const present = values.filter(
    (value): value is number => value !== undefined,
  );
  return present.length ? present.reduce((a, b) => a + b, 0) : undefined;
};

/** Collapsed summary row: `执行过程 · N 步 · M 个命令 · 改了 K 个文件 · F 个失败 · ⏱ 2m14s` (execution process · N steps · M commands · changed K files · F failed) */
export const summarizeTurn = (turn: SessionTurn): TurnSummary => {
  const tools = toolStepsOf(turn);
  const kindCounts: Partial<Record<ToolKind, number>> = {};
  const files = new Set<string>();
  tools.forEach((step) => {
    const kind = step.call?.kind ?? "other";
    kindCounts[kind] = (kindCounts[kind] ?? 0) + 1;
    const call = step.call;
    if (!call || isFailureStatus(step.status)) return;
    if (call.diff) {
      call.diff.files.forEach((file) => files.add(file.path));
    } else if (kind === "edit" || kind === "write") {
      files.add(call.title);
    }
  });

  const start = turn.question?.ts ?? turn.ts;
  const span =
    start !== undefined && turn.endTs !== undefined ? turn.endTs - start : 0;
  const stepDurations = tools.reduce(
    (sum, step) => sum + (step.result?.durationMs ?? 0),
    0,
  );
  const durationMs =
    span > 0 ? span : stepDurations > 0 ? stepDurations : undefined;

  return {
    stepCount: tools.length,
    commandCount: kindCounts.shell ?? 0,
    filesChanged: files.size,
    errorCount: tools.filter((step) => isFailureStatus(step.status)).length,
    thinkingCount: turn.steps.filter((step) => step.kind === "thinking").length,
    durationMs,
    kindCounts,
    tokens: sumDefined(turn.stepCosts.map((cost) => cost.tokens)),
    costUsd: sumDefined(turn.stepCosts.map((cost) => cost.costUsd)),
  };
};

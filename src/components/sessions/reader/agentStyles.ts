import type { ToolKind } from "@/types";
import type { SessionAppId } from "../utils";

/**
 * Agent style config for the session reader page.
 *
 * The five Agents share one layout skeleton, and only this config distinguishes
 * symbols, action names, theme colors and merge rules; sources without a
 * dedicated config (Hermes / OpenClaw / Grok Build / MiniMax Code) all use
 * generic. The theme color is only used for the question's vertical bar and the
 * assistant glyph; the body stays neutral (decision D4).
 */

export type ReaderStyleId =
  | Extract<SessionAppId, "claude" | "codex" | "gemini" | "opencode" | "pi">
  | "generic";

export interface AgentReaderStyle {
  id: ReaderStyleId;
  /** CSS variable name, used by the question bar, assistant glyph and link hover */
  accentVar: string;
  /** Symbol before the assistant name; an empty string means don't draw it */
  assistantGlyph: string;
  userGlyph: string;
  /** Step status symbol */
  step: {
    success: string;
    error: string;
    pending: string;
    interrupted: string;
  };
  /** Result line leader: tree uses a symbol, box uses a left border, none draws nothing */
  resultFrame: "tree" | "box" | "none";
  resultConnector: string;
  thinkingGlyph: string;
  /** i18n key of the thinking row label (sessionManager.reader.thinking.*) */
  thinkingLabelKey: string;
  /** Title format: call = Name(arg); verb = verb + arg; icon = symbol + Name arg */
  titleFormat: "call" | "verb" | "icon";
  /**
   * Verb/name for each tool type: a fixed literal (the Agent's native wording,
   * not translated), or an i18n key starting with `sessionManager.reader.verb.`
   * (used by generic). Defaults to the tool's raw name.
   */
  verbs: Partial<Record<ToolKind, string>>;
  /** Merge rules */
  merge: { readSearchRuns: boolean; mcpSameServerRuns: boolean };
  /** Meta info */
  showDiffCounts: boolean;
  showStepCost: boolean;
  showExitCode: "always" | "nonzero";
  /** Font: whether the step title is mono */
  monoTitles: boolean;
}

/** i18n key prefix of the generic verbs; formatStepTitle only translates when it sees this prefix */
export const READER_VERB_I18N_PREFIX = "sessionManager.reader.verb.";

const verbKey = (name: string) => `${READER_VERB_I18N_PREFIX}${name}`;

const claude: AgentReaderStyle = {
  id: "claude",
  accentVar: "--agent-claude",
  assistantGlyph: "⏺",
  userGlyph: ">",
  step: { success: "⏺", error: "⏺", pending: "⏺", interrupted: "⏺" },
  resultFrame: "tree",
  resultConnector: "⎿",
  thinkingGlyph: "✻",
  thinkingLabelKey: "sessionManager.reader.thinking.claude",
  titleFormat: "call",
  // Claude uses the raw tool names (Bash / Read / Grep…), only Edit is shown as
  // Update per the CLI (see toolSummary)
  verbs: {},
  merge: { readSearchRuns: false, mcpSameServerRuns: true },
  showDiffCounts: true,
  showStepCost: false,
  showExitCode: "nonzero",
  monoTitles: true,
};

const codex: AgentReaderStyle = {
  id: "codex",
  accentVar: "--agent-codex",
  assistantGlyph: "•",
  userGlyph: "›",
  step: { success: "•", error: "•", pending: "•", interrupted: "•" },
  resultFrame: "tree",
  resultConnector: "└",
  thinkingGlyph: "•",
  thinkingLabelKey: "sessionManager.reader.thinking.codex",
  titleFormat: "verb",
  verbs: {
    shell: "Ran",
    read: "Read",
    search: "Search",
    edit: "Edited",
    write: "Added",
    web: "Searched",
    mcp: "Called",
    agent: "Spawned agent",
    ask: "Asked",
    todo: "Updated plan",
  },
  merge: { readSearchRuns: true, mcpSameServerRuns: false },
  showDiffCounts: true,
  showStepCost: false,
  showExitCode: "nonzero",
  monoTitles: false,
};

const gemini: AgentReaderStyle = {
  id: "gemini",
  accentVar: "--agent-gemini",
  assistantGlyph: "✦",
  userGlyph: ">",
  step: { success: "✓", error: "x", pending: "o", interrupted: "-" },
  resultFrame: "box",
  resultConnector: "",
  thinkingGlyph: "✦",
  thinkingLabelKey: "sessionManager.reader.thinking.gemini",
  titleFormat: "verb",
  verbs: {
    shell: "Shell",
    read: "ReadFile",
    search: "Search",
    edit: "Edit",
    write: "WriteFile",
    web: "WebFetch",
    mcp: "MCP",
    agent: "Agent",
    ask: "Ask",
    todo: "Todos",
  },
  merge: { readSearchRuns: false, mcpSameServerRuns: false },
  showDiffCounts: true,
  showStepCost: false,
  showExitCode: "nonzero",
  monoTitles: true,
};

const opencode: AgentReaderStyle = {
  id: "opencode",
  accentVar: "--agent-opencode",
  assistantGlyph: "",
  userGlyph: "",
  step: { success: "✓", error: "✗", pending: "~", interrupted: "✗" },
  resultFrame: "tree",
  resultConnector: "│",
  thinkingGlyph: "",
  thinkingLabelKey: "sessionManager.reader.thinking.opencode",
  titleFormat: "icon",
  verbs: {
    shell: "",
    read: "Read",
    search: "Grep",
    edit: "Edit",
    write: "Wrote",
    web: "WebFetch",
    agent: "Task",
    ask: "Asked",
    todo: "Todos",
  },
  merge: { readSearchRuns: false, mcpSameServerRuns: false },
  showDiffCounts: true,
  showStepCost: true,
  showExitCode: "nonzero",
  monoTitles: true,
};

const pi: AgentReaderStyle = {
  id: "pi",
  accentVar: "--agent-pi",
  assistantGlyph: "",
  userGlyph: "",
  // Pi natively shows status with a whole background block; here it is unified
  // to a dot + colored vertical bar on the left
  step: { success: "●", error: "●", pending: "●", interrupted: "●" },
  resultFrame: "none",
  resultConnector: "",
  thinkingGlyph: "",
  thinkingLabelKey: "sessionManager.reader.thinking.pi",
  titleFormat: "verb",
  verbs: {
    shell: "bash",
    read: "read",
    search: "grep",
    edit: "edit",
    write: "write",
    web: "fetch",
  },
  merge: { readSearchRuns: false, mcpSameServerRuns: false },
  showDiffCounts: true,
  showStepCost: false,
  showExitCode: "nonzero",
  monoTitles: true,
};

const generic: AgentReaderStyle = {
  id: "generic",
  accentVar: "--agent-generic",
  assistantGlyph: "•",
  userGlyph: "",
  step: { success: "•", error: "•", pending: "•", interrupted: "•" },
  resultFrame: "tree",
  resultConnector: "└",
  thinkingGlyph: "•",
  thinkingLabelKey: "sessionManager.reader.thinking.generic",
  titleFormat: "verb",
  verbs: {
    shell: verbKey("run"),
    read: verbKey("read"),
    search: verbKey("search"),
    edit: verbKey("edit"),
    write: verbKey("write"),
    web: verbKey("web"),
    mcp: verbKey("mcp"),
    agent: verbKey("agent"),
    ask: verbKey("ask"),
    todo: verbKey("todo"),
    other: verbKey("other"),
  },
  merge: { readSearchRuns: false, mcpSameServerRuns: false },
  showDiffCounts: true,
  showStepCost: false,
  showExitCode: "nonzero",
  monoTitles: true,
};

export const AGENT_READER_STYLES: Readonly<
  Record<ReaderStyleId, AgentReaderStyle>
> = { claude, codex, gemini, opencode, pi, generic };

/** Get the style by session source; sources without a dedicated config map to generic */
export const getAgentReaderStyle = (
  providerId: string | null | undefined,
): AgentReaderStyle =>
  providerId &&
  Object.prototype.hasOwnProperty.call(AGENT_READER_STYLES, providerId)
    ? AGENT_READER_STYLES[providerId as ReaderStyleId]
    : AGENT_READER_STYLES.generic;

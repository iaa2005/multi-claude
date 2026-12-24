import { Fragment, type ReactNode } from "react";
import type { TFunction } from "i18next";
import { toast } from "@/lib/toast";
import type { AppId } from "@/lib/api";
import { extractErrorMessage } from "@/utils/errorUtils";

/** Global instructions limit of MiniMax Code (backend validate_prompt_content, counted in UTF-8 bytes). */
export const MCODE_PROMPT_LIMIT = 32 * 1024;

/** A toast with "撤销" (Undo) stays 10 seconds (sonner pauses the timer on hover); those without use the default duration. */
const UNDO_TOAST_DURATION = 10_000;

const PROMPT_FILE_NAME: Partial<Record<AppId, string>> = {
  claude: "CLAUDE.md",
  "claude-desktop": "CLAUDE.md",
  codex: "AGENTS.md",
  gemini: "GEMINI.md",
  grokbuild: "AGENTS.md",
  opencode: "AGENTS.md",
  openclaw: "AGENTS.md",
  hermes: "SOUL.md",
  pi: "AGENTS.md",
  mcode: "AGENTS.md",
};

export function promptFileName(app: AppId): string {
  return PROMPT_FILE_NAME[app] ?? "AGENTS.md";
}

export function utf8Bytes(text: string): number {
  return new TextEncoder().encode(text).length;
}

export function formatSize(bytes: number): string {
  return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
}

export function charCount(text: string): number {
  return Array.from(text).length;
}

/** The first non-blank line of the body (Markdown heading marks removed), used as the second line for entries without a description. */
export function firstLine(text: string): string | null {
  for (const line of text.split("\n")) {
    const trimmed = line.replace(/^#+\s*/, "").trim();
    if (trimmed) return trimmed;
  }
  return null;
}

/** "9 月 28 日更新" (Updated Sep 28) / "今天 18:40 更新" (Updated today 18:40); returns null when there is no timestamp. */
export function formatUpdated(
  t: TFunction,
  language: string,
  seconds: number | undefined,
  now: Date = new Date(),
): string | null {
  if (!seconds) return null;
  const date = new Date(seconds * 1000);
  if (Number.isNaN(date.getTime())) return null;
  if (date.toDateString() === now.toDateString()) {
    const time = date.toLocaleTimeString(language, {
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    });
    return t("prompts.updatedToday", { time });
  }
  return t("prompts.updatedOn", {
    month: date.getMonth() + 1,
    day: date.getDate(),
    date: date.toLocaleDateString(language, {
      month: "short",
      day: "numeric",
      ...(date.getFullYear() !== now.getFullYear()
        ? { year: "numeric" as const }
        : {}),
    }),
  });
}

/**
 * Identifiers in the description (paths, file names, slash commands) use a
 * monospace font; "names" do not break as a whole. Same rule as segs() of
 * artboard Prompts.dc.html.
 */
const SEG_RE =
  /(~[/\\][\w./\\-]*[\w/\\]|[A-Z_]+\.md|\/[a-z0-9][a-z0-9._-]*|「[^」]{1,24}」)/;
const SEG_WHOLE = new RegExp(`^${SEG_RE.source}$`);

export function renderSegs(text: string): ReactNode {
  return text
    .split(SEG_RE)
    .filter((part) => part !== "")
    .map((part, index) => {
      if (!SEG_WHOLE.test(part)) return <Fragment key={index}>{part}</Fragment>;
      if (part.startsWith("「")) {
        return (
          <span key={index} className="whitespace-nowrap">
            {part}
          </span>
        );
      }
      return (
        <code key={index} className="whitespace-nowrap font-mono text-caption">
          {part}
        </code>
      );
    });
}

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

interface UndoToastOptions {
  title: string;
  description?: string;
  /** If not passed, it is a plain success toast */
  onUndo?: () => Promise<void>;
  /** Confirmation that replaces it after a successful undo */
  undoneTitle?: string;
}

/**
 * Result toast of the prompt page: the first line says what was done, the
 * second the consequence; those that can be restored exactly carry "撤销" (Undo).
 * The single-slot toast semantics are guaranteed by sonner's id: a new one
 * replaces the old, and the old undo becomes void with it.
 */
export function showPromptToast(t: TFunction, options: UndoToastOptions) {
  const { title, description, onUndo, undoneTitle } = options;
  if (!onUndo) {
    toast.success(title, {
      id: "prompts-result",
      description,
      closeButton: true,
    });
    return;
  }
  toast.success(title, {
    id: "prompts-result",
    description,
    closeButton: true,
    duration: UNDO_TOAST_DURATION,
    action: {
      label: t("prompts.undo"),
      onClick: () => {
        void onUndo().then(
          () => {
            if (undoneTitle) {
              toast.success(undoneTitle, {
                id: "prompts-result",
                closeButton: true,
              });
            } else {
              toast.dismiss("prompts-result");
            }
          },
          (error: unknown) => {
            toast.error(
              t("prompts.undoFailed", {
                reason: extractErrorMessage(error) || t("common.unknown"),
              }),
              { id: "prompts-result", closeButton: true },
            );
          },
        );
      },
    },
  });
}

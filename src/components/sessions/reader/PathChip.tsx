import { invoke } from "@tauri-apps/api/core";
import { FileText, FolderOpen } from "lucide-react";
import { memo, useCallback, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import { HoverTip } from "@/components/ui/hover-tip";
import { copyText } from "@/lib/clipboard";
import { toast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { highlightText } from "../utils";

const MAX_DISPLAY_LENGTH = 48;

/** Convert a `file://` URL to a local path; returned as is when not a file URL */
export const fileUrlToPath = (value: string) => {
  if (!/^file:\/\//i.test(value)) return value;
  try {
    const url = new URL(value);
    const pathname = decodeURIComponent(url.pathname);
    // file:///C:/foo → /C:/foo, remove the extra slash before the drive letter
    const local = /^\/[A-Za-z]:[\\/]/.test(pathname)
      ? pathname.slice(1)
      : pathname;
    return url.host ? `//${url.host}${local}` : local;
  } catch {
    return value.replace(/^file:\/\//i, "");
  }
};

/**
 * Shorten a path for display: show a relative path when under projectDir,
 * replace with `~` when under the user directory, and if still too long keep
 * only the last three segments.
 */
export const shortenPath = (path: string, projectDir?: string) => {
  const normalized = path.replace(/\\/g, "/");
  let display = normalized;

  const root = projectDir?.replace(/\\/g, "/").replace(/\/+$/, "");
  if (root && normalized.startsWith(`${root}/`)) {
    display = normalized.slice(root.length + 1);
  } else {
    const home =
      /^(\/Users\/[^/]+|\/home\/[^/]+|[A-Za-z]:\/Users\/[^/]+)\//.exec(
        normalized,
      );
    if (home) display = `~/${normalized.slice(home[0].length)}`;
  }

  if (display.length <= MAX_DISPLAY_LENGTH) return display;
  const segments = display.split("/").filter(Boolean);
  return segments.length > 3 ? `…/${segments.slice(-3).join("/")}` : display;
};

/** Default "Reveal in Finder": calls the backend `reveal_session_path` command */
export const revealSessionPath = async (path: string) => {
  await invoke("reveal_session_path", { path });
};

export interface PathChipProps {
  /** Local absolute path (a `file://` URL also works and is converted automatically) */
  path: string;
  /** Project directory of the session, used to show the path as a relative path */
  projectDir?: string;
  /** Custom display content; show the shortened path when not passed */
  label?: ReactNode;
  searchQuery?: string;
  /** Custom "Reveal in Finder"; calls `reveal_session_path` when not passed */
  onReveal?: (path: string) => void;
  className?: string;
}

/**
 * Local path chip: shows the shortened path, hover shows the full path, click
 * copies, and the button beside it reveals it in Finder. No files are read.
 */
export const PathChip = memo(function PathChip({
  path,
  projectDir,
  label,
  searchQuery,
  onReveal,
  className,
}: PathChipProps) {
  const { t } = useTranslation();
  const localPath = fileUrlToPath(path);
  const display = shortenPath(localPath, projectDir);

  const handleCopy = useCallback(async () => {
    try {
      await copyText(localPath);
      toast.success(
        t("sessionManager.pathCopied", {
          defaultValue: "已复制路径 {{path}}",
          path: localPath,
        }),
      );
    } catch {
      toast.error(t("common.error", { defaultValue: "复制失败" }));
    }
  }, [localPath, t]);

  const handleReveal = useCallback(async () => {
    if (onReveal) {
      onReveal(localPath);
      return;
    }
    try {
      await revealSessionPath(localPath);
    } catch (error) {
      toast.error(
        error instanceof Error && error.message
          ? error.message
          : t("common.error", { defaultValue: "操作失败" }),
      );
    }
  }, [localPath, onReveal, t]);

  const copyLabel = t("sessionManager.reader.path.copy", {
    defaultValue: "复制路径",
  });
  const revealLabel = t("sessionManager.reader.path.reveal", {
    defaultValue: "在 Finder 中显示",
  });

  return (
    <span
      data-path-chip=""
      className={cn(
        "inline-flex max-w-full items-center rounded-control border border-border bg-subtle align-baseline text-caption text-fg-1",
        className,
      )}
    >
      <button
        type="button"
        title={localPath}
        aria-label={`${copyLabel}: ${localPath}`}
        onClick={() => void handleCopy()}
        className="inline-flex min-w-0 items-center gap-1 rounded-s-control py-px pe-1 ps-1.5 font-mono transition-colors hover:bg-selected focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <FileText aria-hidden className="size-3 shrink-0 text-fg-3" />
        <span className="truncate">
          {label ??
            (searchQuery ? highlightText(display, searchQuery) : display)}
        </span>
      </button>
      <HoverTip content={revealLabel}>
        <button
          type="button"
          aria-label={revealLabel}
          onClick={() => void handleReveal()}
          className="inline-flex h-full shrink-0 items-center rounded-e-control border-s border-border px-1 py-0.5 text-fg-3 transition-colors hover:bg-selected hover:text-fg-1 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <FolderOpen aria-hidden className="size-3" />
        </button>
      </HoverTip>
    </span>
  );
});

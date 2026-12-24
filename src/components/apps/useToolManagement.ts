import {
  useCallback,
  useEffect,
  useMemo,
  useState,
  useSyncExternalStore,
} from "react";
import { useTranslation } from "react-i18next";
import { toast } from "@/lib/toast";
import { settingsApi } from "@/lib/api";
import type {
  NodeRequirementGap,
  ToolInstallation,
  ToolInstallationReport,
  ToolUninstallPlan,
} from "@/lib/api/settings";
import type { AppId } from "@/lib/api/types";
import { extractErrorMessage } from "@/utils/errorUtils";
import { isWindows } from "@/lib/platform";
import { isUpdateAvailable } from "@/lib/version";

/**
 * Install / upgrade / uninstall logic of the "Apps" page. Tasks, the
 * confirmation queue and version results live in a module-level store: leaving
 * the page does not interrupt them, and progress is restored immediately on
 * return.
 */

export interface ToolVersion {
  name: string;
  version: string | null;
  latest_version: string | null;
  error: string | null;
  // The backend located the executable but --version errored (installed but
  // cannot run). Read this field directly; do not infer it by matching error
  // text, avoiding hard string coupling between frontend and backend.
  installed_but_broken: boolean;
  env_type: "windows" | "wsl" | "macos" | "linux" | "unknown";
  wsl_distro: string | null;
  // A new version exists, but the Node used by this install does not meet its
  // requirement: no upgrade offered; ask to upgrade Node first.
  update_blocked_by_node: NodeRequirementGap | null;
}

export const TOOL_NAMES = [
  "claude",
  "codex",
  "gemini",
  "grok",
  "opencode",
  "openclaw",
  "hermes",
  "pi",
  "mcode",
] as const;
export type ToolName = (typeof TOOL_NAMES)[number];
export type ToolLifecycleAction = "install" | "update" | "uninstall";

export function hermesUninstallMayLeaveFiles(plan: ToolUninstallPlan) {
  return isWindows() && plan.tool === "hermes" && !plan.wsl_distro;
}

interface PendingUpgrade {
  toolNames: ToolName[];
  plans: ToolInstallationReport[];
  fromBatchEntry: boolean;
  wslShellByTool: Record<string, WslShellPreference>;
}

export type WslShellPreference = {
  wslShell?: string | null;
  wslShellFlag?: string | null;
};

export const WSL_SHELL_OPTIONS = ["sh", "bash", "zsh", "fish", "dash"] as const;
// UI-friendly order: login shell first.
export const WSL_SHELL_FLAG_OPTIONS = ["-lic", "-lc", "-c"] as const;

export const ENV_BADGE_CONFIG: Record<
  string,
  { labelKey: string; className: string }
> = {
  wsl: {
    labelKey: "settings.envBadge.wsl",
    className:
      "bg-orange-500/10 text-orange-600 dark:text-orange-400 border-orange-500/20",
  },
  windows: {
    labelKey: "settings.envBadge.windows",
    className:
      "bg-blue-500/10 text-blue-600 dark:text-blue-400 border-blue-500/20",
  },
  macos: {
    labelKey: "settings.envBadge.macos",
    className:
      "bg-gray-500/10 text-gray-600 dark:text-gray-400 border-gray-500/20",
  },
  linux: {
    labelKey: "settings.envBadge.linux",
    className:
      "bg-green-500/10 text-green-600 dark:text-green-400 border-green-500/20",
  },
};

const posixScriptInstallCommand = (url: string) =>
  `bash -c 'tmp=$(mktemp) && curl -fsSL ${url} -o $tmp && bash $tmp; status=$?; rm -f $tmp; exit $status'`;

const HERMES_WINDOWS_INSTALL_SCRIPT =
  "irm https://raw.githubusercontent.com/NousResearch/hermes-agent/main/scripts/install.ps1 | iex";

const powershellEncodedCommand = (script: string): string => {
  let binary = "";
  for (let i = 0; i < script.length; i += 1) {
    const code = script.charCodeAt(i);
    binary += String.fromCharCode(code & 0xff, code >> 8);
  }
  return btoa(binary);
};

const HERMES_WINDOWS_INSTALL_COMMAND = `powershell -NoProfile -ExecutionPolicy Bypass -EncodedCommand ${powershellEncodedCommand(
  HERMES_WINDOWS_INSTALL_SCRIPT,
)}`;

const MCODE_WINDOWS_INSTALL_COMMAND = `powershell -NoProfile -ExecutionPolicy Bypass -EncodedCommand ${powershellEncodedCommand(
  "irm https://filecdn.minimax.chat/public/install.ps1 | iex",
)}`;

// Kept consistent with the backend npm_install_command_for("claude"): both the
// native dependency and postinstall are required, otherwise bin/claude.exe
// keeps the text placeholder file and reports a compatibility error on Windows.
const CLAUDE_NPM_INSTALL_COMMAND =
  "npm i -g @anthropic-ai/claude-code@latest --ignore-scripts=false --include=optional --allow-scripts=@anthropic-ai/claude-code";

// Kept consistent with the backend npm_install_command_for("mcode"): npm 12
// blocks dependency install scripts by default, and SQLite is unusable without
// allowing better-sqlite3.
const MCODE_NPM_INSTALL_COMMAND =
  'npm i -g @minimax-ai/code@latest --ignore-scripts=false --include=optional "--allow-scripts=@minimax-ai/code,better-sqlite3"';

const POSIX_ONE_CLICK_INSTALL_COMMANDS = `# Claude Code
${posixScriptInstallCommand("https://claude.ai/install.sh")} || ${CLAUDE_NPM_INSTALL_COMMAND}
# Codex
npm i -g @openai/codex@latest
# Gemini CLI
npm i -g @google/gemini-cli@latest
# Grok Build
npm i -g @xai-official/grok@latest
# OpenCode
${posixScriptInstallCommand("https://opencode.ai/install")} || npm i -g opencode-ai@latest
# OpenClaw
npm i -g openclaw@latest
# Hermes
${posixScriptInstallCommand("https://raw.githubusercontent.com/NousResearch/hermes-agent/main/scripts/install.sh")}
# Pi
npm i -g @earendil-works/pi-coding-agent@latest
# MiniMax Code
${posixScriptInstallCommand("https://filecdn.minimax.chat/public/install.sh")} || ${MCODE_NPM_INSTALL_COMMAND}`;

const WINDOWS_ONE_CLICK_INSTALL_COMMANDS = `# Claude Code
${CLAUDE_NPM_INSTALL_COMMAND}
# Codex
npm i -g @openai/codex@latest
# Gemini CLI
npm i -g @google/gemini-cli@latest
# Grok Build
npm i -g @xai-official/grok@latest
# OpenCode
npm i -g opencode-ai@latest
# OpenClaw
npm i -g openclaw@latest
# Hermes
${HERMES_WINDOWS_INSTALL_COMMAND}
# Pi
npm i -g @earendil-works/pi-coding-agent@latest
# MiniMax Code
${MCODE_WINDOWS_INSTALL_COMMAND}`;

export const ONE_CLICK_INSTALL_COMMANDS = isWindows()
  ? WINDOWS_ONE_CLICK_INSTALL_COMMANDS
  : POSIX_ONE_CLICK_INSTALL_COMMANDS;

export const TOOL_DISPLAY_NAMES: Record<ToolName, string> = {
  claude: "Claude Code",
  codex: "Codex",
  gemini: "Gemini CLI",
  grok: "Grok Build",
  opencode: "OpenCode",
  openclaw: "OpenClaw",
  hermes: "Hermes",
  pi: "Pi",
  mcode: "MiniMax Code",
};

// The tool returned by the backend is a string; converge the only ToolName
// assertion and fallback here, for the upgrade confirmation dialog to display
// by tool name (avoiding an inline cast in JSX and a new closure on every
// render).
export function toolDisplayName(tool: string): string {
  return TOOL_DISPLAY_NAMES[tool as ToolName] ?? tool;
}

export const TOOL_APP_IDS: Record<ToolName, AppId> = {
  claude: "claude",
  codex: "codex",
  gemini: "gemini",
  grok: "grokbuild",
  opencode: "opencode",
  openclaw: "openclaw",
  hermes: "hermes",
  pi: "pi",
  mcode: "mcode",
};

// Tool version probing is expensive: one `--version` subprocess + one
// npm/github/pypi network request per tool. The "Apps" page unmounts when left
// and remounts every time you return; refetching everything each time would be
// pure waste. A "module-level" cache (lifetime = JS module = app session, not
// destroyed on component unmount) survives remounts: on remount, if the cache
// is still fresh (< TTL since the last full load) reuse it directly and skip
// probing; only when expired or the user clicks "Refresh" is a requery forced.
// at = completion time of the latest "full load"; single tool refreshes (shell
// switch / after upgrade) only update the data and do not reset at, so that a
// partial refresh does not extend the overall TTL.
const TOOL_VERSIONS_CACHE_TTL_MS = 10 * 60 * 1000; // 10 minutes
const EMPTY_TOOL_VERSIONS: ToolVersion[] = [];
let toolVersionRequestSequence = 0;
const latestToolVersionRequests = new Map<string, number>();

interface ToolManagementState {
  toolVersionsCache: { data: ToolVersion[]; at: number } | null;
  busyTools: ReadonlyMap<ToolName, ToolLifecycleAction>;
  pendingUpgrades: readonly PendingUpgrade[];
  batchAction: ToolLifecycleAction | null;
  /** Install distribution of each tool (path, source, multiple installs), probed once when the page opens */
  installReports: Partial<Record<ToolName, ToolInstallationReport>> | null;
}

// Installs/upgrades do not end when the settings page unmounts. Keep tasks, the
// confirmation queue and version results in the session together, so a newly
// mounted page restores progress immediately and receives the completion result
// of the original task.
let toolManagementState: ToolManagementState = {
  toolVersionsCache: null,
  busyTools: new Map(),
  pendingUpgrades: [],
  batchAction: null,
  installReports: null,
};
const toolManagementListeners = new Set<() => void>();
const getToolManagementState = () => toolManagementState;
function subscribeToolManagement(listener: () => void) {
  toolManagementListeners.add(listener);
  return () => {
    toolManagementListeners.delete(listener);
  };
}
function updateToolManagementState(update: Partial<ToolManagementState>) {
  toolManagementState = { ...toolManagementState, ...update };
  toolManagementListeners.forEach((listener) => listener());
}

// Merge probe results into the existing list by name: replace same-named
// entries, append new ones; if the list is empty, use the new results directly.
// Component state and the module cache share the same merge semantics (both
// single tool and full probes go through this function).
function mergeToolVersions(
  prev: ToolVersion[],
  updated: ToolVersion[],
): ToolVersion[] {
  if (prev.length === 0) return updated;
  const byName = new Map(updated.map((t) => [t.name, t]));
  const merged = prev.map((t) => byName.get(t.name) ?? t);
  const existing = new Set(prev.map((t) => t.name));
  for (const u of updated) {
    if (!existing.has(u.name)) merged.push(u);
  }
  return merged;
}

/**
 * When "check for app updates at startup" is on in settings, check once in the
 * background after startup (results go into the same module cache). No prompts;
 * only a dot appears on "Apps" in the sidebar.
 */
export async function checkToolUpdatesInBackground(): Promise<void> {
  const cache = toolManagementState.toolVersionsCache;
  if (cache && Date.now() - cache.at < TOOL_VERSIONS_CACHE_TTL_MS) return;
  const requestId = ++toolVersionRequestSequence;
  TOOL_NAMES.forEach((name) => latestToolVersionRequests.set(name, requestId));
  try {
    const results = await settingsApi.getToolVersions([...TOOL_NAMES]);
    const current = results.filter(
      (tool) => latestToolVersionRequests.get(tool.name) === requestId,
    );
    if (current.length === 0) return;
    const latest = toolManagementState.toolVersionsCache;
    updateToolManagementState({
      toolVersionsCache: {
        data: mergeToolVersions(latest?.data ?? [], current),
        at: Date.now(),
      },
    });
  } catch (error) {
    console.error("[useToolManagement] Background update check failed", error);
  }
}

/** Whether any of the already checked command line apps can be upgraded (does not trigger a check, only reads the cache). */
export function useToolUpdatesAvailable(): boolean {
  const { toolVersionsCache } = useSyncExternalStore(
    subscribeToolManagement,
    getToolManagementState,
  );
  return (
    toolVersionsCache?.data.some((tool) =>
      isUpdateAvailable(tool.version, tool.latest_version),
    ) ?? false
  );
}

export function useToolManagement() {
  const { t } = useTranslation();
  const {
    toolVersionsCache,
    busyTools,
    pendingUpgrades,
    batchAction,
    installReports,
  } = useSyncExternalStore(subscribeToolManagement, getToolManagementState);
  const toolVersions = toolVersionsCache?.data ?? EMPTY_TOOL_VERSIONS;
  const pendingUpgrade = pendingUpgrades[0] ?? null;
  // With a cache (even expired), show the old values first without initial
  // loading; when expired, the mount effect triggers a background recheck
  // (stale-while-revalidate). Only with no cache (first time) start from
  // loading.
  const [isLoadingTools, setIsLoadingTools] = useState(
    () => toolVersionsCache === null,
  );

  const [wslShellByTool, setWslShellByTool] = useState<
    Record<string, WslShellPreference>
  >({});
  const [loadingTools, setLoadingTools] = useState<Record<string, boolean>>({});
  // Multiple install conflict diagnosis results: stored per tool, and tools
  // with conflicts are shown under their cards. Two sources: the "Diagnose
  // install conflicts" button at the top scans all at once, or an automatic
  // follow-up diagnosis when the version did not change after upgrade.
  const [toolDiagnostics, setToolDiagnostics] = useState<
    Partial<Record<ToolName, ToolInstallation[]>>
  >({});
  const [isDiagnosingAll, setIsDiagnosingAll] = useState(false);
  // Each tool is locked independently, covering preflight, waiting for
  // confirmation, execution and version refresh. Lock the shared state
  // synchronously, to prevent repeated clicks or a remounted page from
  // submitting the same tool twice.
  const releaseTools = useCallback((toolNames: ToolName[]) => {
    if (toolNames.length === 0) return;
    const next = new Map(toolManagementState.busyTools);
    toolNames.forEach((name) => next.delete(name));
    updateToolManagementState({ busyTools: next });
  }, []);

  const toolVersionByName = useMemo(() => {
    return new Map(toolVersions.map((tool) => [tool.name, tool]));
  }, [toolVersions]);

  const updatableToolNames = useMemo(
    () =>
      TOOL_NAMES.filter((toolName) => {
        const tool = toolVersionByName.get(toolName);
        return (
          !busyTools.has(toolName) &&
          !loadingTools[toolName] &&
          !tool?.update_blocked_by_node &&
          isUpdateAvailable(tool?.version, tool?.latest_version)
        );
      }),
    [toolVersionByName, busyTools, loadingTools],
  );

  const refreshToolVersions = useCallback(
    async (
      toolNames: ToolName[],
      wslOverrides?: Record<string, WslShellPreference>,
    ): Promise<ToolVersion[]> => {
      if (toolNames.length === 0) return [];

      // Request order is preserved across component mounts; late responses of
      // the old page must not overwrite the results of later refreshes or
      // upgrades.
      const requestId = ++toolVersionRequestSequence;
      toolNames.forEach((name) =>
        latestToolVersionRequests.set(name, requestId),
      );

      // Single tool refresh uses the unified backend entry (get_tool_versions)
      // with a tool filter.
      setLoadingTools((prev) => {
        const next = { ...prev };
        for (const name of toolNames) next[name] = true;
        return next;
      });

      try {
        const updated = await settingsApi.getToolVersions(
          toolNames,
          wslOverrides,
        );
        const current = updated.filter(
          (tool) => latestToolVersionRequests.get(tool.name) === requestId,
        );
        if (current.length === 0) return [];

        // Sync into the module cache for reuse when switching tabs and
        // remounting. The timestamp keeps that of the last "full load" (a
        // single tool refresh is not a full one and does not reset the TTL);
        // with an empty cache start with at=0: 0 is the expired sentinel of
        // "full load not yet completed", ensuring that when switching away/back
        // mid-probe, a partial cache is judged expired and triggers a recheck
        // instead of half the data being reused as a complete result. The real
        // timestamp is stamped only by the finally of loadAllToolVersions.
        const cache = toolManagementState.toolVersionsCache;
        updateToolManagementState({
          toolVersionsCache: {
            data: mergeToolVersions(cache?.data ?? [], current),
            at: cache?.at ?? 0,
          },
        });

        // Return the refresh result so the caller can judge whether the version
        // was really probed (avoiding a stale closure when reading state).
        return current;
      } catch (error) {
        console.error("[useToolManagement] Failed to refresh tools", error);
        return [];
      } finally {
        setLoadingTools((prev) => {
          const next = { ...prev };
          for (const name of toolNames) {
            if (latestToolVersionRequests.get(name) === requestId) {
              next[name] = false;
            }
          }
          return next;
        });
      }
    },
    [],
  );

  const loadAllToolVersions = useCallback(
    async (options?: { force?: boolean }) => {
      const force = options?.force ?? false;
      const cache = toolManagementState.toolVersionsCache;
      // Fresh cache hit: the remount triggered by switching back to the "About"
      // tab reuses the last results directly, skipping 6 `--version`
      // subprocesses + 6 latest version network requests. Manual "Refresh"
      // passes force to bypass the cache and force a recheck.
      if (
        !force &&
        cache &&
        Date.now() - cache.at < TOOL_VERSIONS_CACHE_TTL_MS
      ) {
        setIsLoadingTools(false);
        return;
      }
      setIsLoadingTools(true);
      try {
        // Probe tool by tool concurrently: each tool merges into toolVersions
        // (and writes the module cache) as soon as it finishes and clears its
        // own loadingTools flag, so its card refreshes independently, instead
        // of showing everything only after all probes finish (the backend
        // originally awaited the 6 tools serially, adding up the total time;
        // with concurrency it shrinks to "the slowest one").
        // refreshTool-Versions already has merge by name + per-tool loading +
        // try/catch fallback built in (a single tool failure returns [] without
        // dragging down the rest), so Promise.all never rejects. Respect
        // current shell/flag overrides. After switching pages, even if the
        // cache is expired, busy tools are skipped, and the original task
        // refreshes the version after execution ends.
        await Promise.all(
          TOOL_NAMES.filter(
            (toolName) => !toolManagementState.busyTools.has(toolName),
          ).map((toolName) => refreshToolVersions([toolName], wslShellByTool)),
        );
      } finally {
        // Full probe finished: refresh the cache timestamp to now, mark "a full
        // load just completed" and reset the TTL.
        const latestCache = toolManagementState.toolVersionsCache;
        if (latestCache) {
          updateToolManagementState({
            toolVersionsCache: { ...latestCache, at: Date.now() },
          });
        }
        setIsLoadingTools(false);
      }
    },
    [wslShellByTool, refreshToolVersions],
  );

  const handleToolShellChange = async (toolName: ToolName, value: string) => {
    const wslShell = value === "auto" ? null : value;
    const nextPref: WslShellPreference = {
      ...(wslShellByTool[toolName] ?? {}),
      wslShell,
    };
    setWslShellByTool((prev) => ({ ...prev, [toolName]: nextPref }));
    await refreshToolVersions([toolName], { [toolName]: nextPref });
  };

  const handleToolShellFlagChange = async (
    toolName: ToolName,
    value: string,
  ) => {
    const wslShellFlag = value === "auto" ? null : value;
    const nextPref: WslShellPreference = {
      ...(wslShellByTool[toolName] ?? {}),
      wslShellFlag,
    };
    setWslShellByTool((prev) => ({ ...prev, [toolName]: nextPref }));
    await refreshToolVersions([toolName], { [toolName]: nextPref });
  };

  // Install distribution: path, source (npm / native / Homebrew...), whether
  // there are multiple installs. Probes this machine only, no network.
  const loadInstallations = useCallback(
    async (options?: { force?: boolean }) => {
      if (!options?.force && toolManagementState.installReports) return;
      try {
        const reports = await settingsApi.listToolInstallations([
          ...TOOL_NAMES,
        ]);
        const next: Partial<Record<ToolName, ToolInstallationReport>> = {};
        for (const report of reports) {
          next[report.tool as ToolName] = report;
        }
        updateToolManagementState({ installReports: next });
      } catch (error) {
        console.error(
          "[useToolManagement] probeToolInstallations failed",
          error,
        );
      }
    },
    [],
  );

  useEffect(() => {
    void loadAllToolVersions();
    void loadInstallations();
    // Mount-only: loadAllToolVersions is intentionally excluded to avoid
    // re-fetching all tools whenever wslShellByTool changes. Single-tool
    // refreshes are handled by refreshToolVersions in the shell/flag handlers.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const checkForUpdates = useCallback(async () => {
    await Promise.all([
      loadAllToolVersions({ force: true }),
      loadInstallations({ force: true }),
    ]);
  }, [loadAllToolVersions, loadInstallations]);

  const handleCopyInstallCommands = useCallback(async () => {
    try {
      await navigator.clipboard.writeText(ONE_CLICK_INSTALL_COMMANDS);
      toast.success(t("settings.installCommandsCopied"), { closeButton: true });
    } catch (error) {
      console.error(
        "[useToolManagement] Failed to copy install commands",
        error,
      );
      toast.error(t("settings.installCommandsCopyFailed"));
    }
  }, [t]);

  // Automatic follow-up diagnosis of a single tool after upgrade: silent
  // background run. Write the result if there is a conflict; if not, clear any
  // stale conflict display the tool may have left (the conflict may be gone
  // after an external uninstall/fix, and without clearing it the old list would
  // keep showing). No toast and no error interruption: treated differently from
  // the full diagnosis the user clicks on purpose.
  const diagnoseToolSilently = useCallback(async (toolName: ToolName) => {
    try {
      const [report] = await settingsApi.probeToolInstallations([toolName]);
      // Not getting a report means the state is unknown; it cannot be treated
      // as "no other installs".
      if (!report) return false;
      // The same report is also the path / source / "N more installs" on the
      // row: refresh it right after install and upgrade, without waiting for a
      // manual "Check for updates"
      updateToolManagementState({
        installReports: {
          ...(toolManagementState.installReports ?? {}),
          [toolName]: report,
        },
      });
      setToolDiagnostics((prev) => {
        if (report.is_conflict) {
          return { ...prev, [toolName]: report.installs };
        }
        // No conflict: clear the leftover; with no old result return the same
        // reference, to avoid a needless re-render.
        if (!(toolName in prev)) return prev;
        const next = { ...prev };
        delete next[toolName];
        return next;
      });
      return true;
    } catch (error) {
      console.error(
        `[useToolManagement] Auto-diagnose failed for ${toolName}`,
        error,
      );
      return false;
    }
  }, []);

  // Top button: diagnose all 6 tools at once, write those with conflicts into
  // their cards, and show an info toast when none conflicts. The backend
  // enumerates all installs tool by tool and judges the divergence.
  const handleDiagnoseAll = useCallback(async () => {
    setIsDiagnosingAll(true);
    try {
      const reports = await settingsApi.probeToolInstallations([...TOOL_NAMES]);
      const next: Partial<Record<ToolName, ToolInstallation[]>> = {};
      const installReports: Partial<Record<ToolName, ToolInstallationReport>> =
        {};
      let conflicts = 0;
      for (const report of reports) {
        installReports[report.tool as ToolName] = report;
        if (report.is_conflict) {
          next[report.tool as ToolName] = report.installs;
          conflicts += 1;
        }
      }
      updateToolManagementState({ installReports });
      setToolDiagnostics(next);
      if (conflicts === 0) {
        toast.info(t("settings.toolDiagnoseNoConflict"), { closeButton: true });
      } else {
        // The conflict list expands in the corresponding row (AppsPage watches
        // toolDiagnostics and expands automatically); here just say one
        // sentence
        toast.warning(
          t("settings.toolDiagnoseConflicts", { count: conflicts }),
          {
            closeButton: true,
          },
        );
      }
    } catch (error) {
      console.error("[useToolManagement] Diagnose all failed", error);
      toast.error(t("settings.toolDiagnoseFailed"), {
        description: extractErrorMessage(error) || undefined,
        closeButton: true,
      });
    } finally {
      setIsDiagnosingAll(false);
    }
  }, [t]);

  // After the necessary confirmations, each tool is submitted, refreshed and
  // unlocked independently; install writes are scheduled serially by the
  // backend.
  const executeRun = useCallback(
    async (
      toolNames: ToolName[],
      action: ToolLifecycleAction,
      wslOverrides: Record<string, WslShellPreference>,
      uninstallPlan?: ToolUninstallPlan,
    ) => {
      const isBatch = toolNames.length > 1;

      // Each tool calls the backend independently; one failure does not
      // interrupt the others. soft=true means "the command succeeded but the
      // result still needs user action" (version unchanged / cannot run /
      // uninstall to be verified), treated differently from the command itself
      // erroring (soft=false): the former is not a hard failure and the toast
      // is downgraded to warning.
      const failures: {
        toolName: ToolName;
        detail: string;
        soft: boolean;
        kind?: "notRunnable" | "versionUnchanged";
      }[] = [];
      let succeeded = 0;

      await Promise.all(
        toolNames.map(async (toolName) => {
          try {
            const previousTool = toolVersionByName.get(toolName);
            const previousVersion = previousTool?.version ?? null;
            const previousLatestVersion = previousTool?.latest_version ?? null;

            if (action === "uninstall") {
              await settingsApi.runToolLifecycleAction(
                [toolName],
                action,
                wslOverrides,
                uninstallPlan,
              );
            } else {
              await settingsApi.runToolLifecycleAction(
                [toolName],
                action,
                wslOverrides,
              );
            }
            if (action === "uninstall") {
              const nextReports = { ...toolManagementState.installReports };
              delete nextReports[toolName];
              updateToolManagementState({ installReports: nextReports });
              setToolDiagnostics((prev) => {
                const next = { ...prev };
                delete next[toolName];
                return next;
              });
            }
            // Refresh that tool's version after the silent execution really
            // ends, so the card reflects the result immediately.
            const refreshed = await refreshToolVersions(
              [toolName],
              wslOverrides,
            );
            const tool = refreshed.find((t) => t.name === toolName);
            if (action === "uninstall") {
              const diagnosed = await diagnoseToolSilently(toolName);
              const warnings: string[] = [];
              if (!tool || !diagnosed) {
                warnings.push(t("settings.toolUninstallCheckFailed"));
              }
              if (
                uninstallPlan &&
                hermesUninstallMayLeaveFiles(uninstallPlan)
              ) {
                warnings.push(t("settings.toolUninstallHermesWindowsHint"));
              }
              if (tool?.version || tool?.installed_but_broken) {
                toast.info(t("settings.toolUninstallRemaining"), {
                  description: TOOL_DISPLAY_NAMES[toolName],
                  closeButton: true,
                });
              }
              if (warnings.length > 0) {
                failures.push({
                  toolName,
                  detail: warnings.join("\n"),
                  soft: true,
                });
                return;
              }
              succeeded += 1;
              return;
            }
            if (tool?.version) {
              const latestVersion =
                tool.latest_version ?? previousLatestVersion;
              const versionUnchangedAfterUpdate =
                action === "update" &&
                Boolean(previousVersion) &&
                tool.version === previousVersion &&
                isUpdateAvailable(tool.version, latestVersion);

              if (versionUnchangedAfterUpdate) {
                // Some upstream updaters still return 0 without actually
                // changing the version. Confirm once more here with the
                // refreshed current version + latest_version, to avoid falsely
                // reporting a successful upgrade to the user.
                failures.push({
                  toolName,
                  detail: t("settings.toolActionVersionUnchanged", {
                    version: tool.version,
                    latest: latestVersion ?? t("common.unknown"),
                  }),
                  soft: true,
                  kind: "versionUnchanged",
                });
                void diagnoseToolSilently(toolName);
              } else {
                succeeded += 1;
                // Follow up with a diagnosis unconditionally after a successful
                // upgrade: an unchanged version is mostly shadowed by another
                // install, and even with a changed version another one may
                // still exist; both need the conflict display refreshed
                // (diagnoseToolSilently clears the old one automatically when
                // there is no conflict).
                if (action === "update") {
                  void diagnoseToolSilently(toolName);
                }
              }
            } else {
              // The command exit code is 0 but the version still cannot be
              // probed after refresh: mostly "installed but cannot run" (e.g.
              // openclaw requires a newer Node version). The merge in
              // refreshToolVersions has already emptied version and written the
              // backend error; here we only need to classify it as a soft
              // failure and show the reason.
              const detail =
                tool?.error?.trim() || t("settings.toolNotRunnable");
              failures.push({
                toolName,
                detail,
                soft: true,
                kind: "notRunnable",
              });
              // Installed but cannot run may also come from multiple installs;
              // automatic diagnosis helps the user locate it.
              void diagnoseToolSilently(toolName);
            }
          } catch (error) {
            const detail = extractErrorMessage(error) || String(error);
            if (detail === "TOOL_ACTION_IN_PROGRESS") {
              toast.info(t("settings.toolActionInProgress"), {
                description: t("settings.toolActionInProgressDetail", {
                  tool: TOOL_DISPLAY_NAMES[toolName],
                }),
                closeButton: true,
              });
              return;
            }
            console.error(
              `[useToolManagement] Failed to run tool action for ${toolName}`,
              error,
            );
            failures.push({ toolName, detail, soft: false });
          } finally {
            releaseTools([toolName]);
          }
        }),
      );

      const actionLabel =
        action === "install"
          ? t("settings.toolInstall")
          : action === "uninstall"
            ? t("settings.toolUninstall")
            : t("settings.toolUpdate");

      if (failures.length === 0) {
        if (succeeded > 0) {
          toast.success(
            t("settings.toolActionDone", {
              count: succeeded,
              action: actionLabel,
            }),
            { closeButton: true },
          );
        }
        return;
      }

      // In batch scenarios take only the last line of each failure's error
      // (most relevant); in single tool scenarios give full details.
      const lastLine = (text: string) => {
        const lines = text.trim().split("\n").filter(Boolean);
        return lines[lines.length - 1] ?? text;
      };
      const failureDescription = isBatch
        ? failures
            .map(
              (f) => `${TOOL_DISPLAY_NAMES[f.toolName]}: ${lastLine(f.detail)}`,
            )
            .join("\n")
        : failures[0]?.detail;

      const hardFailures = failures.filter((f) => !f.soft);
      const allSoftVersionUnchanged =
        failures.length > 0 &&
        failures.every((f) => f.soft && f.kind === "versionUnchanged");

      if (succeeded === 0 && hardFailures.length === 0) {
        // All commands succeeded but the results need user action (version
        // unchanged / cannot run / uninstall to be verified) → downgrade to
        // warning and explain why.
        toast.warning(
          action === "uninstall"
            ? t("settings.toolUninstallWarningTitle")
            : allSoftVersionUnchanged
              ? t("settings.toolActionVersionUnchangedTitle")
              : t("settings.toolActionInstalledNotRunnable"),
          {
            description: failureDescription || undefined,
            closeButton: true,
          },
        );
      } else if (succeeded === 0) {
        toast.error(
          t(
            action === "uninstall"
              ? "settings.toolUninstallFailed"
              : "settings.toolActionFailed",
          ),
          {
            description: failureDescription || undefined,
            closeButton: true,
          },
        );
      } else {
        // Partial success: summarize the success and failure counts with a
        // warning, listing the failed tools in the details.
        toast.warning(
          t("settings.toolActionPartial", {
            succeeded,
            failed: failures.length,
            action: actionLabel,
          }),
          { description: failureDescription || undefined, closeButton: true },
        );
      }
    },
    [
      t,
      toolVersionByName,
      refreshToolVersions,
      diagnoseToolSilently,
      releaseTools,
    ],
  );

  // Single upgrade and upgrade all share the per-tool locking entry,
  // automatically skipping tools already being processed.
  const handleRunToolAction = useCallback(
    async (
      requestedTools: ToolName[],
      action: ToolLifecycleAction,
      options?: { fromBatchEntry?: boolean; uninstallPlan?: ToolUninstallPlan },
    ) => {
      const toolNames = requestedTools.filter(
        (name) => !toolManagementState.busyTools.has(name),
      );
      if (toolNames.length === 0) return;
      // Confirmation may happen on a remounted page; both execution and result
      // refresh use the parameter snapshot taken at submit time.
      const wslOverrides = Object.fromEntries(
        Object.entries(wslShellByTool).map(([name, pref]) => [
          name,
          { ...pref },
        ]),
      );
      updateToolManagementState({
        busyTools: new Map([
          ...toolManagementState.busyTools,
          ...toolNames.map((name) => [name, action] as const),
        ]),
      });
      // Once the lock is handed to executeRun or the confirmation queue, they
      // are responsible for releasing it; the entry only releases tools not
      // handed over.
      let toolsToRelease = toolNames;
      // Upgrade all shows progress during preflight and execution even if only
      // one tool remains.
      const fromBatchEntry = options?.fromBatchEntry ?? false;
      if (fromBatchEntry) {
        updateToolManagementState({ batchAction: action });
      }
      try {
        if (action === "install" || action === "uninstall") {
          toolsToRelease = [];
          await executeRun(
            toolNames,
            action,
            wslOverrides,
            options?.uninstallPlan,
          );
          return;
        }
        let reports: ToolInstallationReport[];
        try {
          reports = await settingsApi.probeToolInstallations(toolNames);
        } catch (error) {
          // A probe failure should not block the upgrade: fall back to
          // executing directly (equivalent to the old behavior).
          console.error(
            "[useToolManagement] probeToolInstallations failed",
            error,
          );
          toolsToRelease = [];
          await executeRun(toolNames, action, wslOverrides);
          return;
        }
        // Do not upgrade native installs whose install channel cannot be
        // recognized (winget / Scoop / manually downloaded binaries, etc.):
        // falling back to npm would only install another npm copy (#7650). Skip
        // them and suggest upgrading the original way; the rest proceed as
        // usual.
        const unmanaged = reports.filter((r) => r.unmanaged);
        if (unmanaged.length > 0) {
          toast.warning(t("settings.toolUpgradeUnmanagedTitle"), {
            description: unmanaged
              .map((r) =>
                t("settings.toolUpgradeUnmanagedDetail", {
                  tool: toolDisplayName(r.tool),
                  path:
                    (r.installs.find((i) => i.is_path_default) ?? r.installs[0])
                      ?.path ?? "",
                }),
              )
              .join("\n"),
            closeButton: true,
          });
        }
        const runnableTools = toolNames.filter(
          (name) => !unmanaged.some((r) => r.tool === name),
        );
        if (runnableTools.length === 0) return;
        toolsToRelease = toolNames.filter(
          (name) => !runnableTools.includes(name),
        );
        const needConfirm = reports.filter(
          (r) => r.needs_confirmation && !r.unmanaged,
        );
        if (needConfirm.length === 0) {
          await executeRun(runnableTools, action, wslOverrides);
          return;
        }
        // Confirmations from concurrent probes are queued in arrival order, and
        // can still be confirmed or cancelled after switching pages.
        updateToolManagementState({
          pendingUpgrades: [
            ...toolManagementState.pendingUpgrades,
            {
              toolNames: runnableTools,
              plans: needConfirm,
              fromBatchEntry,
              wslShellByTool: wslOverrides,
            },
          ],
        });
      } finally {
        if (fromBatchEntry) {
          updateToolManagementState({ batchAction: null });
        }
        releaseTools(toolsToRelease);
      }
    },
    [executeRun, releaseTools, t, wslShellByTool],
  );

  const handleConfirmUpgrade = useCallback(() => {
    if (
      !pendingUpgrade ||
      toolManagementState.pendingUpgrades[0] !== pendingUpgrade
    )
      return;
    updateToolManagementState({
      pendingUpgrades: toolManagementState.pendingUpgrades.slice(1),
    });
    const {
      toolNames,
      fromBatchEntry,
      wslShellByTool: wslOverrides,
    } = pendingUpgrade;
    if (fromBatchEntry) {
      updateToolManagementState({ batchAction: "update" });
    }
    void executeRun(toolNames, "update", wslOverrides).finally(() => {
      if (fromBatchEntry) {
        updateToolManagementState({ batchAction: null });
      }
    });
  }, [pendingUpgrade, executeRun]);

  const handleCancelUpgrade = useCallback(() => {
    if (
      !pendingUpgrade ||
      toolManagementState.pendingUpgrades[0] !== pendingUpgrade
    )
      return;
    updateToolManagementState({
      pendingUpgrades: toolManagementState.pendingUpgrades.slice(1),
    });
    releaseTools(pendingUpgrade.toolNames);
  }, [pendingUpgrade, releaseTools]);

  // Full refresh and diagnosis still wait for upgrades to finish; each tool's
  // actions are affected only by its own busy state.
  const isAnyBusy = busyTools.size > 0;
  // Time the last full check completed; 0 means a full check has not run yet
  const lastCheckedAt =
    toolVersionsCache && toolVersionsCache.at > 0 ? toolVersionsCache.at : null;

  return {
    toolVersionByName,
    installReports,
    isLoadingTools,
    loadingTools,
    busyTools,
    batchAction,
    pendingUpgrade,
    updatableToolNames,
    toolDiagnostics,
    isDiagnosingAll,
    isAnyBusy,
    lastCheckedAt,
    wslShellByTool,
    checkForUpdates,
    handleToolShellChange,
    handleToolShellFlagChange,
    handleDiagnoseAll,
    handleRunToolAction,
    handleConfirmUpgrade,
    handleCancelUpgrade,
    handleCopyInstallCommands,
  };
}

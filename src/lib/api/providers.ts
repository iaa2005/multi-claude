import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  Provider,
  ProviderMeta,
  UniversalProvider,
  UniversalProvidersMap,
} from "@/types";
import type { AppId } from "./types";

export interface ProviderSortUpdate {
  id: string;
  sortIndex: number;
}

export interface ProviderSwitchEvent {
  appType: AppId;
  providerId: string;
}

export interface SwitchResult {
  warnings: string[];
}

export interface OpenTerminalOptions {
  cwd?: string;
}

export interface ClaudeDesktopStatus {
  supported: boolean;
  configured: boolean;
  appliedId?: string | null;
  profilePath?: string | null;
  configLibraryPath?: string | null;
  mode?: "direct" | "proxy" | null;
  expectedBaseUrl?: string | null;
  actualBaseUrl?: string | null;
  proxyRunning: boolean;
  staleRawModels: boolean;
  missingRouteMappings: boolean;
  gatewayTokenConfigured: boolean;
}

/** What to do on editor save when a key in live was changed by another program during editing. */
export type EditorConflictPolicy = "refuse" | "keepMine" | "keepTheirs";

/** Submitted with the provider on editor save: the full config shown on opening, for three-way comparison. */
export interface ProviderEditorSave {
  base: Record<string, unknown>;
  /** Add dialog: the draft (preset or template) projected into `base`. The backend uses it to distinguish fields that come with the preset from those brought in from live. */
  draft?: Record<string, unknown>;
  onConflict?: EditorConflictPolicy;
}

/** Fields saved in the row but not taking effect on switching. */
export interface ProviderEditorInactiveField {
  path: string[];
  value: unknown;
}

/** Content shown in the JSON at the bottom of the editor: what the config file will look like after switching to this provider. */
export interface ProviderEditorView {
  settings: Record<string, unknown>;
  inactive: ProviderEditorInactiveField[];
}

export interface ClaudeDesktopDefaultRoute {
  routeId: string;
  envKey: string;
  supports1m: boolean;
}

export const providersApi = {
  async getAll(appId: AppId): Promise<Record<string, Provider>> {
    return await invoke("get_providers", { app: appId });
  },

  async getCurrent(appId: AppId): Promise<string> {
    return await invoke("get_current_provider", { app: appId });
  },

  async add(
    provider: Provider,
    appId: AppId,
    addToLive?: boolean,
    editorSave?: ProviderEditorSave,
  ): Promise<boolean> {
    return await invoke("add_provider", {
      provider,
      app: appId,
      addToLive,
      ...(editorSave ? { editorSave } : {}),
    });
  },

  async update(
    provider: Provider,
    appId: AppId,
    originalId?: string,
    editorSave?: ProviderEditorSave,
  ): Promise<boolean> {
    return await invoke("update_provider", {
      provider,
      app: appId,
      originalId,
      ...(editorSave ? { editorSave } : {}),
    });
  },

  /**
   * Editor display content for switching apps. Pass `providerId` when editing
   * an existing provider: the backend recognizes the official card from the row
   * in the database. `meta` keeps the authentication and protocol identity of
   * providers such as Codex Copilot; when adding, take the current preset.
   */
  async getEditorView(
    appId: AppId,
    settingsConfig: Record<string, unknown>,
    category?: string,
    providerId?: string,
    meta?: ProviderMeta,
  ): Promise<ProviderEditorView> {
    return await invoke("get_provider_editor_view", {
      app: appId,
      settingsConfig,
      ...(category ? { category } : {}),
      ...(providerId ? { providerId } : {}),
      ...(meta ? { meta } : {}),
    });
  },

  async delete(id: string, appId: AppId): Promise<boolean> {
    return await invoke("delete_provider", { id, app: appId });
  },

  /**
   * Remove provider from live config only (for additive mode apps like OpenCode)
   * Does NOT delete from database - provider remains in the list
   */
  async removeFromLiveConfig(id: string, appId: AppId): Promise<boolean> {
    return await invoke("remove_provider_from_live_config", { id, app: appId });
  },

  async switch(id: string, appId: AppId): Promise<SwitchResult> {
    return await invoke("switch_provider", { id, app: appId });
  },

  async importDefault(appId: AppId): Promise<boolean> {
    return await invoke("import_default_config", { app: appId });
  },

  async importClaudeDesktopFromClaude(): Promise<number> {
    return await invoke("import_claude_desktop_providers_from_claude");
  },

  async ensureClaudeDesktopOfficialProvider(): Promise<boolean> {
    return await invoke("ensure_claude_desktop_official_provider");
  },

  async ensureCodexOfficialProvider(): Promise<boolean> {
    return await invoke("ensure_codex_official_provider");
  },

  async ensureGrokBuildOfficialProvider(): Promise<boolean> {
    return await invoke("ensure_grokbuild_official_provider");
  },

  async getClaudeDesktopStatus(): Promise<ClaudeDesktopStatus> {
    return await invoke("get_claude_desktop_status");
  },

  async getClaudeDesktopDefaultRoutes(): Promise<ClaudeDesktopDefaultRoute[]> {
    return await invoke("get_claude_desktop_default_routes");
  },

  async updateTrayMenu(): Promise<boolean> {
    return await invoke("update_tray_menu");
  },

  async updateSortOrder(
    updates: ProviderSortUpdate[],
    appId: AppId,
  ): Promise<boolean> {
    return await invoke("update_providers_sort_order", { updates, app: appId });
  },

  async onSwitched(
    handler: (event: ProviderSwitchEvent) => void,
  ): Promise<UnlistenFn> {
    return await listen("provider-switched", (event) => {
      const payload = event.payload as ProviderSwitchEvent;
      handler(payload);
    });
  },

  /**
   * Open a terminal for the specified provider
   * A terminal can be opened for any provider, not only the currently active
   * one
   * The terminal uses that provider's specific API config and doesn't affect
   * global settings
   */
  async openTerminal(
    providerId: string,
    appId: AppId,
    options?: OpenTerminalOptions,
  ): Promise<boolean> {
    const { cwd } = options ?? {};
    return await invoke("open_provider_terminal", {
      providerId,
      app: appId,
      cwd,
    });
  },

  /**
   * Import providers from the OpenCode live config into the database
   * OpenCode-specific: because of additive mode, the user may already have
   * providers configured in opencode.json
   */
  async importOpenCodeFromLive(): Promise<number> {
    return await invoke("import_opencode_providers_from_live");
  },

  /**
   * Get the list of provider IDs in the OpenCode live config
   * Used by the frontend to determine whether a provider has been added to
   * opencode.json
   */
  async getOpenCodeLiveProviderIds(): Promise<string[]> {
    return await invoke("get_opencode_live_provider_ids");
  },

  /**
   * Get the list of provider IDs in the OpenClaw live config
   * Used by the frontend to determine whether a provider has been added to
   * openclaw.json
   */
  async getOpenClawLiveProviderIds(): Promise<string[]> {
    return await invoke("get_openclaw_live_provider_ids");
  },

  /**
   * Get the list of provider IDs in the Hermes live config
   * Used by the frontend to determine whether a provider has been added to the
   * Hermes config
   */
  async getHermesLiveProviderIds(): Promise<string[]> {
    return await invoke("get_hermes_live_provider_ids");
  },

  /**
   * Import providers from the OpenClaw live config into the database
   * OpenClaw-specific: because of additive mode, the user may already have
   * providers configured in openclaw.json
   */
  async importOpenClawFromLive(): Promise<number> {
    return await invoke("import_openclaw_providers_from_live");
  },

  /**
   * Import providers from the Hermes live config into the database
   * Hermes-specific: because of additive mode, the user may already have
   * providers configured in the Hermes config
   */
  async importHermesFromLive(): Promise<number> {
    return await invoke("import_hermes_providers_from_live");
  },
};

// ============================================================================
// Universal Provider API
// ============================================================================

export const universalProvidersApi = {
  /**
   * Get all universal providers
   */
  async getAll(): Promise<UniversalProvidersMap> {
    return await invoke("get_universal_providers");
  },

  /**
   * Get a single universal provider
   */
  async get(id: string): Promise<UniversalProvider | null> {
    return await invoke("get_universal_provider", { id });
  },

  /**
   * Add or update a universal provider
   */
  async upsert(provider: UniversalProvider): Promise<boolean> {
    return await invoke("upsert_universal_provider", { provider });
  },

  /**
   * Delete a universal provider
   */
  async delete(id: string): Promise<boolean> {
    return await invoke("delete_universal_provider", { id });
  },

  /**
   * Manually sync a universal provider to the apps
   */
  async sync(id: string): Promise<boolean> {
    return await invoke("sync_universal_provider", { id });
  },
};

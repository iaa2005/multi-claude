export type ProviderCategory =
  | "official" // Official
  | "cn_official" // Official open source (formerly "国产官方" (domestic official))
  | "cloud_provider" // Cloud service providers (AWS Bedrock etc.)
  | "aggregator" // Aggregator sites
  | "third_party" // Third-party providers
  | "custom" // Custom
  | "omo" // Oh My OpenCode
  | "omo-slim"; // Oh My OpenCode Slim

export interface Provider {
  id: string;
  name: string;
  settingsConfig: Record<string, any>; // App config object: settings.json for Claude; { auth, config } for Codex
  websiteUrl?: string;
  // New: provider category (for differentiated hints/capability switches)
  category?: ProviderCategory;
  createdAt?: number; // Added timestamp (milliseconds)
  sortIndex?: number; // Sort index (for custom drag ordering)
  // Notes
  notes?: string;
  // New: whether a commercial partner
  isPartner?: boolean;
  // Optional: provider metadata (stored only in ~/.multiclaude/config.json, not
  // written to the live config)
  meta?: ProviderMeta;
  // Icon config
  icon?: string; // Icon name (e.g. "openai", "anthropic")
  iconColor?: string; // Icon color (hex format, e.g. "#00A67E")
  // Whether it is in the failover queue
  inFailoverQueue?: boolean;
}

export interface AppConfig {
  providers: Record<string, Provider>;
  current: string;
}

// Custom endpoint config
export interface CustomEndpoint {
  url: string;
  addedAt: number;
  lastUsed?: number;
}

// Endpoint candidates (for the endpoint speed test popup)
export interface EndpointCandidate {
  id?: string;
  url: string;
  isCustom?: boolean;
}

import type { TemplateType } from "./config/constants";

// Usage query script config
export interface UsageScript {
  enabled: boolean; // Whether usage query is enabled
  language: "javascript"; // Script language
  code: string; // Script code (JSON format config)
  timeout?: number; // Timeout (seconds, default 10)
  templateType?: TemplateType; // Template type (used by the backend to decide validation rules)
  apiKey?: string; // API Key dedicated to usage queries (used by the generic template)
  baseUrl?: string; // Base URL dedicated to usage queries (used by the generic and NewAPI templates)
  accessToken?: string; // Access token (used by the NewAPI template)
  userId?: string; // User ID (used by the NewAPI template)
  accessKeyId?: string; // Volcengine Ark AccessKey ID (for signing usage queries, separate from the inference Key)
  secretAccessKey?: string; // Volcengine Ark SecretAccessKey
  teamOrganizationId?: string; // Zhipu team plan organization ID (request header bigmodel-organization)
  teamProjectId?: string; // Zhipu team plan project ID (request header bigmodel-project)
  codingPlanProvider?: string; // Coding Plan provider identifier (e.g. "kimi", "zhipu", "minimax")
  autoQueryInterval?: number; // Auto query interval (unit: minutes, 0 means disabled)
  autoIntervalMinutes?: number; // Auto query interval (minutes) - alias field
  request?: {
    // Request config
    url?: string; // Request URL
    method?: string; // HTTP method
    headers?: Record<string, string>; // Request headers
    body?: any; // Request body
  };
}

const DEFAULT_USAGE_SCRIPT: UsageScript = {
  enabled: false,
  language: "javascript",
  code: "",
  timeout: 10,
  autoQueryInterval: 5,
};

export function createUsageScript(
  overrides?: Partial<UsageScript>,
): UsageScript {
  return { ...DEFAULT_USAGE_SCRIPT, ...overrides };
}

// Usage data of a single plan
export interface UsageData {
  planName?: string; // Plan name (optional)
  extra?: string; // Extension field for freely adding text to display (optional)
  isValid?: boolean; // Whether the plan is valid (optional)
  invalidMessage?: string; // Reason for invalidity (optional, shown when isValid is false)
  total?: number; // Total quota (optional)
  used?: number; // Used quota (optional)
  remaining?: number; // Remaining quota (optional)
  unit?: string; // Unit (optional)
}

// Usage query result (supports multiple plans)
export interface UsageResult {
  success: boolean;
  data?: UsageData[]; // Changed to an array, supporting returning multiple plans
  error?: string;
}

export type AuthBindingSource = "provider_config" | "managed_account";

export interface AuthBinding {
  source: AuthBindingSource;
  authProvider?: string;
  accountId?: string;
}

export interface ClaudeDesktopModelRoute {
  model: string;
  labelOverride?: string;
  supports1m?: boolean;
  // The upstream model's real window (in tokens); when not set, only supports1m
  // is looked at
  contextWindow?: number;
}

export type CodexChatThinkingParam =
  | "none"
  | "thinking"
  | "enable_thinking"
  | "reasoning_split";

export type CodexChatEffortParam =
  | "none"
  | "reasoning_effort"
  // OpenRouter native normalized object reasoning:{effort} (distinct from the
  // top-level OpenAI alias reasoning_effort)
  | "reasoning.effort";

export type CodexChatEffortValueMode =
  | "passthrough"
  | "low_high"
  | "deepseek"
  // OpenRouter effort enum xhigh|high|medium|low|minimal (no max; max is
  // clamped to xhigh)
  | "openrouter"
  // OpenCode Zen gateway: legal tiers per model, see reasoningLevels of the
  // modelCatalog entries (mirrors models.dev); the proxy conversion layer looks
  // up the table by request model and clamps, and without a table does not send
  // the effort field
  | "zen";

export type CodexChatReasoningOutputFormat =
  | "auto"
  | "reasoning_content"
  | "reasoning"
  | "reasoning_details"
  | "think_tags";

export interface CodexChatReasoning {
  supportsThinking?: boolean;
  supportsEffort?: boolean;
  thinkingParam?: CodexChatThinkingParam;
  effortParam?: CodexChatEffortParam;
  effortValueMode?: CodexChatEffortValueMode;
  // Declarative field: marks where the upstream returns reasoning. Current
  // extraction exhausts the fields and does not read this value (think_tags not
  // yet wired up).
  outputFormat?: CodexChatReasoningOutputFormat;
}

export type PromptCacheRoutingMode = "auto" | "enabled" | "disabled";

export interface LocalProxyRequestOverrides {
  headers?: Record<string, string>;
  body?: Record<string, unknown>;
}

// Provider metadata (field names consistent with the backend, keeping
// snake_case)
export interface ProviderMeta {
  // Custom endpoints: keyed by URL, the value is the endpoint info
  custom_endpoints?: Record<string, CustomEndpoint>;
  // Whether to apply the common config snippet on switch/sync to live
  commonConfigEnabled?: boolean;
  // Claude Desktop 3P config write mode
  claudeDesktopMode?: "direct" | "proxy";
  // Claude Desktop local routing mode: Claude-safe route -> upstream model
  claudeDesktopModelRoutes?: Record<string, ClaudeDesktopModelRoute>;
  // Usage query script config
  usage_script?: UsageScript;
  // Endpoint management: automatically select the best endpoint after speed
  // testing
  endpointAutoSelect?: boolean;
  // Whether an official partner
  isPartner?: boolean;
  // Partner promotion key (used by the backend to identify PackyCode etc.)
  partnerPromotionKey?: string;
  // API format (used by Claude / Codex providers)
  // - "anthropic": native Anthropic Messages API format, passed through
  //   directly
  // - "openai_chat": OpenAI Chat Completions format, needs format conversion
  // - "openai_responses": OpenAI Responses API format, needs format conversion
  // - "gemini_native": Gemini Native generateContent API format, needs format
  //   conversion
  apiFormat?:
    | "anthropic"
    | "openai_chat"
    | "openai_responses"
    | "gemini_native";
  // Managed Codex Copilot uses this instead of apiFormat. Missing/unknown means auto.
  // Keep the raw string so selections from newer versions survive an edit/save.
  codexCopilotApiFormat?: string;
  // Generic auth binding
  authBinding?: AuthBinding;
  // Claude auth field name
  apiKeyField?: ClaudeApiKeyField;
  // Whether to treat base_url as a full API endpoint (the proxy uses this URL
  // directly without appending a path)
  isFullUrl?: boolean;
  // Prompt cache key for OpenAI Responses-compatible endpoints (improves cache hit rate)
  promptCacheKey?: string;
  // Session-based prompt-cache routing for Codex Responses -> Chat conversions.
  // auto enables only for known-compatible upstreams; enabled/disabled are user overrides.
  promptCacheRouting?: PromptCacheRoutingMode;
  // Codex OAuth FAST mode: injects service_tier="priority" on ChatGPT Codex requests
  codexFastMode?: boolean;
  // Codex Responses -> Chat Completions reasoning capability metadata
  codexChatReasoning?: CodexChatReasoning;
  // Codex → Anthropic path: emulate the Claude Code client (disabled by default; only an explicit true enables it)
  impersonateClaudeCode?: boolean;
  // Codex → Anthropic path: override the Anthropic max_tokens (output ceiling).
  // Codex does not forward model_max_output_tokens in the request body; without
  // this the path falls back to a conservative 8192 default, which can truncate
  // long/thinking-heavy responses. When set (>0) it takes precedence over the
  // request value and the default.
  maxOutputTokens?: number;
  // Custom User-Agent for local proxy routing. Only applied by the local proxy.
  customUserAgent?: string;
  // Local proxy request overrides. Only applied by the local proxy after route transforms.
  localProxyRequestOverrides?: LocalProxyRequestOverrides;
  // Whether this provider is currently projected into an additive app's live config.
  liveConfigManaged?: boolean;
  // Source format is needed for package-less OpenCode built-in overrides.
  opencodeConfigFormat?: "v1" | "v2";
  // Provider type (for identifying special providers such as Copilot)
  providerType?: string;
  // Account ID associated with GitHub Copilot (old field, kept for compatible
  // reading)
  githubAccountId?: string;
  // Models this Claude Code provider publishes in Stack mode; when absent
  // publish by the model mapping, an empty list publishes nothing
  stackModels?: ClaudeStackModel[];
}

// One model published by a Claude Code provider in Stack mode
export interface ClaudeStackModel {
  // Model name sent upstream (without the 1M mark)
  model: string;
  // Display name in the picker; uses the model name when absent
  displayName?: string;
  // The upstream has a 1M window
  oneM?: boolean;
  // The upstream's real window (in tokens); if filled it takes precedence,
  // otherwise look at oneM
  contextWindow?: number;
}

// Skill sync method
export type SkillSyncMethod = "auto" | "symlink" | "copy";

// Skill storage location
export type SkillStorageLocation = "cc_switch" | "unified";

// Claude API format type
// - "anthropic": native Anthropic Messages API format, passed through directly
// - "openai_chat": OpenAI Chat Completions format, needs format conversion
// - "openai_responses": OpenAI Responses API format, needs format conversion
// - "gemini_native": Gemini Native generateContent API format, needs format
//   conversion
export type ClaudeApiFormat =
  | "anthropic"
  | "openai_chat"
  | "openai_responses"
  | "gemini_native";

// Codex API format type
// - "openai_responses": OpenAI Responses API format, passed through directly
// - "openai_chat": OpenAI Chat Completions format, needs local routing
//   conversion
// - "anthropic": native Anthropic Messages format, needs local routing to
//   convert to Responses
export type CodexApiFormat = "openai_responses" | "openai_chat" | "anthropic";

export type CodexCopilotApiFormat = "auto" | "openai_responses" | "openai_chat";

export interface CodexCatalogModel {
  model: string;
  displayName?: string;
  contextWindow?: string | number;
  // Hidden provider capability metadata for the generated model catalog.
  // supportsParallelToolCalls is native-profile-only; inputModalities wins over
  // automatic text-only model detection for every profile.
  supportsParallelToolCalls?: boolean;
  inputModalities?: string[];
  // Vendor's OFFICIAL base_instructions (model identity / system preamble).
  // Codex requires this field in every catalog entry; when omitted the backend
  // falls back to a neutral default. e.g. MiMo "developed by Xiaomi".
  baseInstructions?: string;
  // Per-model reasoning effort levels exposed in the generated Codex catalog
  // (e.g. ["none", "low", "medium", "high", "xhigh", "max"]). When omitted the
  // backend keeps the template's conservative none/high default.
  reasoningLevels?: string[];
  // Per-model default reasoning effort. Only meaningful together with
  // reasoningLevels; when omitted the backend keeps the template default if it
  // is still in the list, otherwise the highest declared level.
  defaultReasoningLevel?: string;
}

// Claude auth field type
export type ClaudeApiKeyField = "ANTHROPIC_AUTH_TOKEN" | "ANTHROPIC_API_KEY";

// App config shown on the main page
export interface VisibleApps {
  claude: boolean;
  "claude-desktop": boolean;
  "claude-science": boolean;
  codex: boolean;
  gemini: boolean;
  grokbuild: boolean;
  opencode: boolean;
  openclaw: boolean;
  hermes: boolean;
  pi: boolean;
  mcode: boolean;
}

// WebDAV sync status
export interface WebDavSyncStatus {
  lastSyncAt?: number | null;
  lastError?: string | null;
  lastErrorSource?: string | null;
  lastRemoteEtag?: string | null;
  lastLocalManifestHash?: string | null;
  lastRemoteManifestHash?: string | null;
}

// WebDAV sync config
export interface WebDavSyncSettings {
  enabled?: boolean;
  autoSync?: boolean;
  baseUrl?: string;
  username?: string;
  password?: string;
  remoteRoot?: string;
  profile?: string;
  status?: WebDavSyncStatus;
}

// S3 sync config
export interface S3SyncSettings {
  enabled?: boolean;
  autoSync?: boolean;
  region?: string;
  bucket?: string;
  accessKeyId?: string;
  secretAccessKey?: string;
  endpoint?: string;
  remoteRoot?: string;
  profile?: string;
  status?: WebDavSyncStatus;
}

export type RemoteSnapshotLayout = "current" | "legacy";

// Remote snapshot info (preview before download)
export interface RemoteSnapshotInfo {
  deviceName: string;
  createdAt: string;
  snapshotId: string;
  version: number;
  protocolVersion: number;
  dbCompatVersion?: number | null;
  compatible: boolean;
  artifacts: string[];
  layout: RemoteSnapshotLayout;
  remotePath: string;
}

// App settings type (for the settings dialog and Tauri API). Stored in the
// local ~/.multiclaude/settings.json, not synced with the database
export interface Settings {
  // ===== Device-level UI settings =====
  // Whether to show an icon in the system tray (macOS menu bar)
  showInTray: boolean;
  // Whether clicking the close button minimizes to tray instead of closing the
  // app
  minimizeToTrayOnClose: boolean;
  // Whether to enable app-level window control buttons
  // (minimize/maximize/close)
  useAppWindowControls?: boolean;
  // Enable Claude plugin integration (writes primaryApiKey in
  // ~/.claude/config.json)
  enableClaudePluginIntegration?: boolean;
  // Skip the Claude Code first-install confirmation (writes
  // hasCompletedOnboarding in ~/.claude.json)
  skipClaudeOnboarding?: boolean;
  // Whether to launch at startup
  launchOnStartup?: boolean;
  // Silent start (do not show the main window at program startup)
  silentStartup?: boolean;
  // Whether to enable the main page local proxy feature (off by default)
  enableLocalProxy?: boolean;
  // Whether to show the Stack mode switch on the main page (off by default).
  // Mutually exclusive with enableLocalProxy, affects only Claude Code and
  // Codex
  enableStackMode?: boolean;
  // User has confirmed the local proxy first-run notice
  proxyConfirmed?: boolean;
  // User has confirmed the usage query first-run notice
  usageConfirmed?: boolean;
  usageDashboardRefreshIntervalMs?: number;
  // Session usage auto scan switch (on by default = automatic mode; when off,
  // session logs are scanned only on manual sync; proxy accounting is
  // unaffected)
  sessionAutoSyncEnabled?: boolean;
  // Whether to show the failover toggle independently on the main page
  enableFailoverToggle?: boolean;
  // Whether to show the project profile switcher on the main page header
  showProfileSwitcher?: boolean;
  // Show the search button in the provider page header (on by default; ⌘F still
  // works when off)
  showProviderSearch?: boolean;
  // Check at startup whether installed command line apps have new versions (off
  // by default)
  checkToolUpdatesOnStartup?: boolean;
  // Preserve Codex ChatGPT login in auth.json when switching third-party providers
  preserveCodexOfficialAuthOnSwitch?: boolean;
  // Run official Codex under the shared "custom" provider id so future
  // sessions share one resume-history bucket with third-party providers
  unifyCodexSessionHistory?: boolean;
  // User opted in (enable dialog checkbox) to migrate existing official sessions
  unifyCodexMigrateExisting?: boolean;
  // Codex aggregation: every catalog row uses the classic (v1) sub-agent tools,
  // so a sub-agent on another provider can read its task (off by default)
  codexStackClassicSubagents?: boolean;
  // User has confirmed the failover toggle first-run notice
  failoverConfirmed?: boolean;
  // User has confirmed the first-run welcome notice
  firstRunNoticeConfirmed?: boolean;
  // User has confirmed the one-time "new layout" dialog shown to upgrading users
  newLayoutNoticeConfirmed?: boolean;
  // Highest app version whose "what's new" summary the user has seen on this device
  whatsNewSeenVersion?: string;
  // User has confirmed the auto-sync traffic warning
  autoSyncConfirmed?: boolean;
  // User has confirmed the common config first-run notice
  commonConfigConfirmed?: boolean;
  // Preferred language (optional, default Chinese)
  language?: "en" | "zh" | "zh-TW" | "ja" | "tr" | "ru";
  // Whether the per-tier quota percentage shows remaining or used (remaining by
  // default; balance and Credits unaffected)
  quotaDisplay?: "left" | "used";

  // Apps shown on the main page (all shown by default)
  visibleApps?: VisibleApps;

  // ===== Device-level directory overrides =====
  // Override the Claude Code config directory (optional)
  claudeConfigDir?: string;
  // Override the Codex config directory (optional)
  codexConfigDir?: string;
  // Override the Gemini config directory (optional)
  geminiConfigDir?: string;
  // Override the Grok Build config directory (optional)
  grokConfigDir?: string;
  // Override the OpenCode config directory (optional)
  opencodeConfigDir?: string;
  // Override the OpenClaw config directory (optional)
  openclawConfigDir?: string;
  // Override the Hermes config directory (optional)
  hermesConfigDir?: string;
  // Override the Pi agent config directory (optional)
  piConfigDir?: string;

  // ===== Current provider IDs (device level) =====
  // Current Claude provider ID (takes precedence over the database is_current)
  currentProviderClaude?: string;
  // Current Claude Desktop provider ID (takes precedence over the database
  // is_current)
  currentProviderClaudeDesktop?: string;
  // Current Codex provider ID (takes precedence over the database is_current)
  currentProviderCodex?: string;
  // Current Gemini provider ID (takes precedence over the database is_current)
  currentProviderGemini?: string;

  // ===== Skill sync settings =====
  // Skill sync method: auto (default, prefers symlink), symlink, copy
  skillSyncMethod?: SkillSyncMethod;
  // Skill storage location: cc_switch (default) or unified (~/.agents/skills/)
  skillStorageLocation?: SkillStorageLocation;

  // ===== WebDAV v2 sync settings =====
  webdavSync?: WebDavSyncSettings;

  // ===== S3 sync settings =====
  s3Sync?: S3SyncSettings;

  // ===== Backup policy settings =====
  // Auto-backup interval in hours (0=disabled, default 24)
  backupIntervalHours?: number;
  // Maximum backup files to retain (default 10)
  backupRetainCount?: number;

  // ===== Terminal settings =====
  // Preferred terminal app (optional, uses the system default terminal by
  // default) macOS: "terminal" | "iterm2" | "warp" | "alacritty" | "kitty" |
  // "ghostty" | "otty" | "wezterm" | "kaku"
  // Windows: "cmd" | "powershell" | "wt"
  // Linux: "gnome-terminal" | "konsole" | "xfce4-terminal" | "alacritty" |
  // "kitty" | "ghostty"
  preferredTerminal?: string;

  // ===== Local auto-migration state =====
  localMigrations?: {
    codexThirdPartyHistoryProviderBucketV1?: {
      completedAt: string;
      targetProviderId: string;
      sourceProviderIds?: string[];
      migratedJsonlFiles?: number;
      migratedStateRows?: number;
    };
  };
}

export interface SessionMeta {
  providerId: string;
  sessionId: string;
  title?: string;
  summary?: string;
  projectDir?: string | null;
  createdAt?: number;
  lastActiveAt?: number;
  sourcePath?: string;
  resumeCommand?: string;
}

// ─── Session reading page data model (corresponds to Rust
// session_manager/model.rs) ───

export type ToolKind =
  | "shell"
  | "read"
  | "search"
  | "edit"
  | "write"
  | "web"
  | "mcp"
  | "agent"
  | "ask"
  | "todo"
  | "other";

export type ToolStatus =
  | "success"
  | "error"
  | "interrupted"
  | "pending"
  | "unknown";

export type EventKind =
  | "aborted"
  | "compaction"
  | "model_change"
  | "thinking_level"
  | "hook"
  | "pr_link"
  | "slash_command"
  | "info"
  | "error"
  | "sub_agent"
  | "other";

/** "Fetch on demand" reference for large content: the frontend does not parse it and passes it back to the backend as is */
export type ContentRef =
  | { kind: "jsonl"; offset: number; len: number; pointer: string }
  | {
      kind: "sqlite";
      table: string;
      id: string;
      column: string;
      pointer: string;
    }
  | { kind: "file"; relPath: string; pointer: string }
  | { kind: "sidecar"; relPath: string };

export type ImageSource =
  | { kind: "inline"; content: ContentRef }
  | { kind: "local_file"; path: string };

export interface ImageRef {
  source: ImageSource;
  mediaType: string;
  /** Estimated byte size after decoding */
  size: number;
  alt?: string;
}

export interface DiffFile {
  path: string;
  op: "add" | "update" | "delete" | "rename";
  added: number;
  removed: number;
}

export interface DiffSummary {
  files: DiffFile[];
  added: number;
  removed: number;
  full?: ContentRef;
}

export interface TextBlock {
  type: "text";
  /** Body; with full it is only a preview (very long injected text) */
  text: string;
  full?: ContentRef;
}

export interface ThinkingBlock {
  type: "thinking";
  /** Preview of the visible body; may be empty (encrypted/signature only) */
  text: string;
  summary?: string;
  redacted?: boolean;
  durationMs?: number;
  full?: ContentRef;
}

export interface ToolCallBlock {
  type: "tool_call";
  /** Paired with ToolResultBlock.callId */
  id: string;
  rawName: string;
  kind: ToolKind;
  title: string;
  detail?: string;
  server?: string;
  inputPreview: string;
  inputTotalLen: number;
  inputFull?: ContentRef;
  diff?: DiffSummary;
  byUser?: boolean;
}

export interface ToolResultBlock {
  type: "tool_result";
  /** An empty string means the source data has no pairing info; displayed as a generic "工具输出" (Tool output) */
  callId: string;
  status: ToolStatus;
  preview: string;
  totalLen: number;
  lineCount: number;
  truncated: boolean;
  full?: ContentRef;
  exitCode?: number;
  durationMs?: number;
  images?: ImageRef[];
  savedPath?: string;
}

export interface ImageBlock {
  type: "image";
  image: ImageRef;
}

export interface EventBlock {
  type: "event";
  kind: EventKind;
  /** Description; with full it is only a preview (long text such as compaction summaries) */
  text?: string;
  url?: string;
  full?: ContentRef;
}

export interface StepBlock {
  type: "step";
  phase: "start" | "finish";
  tokens?: number;
  costUsd?: number;
  reason?: string;
}

export type SessionBlock =
  | TextBlock
  | ThinkingBlock
  | ToolCallBlock
  | ToolResultBlock
  | ImageBlock
  | EventBlock
  | StepBlock;

export interface MessageMeta {
  model?: string;
  inputTokens?: number;
  outputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  reasoningTokens?: number;
  costUsd?: number;
  durationMs?: number;
  stopReason?: string;
}

export interface SessionMessage {
  role: string;
  /**
   * Plain text content of the old format: sent only when blocks is missing (old
   * backend); when blocks exists the frontend always derives from blocks (see
   * `messageText` in reader/turns.ts)
   */
  content?: string;
  ts?: number;
  id?: string;
  turnId?: string;
  injected?: boolean;
  /** Old backends / parsers not yet migrated omit it → the frontend falls back to content */
  blocks?: SessionBlock[];
  meta?: MessageMeta;
}

export interface TurnIndex {
  turnId: string;
  firstMessageIndex: number;
  lastMessageIndex: number;
  questionPreview: string;
  ts?: number;
  stepCount: number;
  errorCount: number;
  hasFinalReply: boolean;
  aborted: boolean;
}

export type TranscriptChunk =
  | {
      type: "header";
      total: number;
      turns: TurnIndex[];
      cached: boolean;
      parseMs: number;
    }
  | { type: "messages"; start: number; messages: SessionMessage[] }
  | { type: "done"; payloadBytes: number }
  | { type: "error"; message: string };

// MCP server connection parameters (lenient: extension fields allowed)
export interface McpServerSpec {
  // Optional: the common .mcp.json stdio config in the community may omit type
  type?: "stdio" | "http" | "sse";
  // stdio fields
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  cwd?: string;
  // http and sse fields
  url?: string;
  headers?: Record<string, string>;
  // Common fields
  [key: string]: any;
}

// v3.7.0: per-app enabled state of an MCP server
export interface McpApps {
  mcode?: boolean;
  claude: boolean;
  "claude-desktop"?: boolean;
  codex: boolean;
  gemini: boolean;
  grokbuild?: boolean;
  opencode: boolean;
  openclaw: boolean;
  hermes: boolean;
  pi?: boolean;
}

// MCP server entry (v3.7.0 unified structure)
export interface McpServer {
  id: string;
  name: string;
  server: McpServerSpec;
  apps: McpApps; // v3.7.0: marks which clients it applies to
  description?: string;
  tags?: string[];
  homepage?: string;
  docs?: string;
  // Compatibility with old fields (v3.6.x and before)
  enabled?: boolean; // Deprecated; v3.7.0 uses the apps field
  source?: string;
  [key: string]: any;
}

// MCP server map (id -> McpServer)
export type McpServersMap = Record<string, McpServer>;

// MCP config status
export interface McpStatus {
  userConfigPath: string;
  userConfigExists: boolean;
  serverCount: number;
}

// New: MCP list response from config.json
export interface McpConfigResponse {
  configPath: string;
  servers: Record<string, McpServer>;
}

// ============================================================================
// Universal Provider - config shared across apps
// ============================================================================

// Per-app enabled state of a universal provider
export interface UniversalProviderApps {
  claude: boolean;
  codex: boolean;
  gemini: boolean;
}

// Claude model config
export interface ClaudeModelConfig {
  model?: string;
  haikuModel?: string;
  sonnetModel?: string;
  opusModel?: string;
}

// Codex model config
export interface CodexModelConfig {
  model?: string;
  reasoningEffort?: string;
}

// Gemini model config
export interface GeminiModelConfig {
  model?: string;
}

// Model config of each app
export interface UniversalProviderModels {
  claude?: ClaudeModelConfig;
  codex?: CodexModelConfig;
  gemini?: GeminiModelConfig;
}

// Universal provider (config shared across apps)
export interface UniversalProvider {
  id: string;
  name: string;
  providerType: string; // "newapi" | "custom" etc.
  apps: UniversalProviderApps;
  baseUrl: string;
  apiKey: string;
  models: UniversalProviderModels;
  websiteUrl?: string;
  notes?: string;
  icon?: string;
  iconColor?: string;
  meta?: ProviderMeta;
  createdAt?: number;
  sortIndex?: number;
}

// Universal provider map (id -> UniversalProvider)
export type UniversalProvidersMap = Record<string, UniversalProvider>;

// ============================================================================
// OpenCode specific config (v3.9.2+)
// ============================================================================

// OpenCode model config
export interface OpenCodeModel {
  name: string;
  limit?: {
    context?: number;
    output?: number;
  };
  options?: Record<string, unknown>; // Extra model-level options (provider routing, etc.)
  // Supports any extra fields (cost, modalities, thinking, variants, etc.)
  [key: string]: unknown;
}

// OpenCode provider options
export interface OpenCodeProviderOptions {
  baseURL?: string;
  apiKey?: string;
  headers?: Record<string, string>;
  // Supports extra options (timeout, setCacheKey, etc.)
  [key: string]: unknown;
}

// OpenCode provider config (settings_config structure)
export interface OpenCodeProviderConfig {
  npm: string; // AI SDK package name, e.g. "@ai-sdk/openai-compatible"
  name?: string; // Provider display name
  options: OpenCodeProviderOptions;
  models: Record<string, OpenCodeModel>;
}

// OpenCode MCP server config (differs from the unified format)
export interface OpenCodeMcpServerSpec {
  type: "local" | "remote";
  // local type fields
  command?: string[]; // Differs from the unified format: command and arguments are merged into an array
  environment?: Record<string, string>; // Differs from the unified format: uses environment instead of env
  // remote type fields
  url?: string;
  headers?: Record<string, string>;
  // Common fields
  enabled?: boolean;
}

// ============================================================================
// OpenClaw specific config (v3.11.0+)
// ============================================================================

// OpenClaw model config
export interface OpenClawModel {
  id: string;
  name: string;
  alias?: string;
  reasoning?: boolean; // Whether reasoning mode is supported (e.g. o1, DeepSeek R1)
  input?: string[]; // Supported input types (e.g. ["text"], ["text", "image"])
  cost?: {
    input: number;
    output: number;
    cacheRead?: number; // Cache read price
    cacheWrite?: number; // Cache write price
  };
  contextWindow?: number;
  maxTokens?: number; // Maximum output tokens
  compat?: {
    maxTokensField?: string; // Request field name for maximum output tokens (e.g. "max_tokens")
  };
}

// OpenClaw default model config (agents.defaults.model)
export interface OpenClawDefaultModel {
  primary: string;
  fallbacks?: string[];
}

// OpenClaw model catalog entry (value in agents.defaults.models)
export interface OpenClawModelCatalogEntry {
  alias?: string;
}

export interface OpenClawHealthWarning {
  code: string;
  message: string;
  path?: string;
}

export interface OpenClawWriteOutcome {
  backupPath?: string;
  warnings: OpenClawHealthWarning[];
}

export type OpenClawToolsProfile = "minimal" | "coding" | "messaging" | "full";

// OpenClaw provider config (settings_config structure). Corresponds to
// OpenClaw's models.providers.<provider-id> config
export interface OpenClawProviderConfig {
  baseUrl?: string; // API endpoint
  apiKey?: string; // API key
  api?: string; // API protocol type (e.g. "openai-completions", "anthropic")
  models?: OpenClawModel[]; // List of available models
  headers?: Record<string, string>; // Custom request headers (e.g. User-Agent)
  authHeader?: boolean; // Provider custom auth switch (e.g. Longcat)
}

// Full OpenClaw agents.defaults config
export interface OpenClawAgentsDefaults {
  model?: OpenClawDefaultModel;
  models?: Record<string, OpenClawModelCatalogEntry>;
  timeoutSeconds?: number;
  timeout?: number;
  [key: string]: unknown; // preserve unknown fields
}

// OpenClaw env config (the env node of openclaw.json)
export interface OpenClawEnvConfig {
  [key: string]: unknown;
}

// OpenClaw tools config (the tools node of openclaw.json)
export interface OpenClawToolsConfig {
  profile?: OpenClawToolsProfile | string;
  allow?: string[];
  deny?: string[];
  [key: string]: unknown; // preserve unknown fields
}

// ============================================================================
// Hermes Agent specific config
// ============================================================================

export interface HermesModelConfig {
  default?: string;
  provider?: string;
  base_url?: string;
  context_length?: number;
  max_tokens?: number;
  [key: string]: unknown;
}

export type HermesMemoryKind = "memory" | "user";

export interface HermesMemoryLimits {
  memory: number;
  user: number;
  memoryEnabled: boolean;
  userEnabled: boolean;
}

export interface ProxyConfig {
  listen_address: string;
  listen_port: number;
  max_retries: number;
  request_timeout: number;
  enable_logging: boolean;
  live_takeover_active?: boolean;
  // Timeout config
  streaming_first_byte_timeout: number;
  streaming_idle_timeout: number;
  non_streaming_timeout: number;
}

export interface ProxyStatus {
  running: boolean;
  address: string;
  port: number;
  active_connections: number;
  total_requests: number;
  success_requests: number;
  failed_requests: number;
  success_rate: number;
  uptime_seconds: number;
  current_provider: string | null;
  current_provider_id: string | null;
  last_request_at: string | null;
  last_error: string | null;
  failover_count: number;
  active_targets?: ActiveTarget[];
}

export interface ActiveTarget {
  app_type: string;
  provider_name: string;
  provider_id: string;
}

export interface ProxyServerInfo {
  address: string;
  port: number;
  started_at: string;
}

export interface ProxyTakeoverStatus {
  claude: boolean;
  "claude-desktop"?: boolean;
  "claude-science"?: boolean;
  codex: boolean;
  gemini: boolean;
  grokbuild: boolean;
  opencode: boolean;
  openclaw: boolean;
  hermes: boolean;
}

/** The app's current connection method. */
export type AppMode = "direct" | "route" | "stack";

/** Status used by the mode row on the app page (backend `get_app_mode`). */
export interface AppModeView {
  mode: AppMode;
  /** The client files point at the proxy (true while MultiClaude is running) */
  attached: boolean;
  /** Routing target; in direct mode, the one last routed to */
  routeProviderId: string | null;
  /** The direct provider: what is written into the client in direct mode and written back on returning to direct */
  directProviderId: string | null;
}

/** Apps that couldn't connect to the proxy at startup and have fallen back to direct. */
export interface StartupAttachFailure {
  appType: string;
  stack: boolean;
  error: string;
}

/** Stack model: a provider in the member list and the model ids it publishes to the client. */
export interface ProxyStackMember {
  providerId: string;
  modelIds: string[];
  /** Details of the published models. Codex's models are described by catalog entries, so this is empty. */
  models?: ProxyStackModel[];
  /** This provider is the default one (the proxy route): models go through the default route, and `modelIds` are published only after the default moves to another. */
  route: boolean;
}

/** A model published by a provider in the Stack. */
export interface ProxyStackModel {
  /** The id published to the client (with the reserved prefix). */
  id: string;
  /** Name shown in the selector: `<display name> (<provider name>)`. */
  displayName: string;
  /** Model name sent upstream. */
  upstream: string;
  /** 1M context capability. */
  supports1m: boolean;
  /** The window filled in by the user (number of tokens). */
  contextWindow?: number;
  /** Which tier this model stands in for (`anthropicFamilyTier`). Only Claude Desktop's aggregation ids carry a role. */
  tier?: string;
}

/**
 * Codex Stack models that the client can't see or can't see in full:
 * `routeOwnsCatalog` means the routed provider uses its own model catalog file
 * and Stack models aren't published; when the official side is routed and the
 * official model list hasn't been fetched yet: `officialModelsBundled`
 * temporarily uses Codex's bundled list (account-specific models may be
 * missing), `officialModelsUnavailable` means Stack models are unavailable for
 * now;
 * `officialModelsOutdated` means the local Codex is too old and the fetched
 * official list has no selectable model.
 */
export type ProxyStackNotice =
  | "routeOwnsCatalog"
  | "officialModelsBundled"
  | "officialModelsUnavailable"
  | "officialModelsOutdated";

/**
 * Why the official model list wasn't obtained (with `officialModelsBundled` /
 * `officialModelsUnavailable`): first that of the official list, followed by
 * that of Codex's bundled list when it is unavailable.
 */
export type ProxyStackNoticeReason =
  | "noLogin"
  | "loginStale"
  | "loginIncomplete"
  | "noVersion"
  | "fetchFailed"
  | "invalidList"
  | "noCli"
  | "cliFailed"
  | "nothingUsable";

/**
 * Codex clients still using the old model list (they only read the model
 * catalog at startup): `daemon` is the managed daemon the `codex` command line
 * connects to, which can be restarted with one click; `others` are the desktop
 * app and editor extensions, which the user must quit completely and reopen.
 */
export interface CodexStaleClients {
  daemon: boolean;
  others: boolean;
  /** File-store account changed after startup; the process may cache the old login. */
  auth?: boolean;
  /**
   * Processes of the desktop app and editor extensions can't be seen (Windows):
   * `others` only means the catalog or login changed since the last
   * acknowledgement, without knowing whether any is open. The backend must be
   * told when the notice is dismissed (`acknowledgeCodexStaleClients`).
   */
  unverified?: boolean;
}

/** Status, member list and notices of Stack mode. */
export interface ProxyStack {
  /** In Stack mode (proxy mode with Stack mode on). */
  active: boolean;
  members: ProxyStackMember[];
  notice?: ProxyStackNotice;
  noticeReasons?: ProxyStackNoticeReason[];
  staleClients?: CodexStaleClients;
  /** The catalog and login that `staleClients` corresponds to: if this value changes after the notice is dismissed (the catalog was changed again on the same provider), show it again. */
  staleRevision?: string;
}

/** Result of restarting the Codex daemon: `notRunning` means it wasn't running and nothing was done. */
export type CodexDaemonRestartOutcome = "restarted" | "notRunning";

/** Adding or removing a Stack model failed. `partial` true: partially written, to be completed on the next operation or after restarting MultiClaude. */
export interface ProxyStackWriteError {
  partial: boolean;
  message: string;
}

export interface ProviderHealth {
  provider_id: string;
  app_type: string;
  is_healthy: boolean;
  consecutive_failures: number;
  last_success_at: string | null;
  last_failure_at: string | null;
  last_error: string | null;
  updated_at: string;
}

// Circuit breaker related types
export interface CircuitBreakerConfig {
  failureThreshold: number;
  successThreshold: number;
  timeoutSeconds: number;
  errorRateThreshold: number;
  minRequests: number;
}

export type CircuitState = "closed" | "open" | "half_open";

export interface CircuitBreakerStats {
  state: CircuitState;
  consecutiveFailures: number;
  consecutiveSuccesses: number;
  totalRequests: number;
  failedRequests: number;
}

// Provider health status enum
export enum ProviderHealthStatus {
  Healthy = "healthy",
  Degraded = "degraded",
  Failed = "failed",
  Unknown = "unknown",
}

// Extends ProviderHealth to include the status computed by the frontend
export interface ProviderHealthWithStatus extends ProviderHealth {
  status: ProviderHealthStatus;
  circuitState?: CircuitState;
}

export interface ProxyUsageRecord {
  provider_id: string;
  app_type: string;
  endpoint: string;
  request_tokens: number | null;
  response_tokens: number | null;
  status_code: number;
  latency_ms: number;
  error: string | null;
  timestamp: string;
}

// Failover queue entry
export interface FailoverQueueItem {
  providerId: string;
  providerName: string;
  providerNotes?: string;
  sortIndex?: number;
}

// Global proxy config (unified fields, mirrored in three rows)
export interface GlobalProxyConfig {
  proxyEnabled: boolean;
  listenAddress: string;
  listenPort: number;
  enableLogging: boolean;
}

// App-level proxy config (independent per app)
export interface AppProxyConfig {
  appType: string;
  enabled: boolean;
  autoFailoverEnabled: boolean;
  maxRetries: number;
  streamingFirstByteTimeout: number;
  streamingIdleTimeout: number;
  nonStreamingTimeout: number;
  circuitFailureThreshold: number;
  circuitSuccessThreshold: number;
  circuitTimeoutSeconds: number;
  circuitErrorRateThreshold: number;
  circuitMinRequests: number;
}

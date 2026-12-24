/**
 * GitHub Copilot OAuth API
 *
 * API functions for the GitHub Copilot OAuth device code flow.
 * Supports multiple account management.
 */

import { invoke } from "@tauri-apps/api/core";

/**
 * GitHub device code response
 */
export interface CopilotDeviceCodeResponse {
  device_code: string;
  user_code: string;
  verification_uri: string;
  expires_in: number;
  interval: number;
}

/**
 * GitHub account info (public info)
 */
export interface GitHubAccount {
  /** GitHub user ID (unique identifier) */
  id: string;
  /** GitHub username */
  login: string;
  /** Avatar URL */
  avatar_url: string | null;
  /** Authentication timestamp (Unix seconds) */
  authenticated_at: number;
  /** GitHub domain (github.com or a GHES domain) */
  github_domain: string;
}

/**
 * Copilot authentication status (multi-account version)
 */
export interface CopilotAuthStatus {
  /** Whether authenticated (with any account) - backward compatible */
  authenticated: boolean;
  /** Default account ID */
  default_account_id: string | null;
  /** Status message when migrating old authentication data fails */
  migration_error?: string | null;
  /** Username of the first account - backward compatible */
  username: string | null;
  /** Copilot Token expiry time - backward compatible */
  expires_at: number | null;
  /** List of all authenticated accounts */
  accounts: GitHubAccount[];
}

/**
 * Start the GitHub OAuth device code flow
 *
 * @returns the device code response, including the user code and verification
 * URL
 */
export async function copilotStartDeviceFlow(): Promise<CopilotDeviceCodeResponse> {
  return invoke<CopilotDeviceCodeResponse>("copilot_start_device_flow");
}

/**
 * Poll for the OAuth Token
 *
 * Polls GitHub with the device code, waiting for the user to complete
 * authorization.
 *
 * @param deviceCode - device code
 * @returns true means authentication succeeded, false means still waiting for
 * the user to authorize
 */
export async function copilotPollForAuth(deviceCode: string): Promise<boolean> {
  return invoke<boolean>("copilot_poll_for_auth", {
    deviceCode,
  });
}

/**
 * Get the Copilot authentication status
 *
 * @returns authentication status, including whether authenticated, username and
 * expiry time
 */
export async function copilotGetAuthStatus(): Promise<CopilotAuthStatus> {
  return invoke<CopilotAuthStatus>("copilot_get_auth_status");
}

/**
 * Log out of Copilot authentication
 */
export async function copilotLogout(): Promise<void> {
  return invoke("copilot_logout");
}

/**
 * Check whether authenticated
 *
 * @returns true means authenticated
 */
export async function copilotIsAuthenticated(): Promise<boolean> {
  return invoke<boolean>("copilot_is_authenticated");
}

/**
 * Models available in Copilot
 */
export type CopilotReasoningEffort =
  | "none"
  | "minimal"
  | "low"
  | "medium"
  | "high"
  | "xhigh"
  | "max"
  | "ultra";

export interface CopilotModel {
  id: string;
  name: string;
  vendor: string;
  model_picker_enabled: boolean;
  context_window?: number;
  supported_endpoints?: string[];
  supports_parallel_tool_calls?: boolean;
  reasoning_effort?: CopilotReasoningEffort[];
}

/**
 * Get a valid Copilot Token
 *
 * Used internally, for proxy requests.
 *
 * @returns Copilot Token
 */
export async function copilotGetToken(): Promise<string> {
  return invoke<string>("copilot_get_token");
}

/**
 * Get the list of models available in Copilot
 *
 * @returns list of available models
 */
export async function copilotGetModels(): Promise<CopilotModel[]> {
  return invoke<CopilotModel[]>("copilot_get_models");
}

/**
 * Quota details
 */
export interface QuotaDetail {
  entitlement: number;
  remaining: number;
  percent_remaining: number;
  unlimited: boolean;
}

/**
 * Quota snapshot
 */
export interface QuotaSnapshots {
  chat: QuotaDetail;
  completions: QuotaDetail;
  premium_interactions: QuotaDetail;
}

/**
 * Copilot usage response
 */
export interface CopilotUsageResponse {
  copilot_plan: string;
  quota_reset_date: string;
  quota_snapshots: QuotaSnapshots;
}

/**
 * Get Copilot usage info
 *
 * @returns usage info, including plan type, reset date and quota snapshots
 */
export async function copilotGetUsage(): Promise<CopilotUsageResponse> {
  return invoke<CopilotUsageResponse>("copilot_get_usage");
}

// ==================== Multiple account management API ====================

/**
 * List all authenticated GitHub accounts
 *
 * @returns list of accounts
 */
export async function copilotListAccounts(): Promise<GitHubAccount[]> {
  return invoke<GitHubAccount[]>("copilot_list_accounts");
}

/**
 * Poll for the OAuth Token (multi-account version)
 *
 * Polls GitHub with the device code, waiting for the user to complete
 * authorization.
 * Returns the info of the newly added account after successful authorization.
 *
 * @param deviceCode - device code
 * @returns info of the newly added account, or null if still waiting
 */
export async function copilotPollForAccount(
  deviceCode: string,
): Promise<GitHubAccount | null> {
  return invoke<GitHubAccount | null>("copilot_poll_for_account", {
    deviceCode,
  });
}

/**
 * Remove the specified GitHub account
 *
 * @param accountId - GitHub user ID
 */
export async function copilotRemoveAccount(accountId: string): Promise<void> {
  return invoke("copilot_remove_account", { accountId });
}

/**
 * Set the default GitHub account
 *
 * @param accountId - GitHub user ID
 */
export async function copilotSetDefaultAccount(
  accountId: string,
): Promise<void> {
  return invoke("copilot_set_default_account", { accountId });
}

/**
 * Get a valid Copilot Token of the specified account
 *
 * Used internally, for proxy requests.
 *
 * @param accountId - GitHub user ID
 * @returns Copilot Token
 */
export async function copilotGetTokenForAccount(
  accountId: string,
): Promise<string> {
  return invoke<string>("copilot_get_token_for_account", { accountId });
}

/**
 * Get the list of Copilot models available to the specified account
 *
 * @param accountId - GitHub user ID
 * @returns list of available models
 */
export async function copilotGetModelsForAccount(
  accountId: string,
): Promise<CopilotModel[]> {
  return invoke<CopilotModel[]>("copilot_get_models_for_account", {
    accountId,
  });
}

/**
 * Get the Copilot usage info of the specified account
 *
 * @param accountId - GitHub user ID
 * @returns usage info
 */
export async function copilotGetUsageForAccount(
  accountId: string,
): Promise<CopilotUsageResponse> {
  return invoke<CopilotUsageResponse>("copilot_get_usage_for_account", {
    accountId,
  });
}

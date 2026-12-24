import { invoke } from "@tauri-apps/api/core";
import type { TFunction } from "i18next";
import { toast } from "@/lib/toast";
import { parseHeaderOverrideJson } from "@/lib/requestOverrides";

export interface FetchedModel {
  id: string;
  ownedBy: string | null;
}

export interface ModelFetchOptions {
  apiFormat?: string;
  requestHeaders?: Record<string, string>;
}

/**
 * Parse the local proxy header override JSON in the form into the request
 * headers to carry when fetching the model list.
 *
 * Shares the validation rules of parseHeaderOverrideJson with the forwarding
 * path; when parsing fails or the override is empty, silently returns undefined
 * (falling back to fetching models without override headers), and format errors
 * are reported by the form field itself.
 */
export function modelFetchRequestHeaders(
  headersJson: string,
): Record<string, string> | undefined {
  const { headers, error } = parseHeaderOverrideJson(headersJson);
  if (error || !headers || Object.keys(headers).length === 0) {
    return undefined;
  }
  return headers;
}

/**
 * Get the list of available models from a provider
 *
 * Uses the OpenAI-compatible GET /v1/models endpoint. `modelsUrl` takes
 * precedence as an exact override;
 * otherwise the backend generates a candidate list for baseURL and tries them
 * in order (including the fallback of "stripping compatible subpaths such as
 * /anthropic").
 *
 * This interface can fetch model lists from both kinds of endpoint with the
 * data format
 * OpenAI Chat Completion {"data": [{"id": "xxx","owned_by": "xxx"}]} docs:
 * https://developers.openai.com/api/reference/resources/models/methods/list and
 * Anthropic compatible {"data":[{"id":"xxx"}]} docs:
 * https://platform.claude.com/docs/en/api/models/list with special support for
 * the Zhipu OpenAI Responses {"models":[{"slug":"xxx"}]} endpoint:
 * https://open.bigmodel.cn/api/v1/models
 */
export async function fetchModelsForConfig(
  baseUrl: string,
  apiKey: string,
  isFullUrl?: boolean,
  modelsUrl?: string,
  customUserAgent?: string,
  options?: ModelFetchOptions,
): Promise<FetchedModel[]> {
  return invoke("fetch_models_for_config", {
    baseUrl,
    apiKey,
    isFullUrl,
    modelsUrl,
    customUserAgent,
    apiFormat: options?.apiFormat,
    requestHeaders: options?.requestHeaders,
  });
}

export interface OpenCodeModelRef {
  providerId: string;
  modelId: string;
}

/** Get the models currently available to the OpenCode runtime (including OAuth and Zen free models). */
export async function getOpenCodeModels(): Promise<OpenCodeModelRef[]> {
  return invoke("get_opencode_models");
}

/**
 * Get the list of models available to Codex OAuth (ChatGPT Plus/Pro reverse
 * proxy)
 *
 * Codex OAuth uses ChatGPT's backend-api/codex endpoint, which is not
 * compatible with the ordinary /v1/models.
 */
export async function fetchCodexOauthModels(
  accountId?: string | null,
): Promise<FetchedModel[]> {
  return invoke("get_codex_oauth_models", {
    accountId: accountId || null,
  });
}

/** Get the list of models accessible to the current xAI OAuth account. */
export async function fetchXaiOauthModels(
  accountId?: string | null,
): Promise<FetchedModel[]> {
  return invoke("get_xai_oauth_models", {
    accountId: accountId || null,
  });
}

/**
 * Show the toast matching the error type
 */
export function showFetchModelsError(
  err: unknown,
  t: TFunction,
  opts?: { hasApiKey: boolean; hasBaseUrl: boolean },
): void {
  // Frontend pre-check: required field missing
  if (opts && !opts.hasBaseUrl && !opts.hasApiKey) {
    toast.error(t("providerForm.fetchModelsNeedConfig"));
    return;
  }
  if (opts && !opts.hasApiKey) {
    toast.error(t("providerForm.fetchModelsNeedApiKey"));
    return;
  }
  if (opts && !opts.hasBaseUrl) {
    toast.error(t("providerForm.fetchModelsNeedEndpoint"));
    return;
  }

  // Parse the backend error string
  const msg = String(err);

  if (msg.includes("HTTP 401") || msg.includes("HTTP 403")) {
    toast.error(t("providerForm.fetchModelsAuthFailed"));
    return;
  }
  // All candidate endpoints returned 404/405: the provider may not expose a
  // /models endpoint, or the Base URL is wrong
  if (msg.includes("All candidates failed")) {
    toast.error(t("providerForm.fetchModelsEndpointNotFound"));
    return;
  }
  if (msg.includes("HTTP 404") || msg.includes("HTTP 405")) {
    toast.error(t("providerForm.fetchModelsEndpointNotFound"));
    return;
  }
  if (msg.includes("timeout") || msg.includes("timed out")) {
    toast.error(t("providerForm.fetchModelsTimeout"));
    return;
  }
  if (msg.includes("Failed to parse")) {
    toast.error(t("providerForm.fetchModelsNotSupported"));
    return;
  }

  // Generic fallback
  toast.error(t("providerForm.fetchModelsFailed"));
}

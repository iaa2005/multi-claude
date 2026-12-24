// Fetching and raw structure of the public models.dev data
// (https://models.dev/api.json). Price import for usage statistics and model
// parameter completion of the provider form share this data and query cache.

import { queryOptions } from "@tanstack/react-query";

export const MODELS_DEV_API_URL = "https://models.dev/api.json";
const MODELS_DEV_STALE_TIME_MS = 60 * 60 * 1000;
const MODELS_DEV_FETCH_TIMEOUT_MS = 15_000;

export interface ModelsDevCost {
  input?: number;
  output?: number;
  cache_read?: number;
  cache_write?: number;
}

export interface ModelsDevModalities {
  input?: string[];
  output?: string[];
}

export interface ModelsDevLimit {
  context?: number;
  input?: number;
  output?: number;
}

export interface ModelsDevReasoningOption {
  type?: string;
  values?: string[];
}

export interface ModelsDevModel {
  id?: string;
  name?: string;
  release_date?: string;
  cost?: ModelsDevCost;
  modalities?: ModelsDevModalities;
  limit?: ModelsDevLimit;
  reasoning?: boolean;
  reasoning_options?: ModelsDevReasoningOption[];
  // Entries of resellers / aggregators point back to the original vendor entry,
  // in the form "zhipuai/glm-5".
  canonical_model_id?: string;
  status?: string;
}

export interface ModelsDevProvider {
  id?: string;
  name?: string;
  // The provider's API base URL, used to recognize the user's address as a
  // particular vendor.
  api?: string;
  models?: Record<string, ModelsDevModel>;
}

export type ModelsDevResponse = Record<string, ModelsDevProvider>;

export async function fetchModelsDev(): Promise<ModelsDevResponse> {
  const controller = new AbortController();
  const timeout = window.setTimeout(
    () => controller.abort(),
    MODELS_DEV_FETCH_TIMEOUT_MS,
  );
  try {
    const response = await fetch(MODELS_DEV_API_URL, {
      signal: controller.signal,
    });
    if (!response.ok) {
      throw new Error(`HTTP ${response.status}`);
    }
    return (await response.json()) as ModelsDevResponse;
  } finally {
    window.clearTimeout(timeout);
  }
}

/**
 * Query parameters for models.dev; all places using it share one cache and do
 * not re-request within 1 hour. The form only prefetches without subscribing,
 * and without subscribers the cache is collected by gcTime (default 5 minutes),
 * so here it is matched with staleTime.
 */
export const modelsDevQueryOptions = queryOptions({
  queryKey: ["models-dev"],
  queryFn: fetchModelsDev,
  staleTime: MODELS_DEV_STALE_TIME_MS,
  gcTime: MODELS_DEV_STALE_TIME_MS,
});

/**
 * Removes namespace prefix (`vendor/`), `:variant` suffix and `[1m]` mark, then
 * lowercases, so the ways the same model is written at different providers land
 * on the same ID.
 */
export function normalizeModelsDevModelId(modelId: string): string {
  const afterSlash = modelId.slice(modelId.lastIndexOf("/") + 1);
  const beforeColon = afterSlash.split(":")[0] ?? "";
  let normalized = beforeColon.trim().replace(/@/g, "-").toLowerCase();
  if (normalized.endsWith("[1m]")) {
    normalized = normalized.slice(0, -"[1m]".length).trim();
  }
  return normalized;
}

import type { CustomEndpoint, ProviderMeta } from "@/types";

/**
 * Merge the custom endpoints in provider metadata.
 * - When customEndpoints is an empty object, explicitly delete custom endpoints
 *   but keep other metadata.
 * - When customEndpoints is null/undefined, don't modify endpoints (keep the
 *   existing ones).
 * - When customEndpoints exists, overwrite the existing custom endpoints.
 * - If the result is an empty object and it isn't an explicit clear, return
 *   undefined to avoid writing an empty meta.
 */
export function mergeProviderMeta(
  initialMeta: ProviderMeta | undefined,
  customEndpoints: Record<string, CustomEndpoint> | null | undefined,
): ProviderMeta | undefined {
  const hasCustomEndpoints =
    !!customEndpoints && Object.keys(customEndpoints).length > 0;

  // Explicit clear: passing an empty object (not null/undefined) means the user
  // wants to delete all endpoints
  const isExplicitClear =
    customEndpoints !== null &&
    customEndpoints !== undefined &&
    Object.keys(customEndpoints).length === 0;

  if (hasCustomEndpoints) {
    return {
      ...(initialMeta ? { ...initialMeta } : {}),
      custom_endpoints: customEndpoints!,
    };
  }

  // Explicitly clear the endpoints
  if (isExplicitClear) {
    if (!initialMeta) {
      // New provider and the user added no endpoint (shouldn't get here in
      // theory)
      return undefined;
    }

    if ("custom_endpoints" in initialMeta) {
      const { custom_endpoints, ...rest } = initialMeta;
      // Keep other fields (such as usage_script).
      // Even when rest is empty, return an empty object (to tell the backend to
      // clear meta)
      return Object.keys(rest).length > 0 ? rest : {};
    }

    // initialMeta had no custom_endpoints to begin with
    return { ...initialMeta };
  }

  // null/undefined: the user didn't modify the endpoints, keep unchanged
  if (!initialMeta) {
    return undefined;
  }

  if ("custom_endpoints" in initialMeta) {
    const { custom_endpoints, ...rest } = initialMeta;
    return Object.keys(rest).length > 0 ? rest : undefined;
  }

  return { ...initialMeta };
}

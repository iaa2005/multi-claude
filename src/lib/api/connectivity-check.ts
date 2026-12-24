import { invoke } from "@tauri-apps/api/core";
import type { AppId } from "./types";

// ===== Connectivity check types =====
// Note: this check only probes whether base_url is reachable; it sends no real
// LLM request and doesn't touch the failover circuit breaker.

export type HealthStatus = "operational" | "degraded" | "failed";

export interface StreamCheckResult {
  status: HealthStatus;
  success: boolean;
  message: string;
  responseTimeMs?: number;
  httpStatus?: number;
  testedAt: number;
  retryCount: number;
}

// ===== Connectivity check API =====

/**
 * Connectivity check (single provider)
 */
export async function streamCheckProvider(
  appType: AppId,
  providerId: string,
): Promise<StreamCheckResult> {
  return invoke("stream_check_provider", { appType, providerId });
}

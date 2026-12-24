export type CredentialStatus =
  | "valid"
  | "expired"
  // The access token expired but the refresh token is still there: the client
  // gets a new one by itself the next time it runs
  | "refresh_pending"
  | "not_found"
  | "parse_error";

export interface QuotaTier {
  name: string;
  utilization: number; // 0-100
  resetsAt: string | null;
  usedValueUsd?: number | null;
  maxValueUsd?: number | null;
  planLabel?: string | null;
}

export interface ExtraUsage {
  isEnabled: boolean;
  monthlyLimit: number | null;
  usedCredits: number | null;
  utilization: number | null;
  currency: string | null;
}

/** Stored limit resets of a ChatGPT subscription: the expiry time of each, earliest first, null means it doesn't expire */
export interface ResetCredits {
  expiresAt: (string | null)[];
}

export interface SubscriptionQuota {
  tool: string;
  credentialStatus: CredentialStatus;
  credentialMessage: string | null;
  success: boolean;
  tiers: QuotaTier[];
  extraUsage: ExtraUsage | null;
  /** Only present for ChatGPT subscriptions; omitted when not found */
  resetCredits?: ResetCredits | null;
  /** Codex Credits balance bought with a ChatGPT subscription (charged only after the quota is used up); omitted when there is none */
  creditsBalance?: number | null;
  error: string | null;
  queriedAt: number | null;
}

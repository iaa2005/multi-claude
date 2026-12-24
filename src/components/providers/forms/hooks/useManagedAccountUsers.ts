import { useCallback } from "react";
import type { ManagedAuthProvider } from "@/lib/api/auth";
import { useProvidersQuery } from "@/lib/query";
import {
  findManagedAccountUsers,
  type ManagedAccountUser,
} from "@/lib/managedAccountUsage";

/**
 * Which providers are using the auth center accounts: computed on the fly from
 * the provider list the frontend already has (the same cache as the provider
 * page).
 */
export function useManagedAccountUsers(
  authProvider: ManagedAuthProvider,
  defaultAccountId: string | null,
) {
  const { data: claude } = useProvidersQuery("claude");
  const { data: desktop } = useProvidersQuery("claude-desktop");
  const { data: codex } = useProvidersQuery("codex");

  return useCallback(
    (accountIds: readonly string[]): ManagedAccountUser[] =>
      findManagedAccountUsers(authProvider, accountIds, defaultAccountId, {
        claude: claude?.providers,
        "claude-desktop": desktop?.providers,
        codex: codex?.providers,
      }),
    [authProvider, defaultAccountId, claude, desktop, codex],
  );
}

import type { AppId } from "@/lib/api";
import type { ManagedAuthProvider } from "@/lib/api/auth";
import type { Provider } from "@/types";
import { resolveManagedAccountId } from "@/lib/authBinding";
import { resolveCodexOfficialIdentity } from "@/utils/providerCapabilities";

/** Apps that can use managed accounts (accounts in the auth center); providers of other apps do not use proxy-injected managed credentials. */
export const MANAGED_ACCOUNT_APPS = [
  "claude",
  "claude-desktop",
  "codex",
] as const;

export type ManagedAccountApp = (typeof MANAGED_ACCOUNT_APPS)[number];

export type ProvidersByApp = Partial<
  Record<ManagedAccountApp, Record<string, Provider> | undefined>
>;

/** One provider using some managed account */
export interface ManagedAccountUser {
  appId: ManagedAccountApp;
  providerId: string;
  name: string;
  /** Provider with no account specified that follows the "default" account (after deleting this account it switches to the new default account) */
  viaDefault: boolean;
}

// Old cards without providerType are recognized by the Claude request address
// (matching the backend Provider::is_github_copilot etc.)
const BASE_URL_MARKERS: Partial<Record<ManagedAuthProvider, string>> = {
  github_copilot: "githubcopilot.com",
  codex_oauth: "chatgpt.com/backend-api/codex",
};

function claudeBaseUrl(provider: Provider): string {
  const env = (provider.settingsConfig as { env?: Record<string, unknown> })
    ?.env;
  const value = env?.ANTHROPIC_BASE_URL;
  return typeof value === "string" ? value : "";
}

/**
 * Whether a provider uses this service's "default" account when no account is
 * specified (the paths in the backend forwarder that take the default account
 * when `managed_account_id_for(...)` is empty).
 */
function followsDefaultAccount(
  appId: ManagedAccountApp,
  provider: Provider,
  authProvider: ManagedAuthProvider,
): boolean {
  // A Codex official card with no bound managed account uses Codex's own login
  // and does not touch the auth center's default account
  if (
    appId === "codex" &&
    resolveCodexOfficialIdentity(appId, provider) !== null
  ) {
    return false;
  }
  if (provider.meta?.providerType === authProvider) return true;
  const marker = BASE_URL_MARKERS[authProvider];
  return (
    appId !== "codex" && !!marker && claudeBaseUrl(provider).includes(marker)
  );
}

/**
 * Finds the providers using these accounts. Passing one `accountIds` means
 * "delete this account", passing all means "delete all accounts". Providers
 * with a specified account are counted by the bound account; unspecified ones
 * follow the default account.
 */
export function findManagedAccountUsers(
  authProvider: ManagedAuthProvider,
  accountIds: readonly string[],
  defaultAccountId: string | null,
  providersByApp: ProvidersByApp,
): ManagedAccountUser[] {
  const ids = new Set(accountIds);
  const users: ManagedAccountUser[] = [];
  for (const appId of MANAGED_ACCOUNT_APPS) {
    const providers = providersByApp[appId];
    if (!providers) continue;
    for (const provider of Object.values(providers)) {
      const bound = resolveManagedAccountId(
        provider.meta,
        authProvider,
      )?.trim();
      if (bound) {
        if (ids.has(bound)) {
          users.push({
            appId,
            providerId: provider.id,
            name: provider.name,
            viaDefault: false,
          });
        }
        continue;
      }
      if (
        defaultAccountId &&
        ids.has(defaultAccountId) &&
        followsDefaultAccount(appId, provider, authProvider)
      ) {
        users.push({
          appId,
          providerId: provider.id,
          name: provider.name,
          viaDefault: true,
        });
      }
    }
  }
  return users;
}

/** Group by app (keeping the order of MANAGED_ACCOUNT_APPS), one row per app in the confirmation dialog */
export function groupUsersByApp(
  users: readonly ManagedAccountUser[],
): { appId: AppId; names: string[] }[] {
  return MANAGED_ACCOUNT_APPS.map((appId) => ({
    appId,
    names: users.filter((user) => user.appId === appId).map((u) => u.name),
  })).filter((group) => group.names.length > 0);
}

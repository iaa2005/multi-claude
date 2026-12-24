import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { AppGlyph, APP_DISPLAY_NAME } from "@/components/shell/AppGlyph";
import {
  groupUsersByApp,
  type ManagedAccountUser,
} from "@/lib/managedAccountUsage";

export type ManagedAccountRemoveTarget =
  | { kind: "one"; accountId: string; login: string }
  | { kind: "all"; accountIds: string[] };

interface ManagedAccountRemoveDialogProps {
  target: ManagedAccountRemoveTarget | null;
  /** Service name: GitHub Copilot / ChatGPT / xAI */
  serviceName: string;
  /** Providers using the account to be deleted (result of findManagedAccountUsers) */
  users: ManagedAccountUser[];
  /** Other accounts remain after deleting this one: providers following the default account will switch to the new default account */
  othersRemain: boolean;
  pending?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * Confirmation dialog for deleting an auth center account: states clearly which
 * providers are affected (written like the session delete confirmation).
 * The login credentials are gone once deleted, so the confirm button has a red
 * background.
 */
export function ManagedAccountRemoveDialog({
  target,
  serviceName,
  users,
  othersRemain,
  pending = false,
  onConfirm,
  onCancel,
}: ManagedAccountRemoveDialogProps) {
  const { t } = useTranslation();
  const one = target?.kind === "one";
  const count = target?.kind === "all" ? target.accountIds.length : 1;

  // When deleting only one and other accounts remain, providers following the
  // default account don't break but move to the new default account
  const moved = one && othersRemain ? users.filter((u) => u.viaDefault) : [];
  const broken =
    one && othersRemain ? users.filter((u) => !u.viaDefault) : users;

  const appSeparator = t("managedAuth.remove.appSeparator", {
    defaultValue: "：",
  });
  const nameSeparator = t("managedAuth.remove.nameSeparator", {
    defaultValue: "、",
  });

  const renderList = (lead: string, list: ManagedAccountUser[]) => (
    <div className="flex flex-col gap-1.5">
      <p className="m-0 text-body text-fg-1">{lead}</p>
      <ul className="m-0 flex list-none flex-col gap-2 rounded-panel bg-subtle px-3.5 py-3">
        {groupUsersByApp(list).map((group) => (
          <li
            key={group.appId}
            className="flex items-start gap-2.5 text-caption"
          >
            <span className="flex h-[18px] w-4 shrink-0 items-center">
              <AppGlyph
                app={group.appId}
                size={14}
                badgeClassName="bg-subtle"
              />
            </span>
            <span className="min-w-0 [overflow-wrap:anywhere]">
              <span className="font-semibold text-fg-1">
                {APP_DISPLAY_NAME[group.appId]}
              </span>
              <span className="text-fg-2">
                {appSeparator}
                {group.names.join(nameSeparator)}
              </span>
            </span>
          </li>
        ))}
      </ul>
    </div>
  );

  return (
    <Dialog
      open={target !== null}
      onOpenChange={(open) => {
        if (!open && !pending) onCancel();
      }}
    >
      {target && (
        <DialogContent
          role="alertdialog"
          zIndex="alert"
          className="max-w-[480px] gap-4 rounded-dialog border-border bg-surface p-6 shadow-v7-lg sm:rounded-dialog"
        >
          <div className="flex flex-col gap-1.5">
            <DialogTitle className="text-title text-fg-1 [overflow-wrap:anywhere]">
              {target.kind === "one"
                ? t("managedAuth.remove.titleOne", {
                    defaultValue: "删除账号「{{login}}」？",
                    login: target.login,
                  })
                : t("managedAuth.remove.titleAll", {
                    defaultValue: "删除全部 {{service}} 账号？",
                    service: serviceName,
                  })}
            </DialogTitle>
            <DialogDescription className="text-body text-fg-2">
              {one
                ? t("managedAuth.remove.leadOne", {
                    defaultValue:
                      "会删除这个账号保存在 MultiClaude 里的登录凭据，无法撤销。",
                  })
                : t("managedAuth.remove.leadAll", {
                    defaultValue:
                      "会删除这 {{count}} 个账号保存在 MultiClaude 里的登录凭据，无法撤销。",
                    count,
                  })}
            </DialogDescription>
          </div>

          {users.length === 0 ? (
            <p className="m-0 text-body text-fg-2">
              {one
                ? t("managedAuth.remove.noneOne", {
                    defaultValue: "没有供应商在用这个账号。",
                  })
                : t("managedAuth.remove.noneAll", {
                    defaultValue: "没有供应商在用这些账号。",
                  })}
            </p>
          ) : (
            <>
              {broken.length > 0 &&
                renderList(
                  one
                    ? t("managedAuth.remove.brokenOne", {
                        defaultValue:
                          "这些供应商会无法使用，直到重新登录或改选别的账号：",
                      })
                    : t("managedAuth.remove.brokenAll", {
                        defaultValue: "这些供应商会无法使用，直到重新登录：",
                      }),
                  broken,
                )}
              {moved.length > 0 &&
                renderList(
                  t("managedAuth.remove.moved", {
                    defaultValue:
                      "这些供应商用的是默认账号，删除后改用新的默认账号：",
                  }),
                  moved,
                )}
            </>
          )}

          <div className="flex flex-wrap justify-end gap-2 pt-1">
            <Button
              type="button"
              variant="neutral"
              size="regular"
              autoFocus
              disabled={pending}
              onClick={onCancel}
            >
              {t("common.cancel", { defaultValue: "取消" })}
            </Button>
            <Button
              type="button"
              variant="destructive"
              size="regular"
              disabled={pending}
              onClick={onConfirm}
            >
              {one
                ? t("managedAuth.remove.confirmOne", {
                    defaultValue: "删除账号",
                  })
                : t("managedAuth.remove.confirmAll", {
                    defaultValue: "删除 {{count}} 个账号",
                    count,
                  })}
            </Button>
          </div>
        </DialogContent>
      )}
    </Dialog>
  );
}

/** "In use by N providers" on the account row; not shown when no provider uses it */
export function ManagedAccountUsage({
  users,
}: {
  users: ManagedAccountUser[];
}) {
  const { t } = useTranslation();
  if (users.length === 0) return null;
  const names = users.map((user) => user.name);
  return (
    <span
      className="shrink-0 whitespace-nowrap text-caption text-fg-2"
      title={t("managedAuth.usedByTitle", {
        defaultValue: "在用的供应商：{{names}}",
        names: Array.from(new Set(names)).join(
          t("managedAuth.remove.nameSeparator", { defaultValue: "、" }),
        ),
      })}
    >
      {t("managedAuth.usedBy", {
        defaultValue: "{{count}} 个供应商在用",
        count: users.length,
      })}
    </span>
  );
}

import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2 } from "lucide-react";
import type { AppId } from "@/lib/api";
import type { Provider } from "@/types";
import type { AppMode } from "@/types/proxy";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { APP_DISPLAY_NAME } from "@/components/shell/AppGlyph";
import { extractErrorMessage } from "@/utils/errorUtils";
import { logFrontendInfo } from "@/lib/frontendLogger";
import { isOfficialAccount } from "@/utils/providerCapabilities";

/** Client files rewritten by routing mode (stated in the confirmation dialog, using the default locations). */
const CLIENT_FILE: Partial<Record<AppId, string>> = {
  claude: "~/.claude/settings.json",
  codex: "~/.codex/config.toml",
  gemini: "~/.gemini/.env",
  grokbuild: "~/.grok/config.toml",
};

export type ModeDialogState =
  | { kind: "enter"; target: Exclude<AppMode, "direct"> }
  | { kind: "needsRoute"; providerId: string; reason: string };

const MODE_LABEL: Record<Exclude<AppMode, "direct">, string> = {
  route: "路由",
  stack: "聚合",
};

/** The choice made in the dialog is written to the log: cancel, switch directly anyway and enter mode can be told apart in the log. */
function logDialog(app: AppId, state: ModeDialogState, choice: string) {
  const subject =
    state.kind === "enter"
      ? `进入${MODE_LABEL[state.target]}模式确认框`
      : `「${state.providerId} 需要路由」确认框`;
  logFrontendInfo(`[MODE] ${app} ${subject}：${choice}`);
}

interface ModeDialogProps {
  app: AppId;
  state: ModeDialogState | null;
  active: AppMode;
  providers: Provider[];
  /** Providers that can be a routing target / aggregation default */
  eligibleIds: string[];
  /** Default selection: the last routing target (in aggregation, that is the default provider), otherwise the direct one */
  defaultPick: string | null;
  /** Aggregation member list (including the default) and each provider's model count; the dialog works out which "others" there are from the selected default */
  stackMembers: { id: string; name: string; models: number }[];
  onClose: () => void;
  onEnter: (target: Exclude<AppMode, "direct">, pick: string) => Promise<void>;
  /** Dialog F: switch directly anyway */
  onSwitchDirect: (providerId: string) => void;
}

/**
 * Mode switch confirmation dialog (B4.4 A / C / D / E, plus F "Routing
 * required"). Confirm button = the entry button without the "…". Errors are
 * shown in place without closing the dialog. Which provider to route to and
 * which to use as the aggregation default are chosen in the dialog (this is the
 * only entry into a mode; cards no longer have a "start from this one" button).
 */
export function ModeDialog(props: ModeDialogProps) {
  const { app, state, onClose } = props;

  useEffect(() => {
    if (state) logDialog(app, state, "弹出");
  }, [app, state]);

  const cancel = () => {
    if (state) logDialog(app, state, "取消");
    onClose();
  };

  return (
    <Dialog open={state !== null} onOpenChange={(open) => !open && cancel()}>
      {state && (
        <DialogContent
          zIndex="alert"
          className="max-w-[480px] gap-0 rounded-dialog border-border bg-surface p-6 shadow-v7-lg sm:rounded-dialog"
        >
          {state.kind === "enter" ? (
            <EnterBody {...props} state={state} onCancel={cancel} />
          ) : (
            <NeedsRouteBody {...props} state={state} onCancel={cancel} />
          )}
        </DialogContent>
      )}
    </Dialog>
  );
}

function EnterBody({
  app,
  state,
  active,
  providers,
  eligibleIds,
  defaultPick,
  stackMembers,
  onClose,
  onCancel,
  onEnter,
}: ModeDialogProps & {
  state: Extract<ModeDialogState, { kind: "enter" }>;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const appName = APP_DISPLAY_NAME[app];
  const target = state.target;
  const viaDirect = active !== "direct";
  const eligible = providers.filter((p) => eligibleIds.includes(p.id));
  const initialPick =
    defaultPick && eligibleIds.includes(defaultPick)
      ? defaultPick
      : (eligible[0]?.id ?? "");
  const [pick, setPick] = useState(initialPick);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const pickedProvider = eligible.find((p) => p.id === pick);
  // An official account can only be the aggregation default, not a member
  // (Codex): if another one is chosen, its models can't join the aggregation
  const officialLeftOut =
    target === "stack" &&
    pickedProvider !== undefined &&
    !isOfficialAccount(app, pickedProvider) &&
    eligible.some((p) => isOfficialAccount(app, p));

  useEffect(() => {
    setPick(initialPick);
    // Reset according to the passed preselection on every open
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state]);

  const otherMembers = stackMembers.filter((m) => m.id !== pick);
  const memberModels = otherMembers.reduce((sum, m) => sum + m.models, 0);
  const notes =
    target === "route"
      ? [
          t("mode.dialog.routeNoteFile", {
            file: CLIENT_FILE[app] ?? "",
          }),
          t("mode.dialog.routeNoteSwitch"),
          t("mode.dialog.routeNoteKeepRunning"),
        ]
      : [
          otherMembers.length > 0
            ? t("mode.dialog.stackNoteMembers", {
                names: otherMembers.map((m) => m.name).join("、"),
                count: memberModels,
              })
            : t("mode.dialog.stackNoteEmpty"),
          t("mode.dialog.stackNoteNoFailover"),
          // A running Claude Code reads the changed settings.json, no restart
          // needed.
          ...(app === "codex"
            ? [t("mode.dialog.stackNoteRestartCodex", { app: appName })]
            : []),
        ];
  if (active === "stack" && target === "route") {
    notes.push(t("mode.dialog.stackToRouteNote"));
  }

  const confirm = async () => {
    if (!pick || busy) return;
    logDialog(app, state, `确认，选 ${pick}`);
    setBusy(true);
    setError(null);
    try {
      await onEnter(target, pick);
      onClose();
    } catch (err) {
      setError(extractErrorMessage(err) || t("common.unknown"));
    } finally {
      setBusy(false);
    }
  };

  const targetName = t(`mode.names.${target}`);
  const title = viaDirect
    ? t("mode.dialog.switchTitle", {
        app: appName,
        from: t(`mode.names.${active}`),
        to: targetName,
      })
    : target === "route"
      ? t("mode.dialog.routeTitle", { app: appName })
      : t("mode.dialog.stackTitle", { app: appName });
  // When swapping between routing and aggregation, the backend does it in one
  // step (writing back direct and then connecting is just an implementation
  // detail), so the steps are no longer listed
  const lead =
    target === "route"
      ? t("mode.dialog.routeLead")
      : t("mode.dialog.stackLead");
  const pickLabel =
    target === "route"
      ? t("mode.dialog.routeTo")
      : t("mode.dialog.stackDefault");
  const optionLabel = (provider: Provider) =>
    isOfficialAccount(app, provider)
      ? t("mode.dialog.officialOption", { name: provider.name })
      : provider.name;

  return (
    <div className="space-y-4">
      <div className="space-y-1">
        <DialogTitle className="text-title">{title}</DialogTitle>
        <DialogDescription className="text-body text-fg-2">
          {lead}
        </DialogDescription>
      </div>

      <div className="space-y-1.5">
        <label className="text-caption font-semibold text-fg-2">
          {pickLabel}
        </label>
        <Select value={pick} onValueChange={setPick} disabled={busy}>
          <SelectTrigger className="h-9" aria-label={pickLabel}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent className="z-[70]">
            {eligible.map((provider) => (
              <SelectItem key={provider.id} value={provider.id}>
                {optionLabel(provider)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {officialLeftOut && (
          <p
            data-testid="stack-official-note"
            className="rounded-control bg-warning-soft px-3 py-2 text-caption text-warning-text"
          >
            {t("mode.dialog.stackOfficialNote")}
          </p>
        )}
      </div>

      <ul className="space-y-1.5 rounded-panel bg-subtle px-4 py-3 text-caption text-fg-2">
        {notes.map((note) => (
          <li key={note} className="flex gap-2">
            <span aria-hidden="true">·</span>
            <span>{note}</span>
          </li>
        ))}
      </ul>

      {error && (
        <p
          role="alert"
          className="rounded-control bg-danger-soft px-3 py-2 text-caption text-danger-text"
        >
          {error}
        </p>
      )}

      <div className="flex flex-wrap justify-end gap-2 pt-1">
        <Button
          variant="neutral"
          size="regular"
          autoFocus
          disabled={busy}
          onClick={onCancel}
        >
          {t("common.cancel")}
        </Button>
        <Button
          variant={target}
          size="regular"
          disabled={busy || !pick}
          onClick={() => void confirm()}
        >
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {target === "route"
            ? t("mode.dialog.confirmRoute")
            : t("mode.dialog.confirmStack")}
        </Button>
      </div>
    </div>
  );
}

function NeedsRouteBody({
  app,
  state,
  providers,
  onClose,
  onCancel,
  onEnter,
  onSwitchDirect,
}: ModeDialogProps & {
  state: Extract<ModeDialogState, { kind: "needsRoute" }>;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const provider = providers.find((p) => p.id === state.providerId);
  const name = provider?.name ?? state.providerId;

  const route = async () => {
    logDialog(app, state, "开始路由并使用");
    setBusy(true);
    setError(null);
    try {
      await onEnter("route", state.providerId);
      onClose();
    } catch (err) {
      setError(extractErrorMessage(err) || t("common.unknown"));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <div className="space-y-1">
        <DialogTitle className="text-title">
          {t("mode.dialog.needsRouteTitle", { provider: name })}
        </DialogTitle>
        <DialogDescription className="text-body text-fg-2">
          {t("mode.dialog.needsRouteLead", {
            provider: name,
            reason: state.reason,
            app: APP_DISPLAY_NAME[app],
          })}
        </DialogDescription>
      </div>
      {error && (
        <p
          role="alert"
          className="rounded-control bg-danger-soft px-3 py-2 text-caption text-danger-text"
        >
          {error}
        </p>
      )}
      <div className="flex flex-wrap justify-end gap-2 pt-1">
        <Button
          variant="neutral"
          size="regular"
          autoFocus
          disabled={busy}
          onClick={onCancel}
        >
          {t("common.cancel")}
        </Button>
        <Button
          variant="neutral"
          size="regular"
          disabled={busy}
          onClick={() => {
            logDialog(app, state, "仍然直连切换");
            onClose();
            onSwitchDirect(state.providerId);
          }}
        >
          {t("mode.dialog.switchAnyway")}
        </Button>
        <Button
          variant="route"
          size="regular"
          disabled={busy}
          onClick={() => void route()}
        >
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {t("mode.dialog.routeAndUse")}
        </Button>
      </div>
    </div>
  );
}

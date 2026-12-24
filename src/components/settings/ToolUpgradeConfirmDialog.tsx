import { useEffect, useRef } from "react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { AlertTriangle } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { ToolInstallationReport } from "@/lib/api/settings";
import { ToolInstallRow } from "./ToolInstallRow";

interface ToolUpgradeConfirmDialogProps {
  isOpen: boolean;
  plans: ToolInstallationReport[];
  displayName: (tool: string) => string;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * "多处安装确认" (Multiple installs confirmation) before upgrading. Pops up only when
 * a tool is detected with ≥2 installs: shows which one the command line
 * actually resolves to (marked "默认" (default) = upgrade target), the version of
 * each, and the command that will run after anchoring, so the user confirms
 * knowing that "升级只动其中一处、其余不动" (the upgrade touches only one of them and leaves
 * the others). Single installs never get here.
 */
export function ToolUpgradeConfirmDialog({
  isOpen,
  plans,
  displayName,
  onConfirm,
  onCancel,
}: ToolUpgradeConfirmDialogProps) {
  const { t } = useTranslation();
  const titleRef = useRef<HTMLHeadingElement>(null);

  // After the head of the queue switches, move focus away from the action
  // button, so holding Enter/Space can't go on to handle the next item.
  useEffect(() => {
    if (isOpen) titleRef.current?.focus();
  }, [isOpen, plans]);

  return (
    <Dialog
      open={isOpen}
      onOpenChange={(open) => {
        if (!open) onCancel();
      }}
    >
      <DialogContent
        className="max-w-md"
        zIndex="alert"
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          titleRef.current?.focus();
        }}
      >
        <DialogHeader className="space-y-2 border-b-0 bg-transparent pb-0">
          <DialogTitle
            ref={titleRef}
            tabIndex={-1}
            className="flex items-center gap-2 text-base font-semibold"
          >
            <AlertTriangle className="h-5 w-5 text-warning-text" />
            {t("settings.toolUpgradeConfirmTitle")}
          </DialogTitle>
          <DialogDescription className="text-sm leading-relaxed">
            {t("settings.toolUpgradeConfirmHint")}
          </DialogDescription>
        </DialogHeader>

        <div className="max-h-[50vh] space-y-3 overflow-y-auto">
          {plans.map((plan) => (
            <div
              key={plan.tool}
              className="space-y-1.5 rounded-lg border border-transparent bg-warning-soft p-2.5"
            >
              <div className="text-xs font-medium">
                {displayName(plan.tool)}
              </div>
              {!plan.anchored && (
                <div className="text-badge leading-snug text-warning-text">
                  {t("settings.toolUpgradeUnanchoredHint")}
                </div>
              )}
              <ul className="space-y-1">
                {plan.installs.map((inst) => (
                  <li key={inst.path}>
                    <ToolInstallRow inst={inst} />
                  </li>
                ))}
              </ul>
              <div className="space-y-0.5">
                <div className="text-badge text-fg-2">
                  {t("settings.toolUpgradeWillRun")}
                </div>
                <code
                  className="block truncate rounded bg-surface px-1.5 py-0.5 font-mono text-badge text-fg-1"
                  title={plan.command}
                >
                  {plan.command}
                </code>
              </div>
            </div>
          ))}
        </div>

        <DialogFooter className="flex gap-2 border-t-0 bg-transparent pt-2 sm:justify-end">
          <Button
            variant="outline"
            onClick={(event) => {
              if (event.detail <= 1) onCancel();
            }}
          >
            {t("common.cancel")}
          </Button>
          <Button
            onClick={(event) => {
              // The second click may already face the next plan, so a double
              // click must not be treated as two authorizations.
              if (event.detail <= 1) onConfirm();
            }}
          >
            {t("settings.toolUpgradeConfirmBtn")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

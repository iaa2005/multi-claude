import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ProviderIcon } from "./ProviderIcon";

/** Same as the backend's `MAX_LIBRARY_NAME_CHARS` */
export const MAX_CUSTOM_ICON_NAME_CHARS = 64;

interface CustomIconNameDialogProps {
  /** Opens when it has a value */
  icon: string | null;
  initialName: string;
  title: string;
  description?: string;
  confirmText: string;
  pending?: boolean;
  onConfirm: (name: string) => void;
  onCancel: () => void;
}

/** Name an image in "我的图标" (My icons): shared by upload, saving the current icon to the library, and renaming */
export function CustomIconNameDialog({
  icon,
  initialName,
  title,
  description,
  confirmText,
  pending = false,
  onConfirm,
  onCancel,
}: CustomIconNameDialogProps) {
  const { t } = useTranslation();
  const [name, setName] = useState(initialName);

  useEffect(() => {
    if (icon) setName(initialName.slice(0, MAX_CUSTOM_ICON_NAME_CHARS));
  }, [icon, initialName]);

  const trimmed = name.trim();

  return (
    <Dialog
      open={icon !== null}
      onOpenChange={(open) => {
        if (!open && !pending) onCancel();
      }}
    >
      {/* The picker itself is a full-screen dialog on the top layer; this one is on the same layer and, opened later, stacks above it */}
      <DialogContent className="max-w-sm" zIndex="top">
        <form
          onSubmit={(e) => {
            e.preventDefault();
            // The picker is rendered inside the provider form. React events
            // bubble along the component tree and pass through Portals; without
            // stopping them, the outer form would be submitted as a side effect
            // and save the provider prematurely
            e.stopPropagation();
            if (trimmed && !pending) onConfirm(trimmed);
          }}
        >
          <DialogHeader>
            <DialogTitle>{title}</DialogTitle>
            {description && (
              <DialogDescription>{description}</DialogDescription>
            )}
          </DialogHeader>
          <div className="flex items-center gap-4 px-6 py-3">
            {icon && (
              <span className="flex h-16 w-16 shrink-0 overflow-hidden rounded-[14px] ring-1 ring-inset ring-black/10 dark:ring-white/10">
                <ProviderIcon icon={icon} name={trimmed} size={64} />
              </span>
            )}
            <div className="flex-1 space-y-2">
              <Label htmlFor="custom-icon-name">
                {t("iconPicker.nameLabel")}
              </Label>
              <Input
                id="custom-icon-name"
                autoFocus
                value={name}
                maxLength={MAX_CUSTOM_ICON_NAME_CHARS}
                placeholder={t("iconPicker.namePlaceholder")}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
          </div>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={pending}
              onClick={onCancel}
            >
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={!trimmed || pending}>
              {confirmText}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

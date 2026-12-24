import { useTranslation } from "react-i18next";
import type { ToolInstallation } from "@/lib/api/settings";

/**
 * Info row of a single tool install: source badge + path + version (or "无法运行"
 * (cannot run)) + "默认" (default) mark. Shared by the conflict diagnosis list
 * and the upgrade confirmation dialog, ensuring the visuals and the "默认"
 * (default) judgment are always consistent in both places.
 */
export function ToolInstallRow({ inst }: { inst: ToolInstallation }) {
  const { t } = useTranslation();
  return (
    <div className="flex items-center gap-1.5 text-badge">
      <span className="shrink-0 rounded bg-surface px-1 py-0.5 font-mono text-fg-2">
        {inst.source}
      </span>
      <span
        className="min-w-0 flex-1 truncate font-mono text-fg-2"
        title={inst.path}
      >
        {inst.path}
      </span>
      <span
        className={
          inst.runnable
            ? "shrink-0 font-mono text-fg-1"
            : "shrink-0 text-warning-text"
        }
      >
        {inst.runnable ? inst.version : t("settings.toolConflictNotRunnable")}
      </span>
      {inst.is_path_default && (
        <span className="shrink-0 rounded-full border border-primary/30 bg-primary/10 px-1 py-0.5 text-badge text-primary">
          {t("settings.toolConflictDefault")}
        </span>
      )}
    </div>
  );
}

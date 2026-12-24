import { useTranslation } from "react-i18next";

/**
 * When the app is actually direct, this card's relation to direct mode: `inUse`
 * is the card currently used directly (saving writes it into the client),
 * `switch` is another card or a new card (switching will require turning on
 * routing first). Not passed when not direct.
 */
export type DirectModeFormatNotice = "inUse" | "switch";

/** Consequence hint under the format when the upstream format needs routing to convert while the app is direct (shared by Claude Code and Codex). */
export function DirectModeFormatWarning({
  notice,
}: {
  notice: DirectModeFormatNotice;
}) {
  const { t } = useTranslation();
  return (
    <p className="text-xs leading-relaxed text-warning-text">
      {notice === "inUse"
        ? t("providerForm.directModeFormatInUse", {
            defaultValue:
              "这张卡正在直连使用：改成这种格式后保存，请求会失败。请先切到路由或聚合。",
          })
        : t("providerForm.directModeFormatSwitch", {
            defaultValue:
              "直连模式下用不了这种格式，切到路由或聚合后才能用这张卡。",
          })}
    </p>
  );
}

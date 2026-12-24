import { toast as sonnerToast, type ExternalToast } from "sonner";

/**
 * sonner's toast with a deduplication layer: showing the same sentence while it
 * is still on screen refreshes it in place (timer restarts), instead of
 * stacking identical ones (buttons like "检查更新" (Check for updates) clicked
 * repeatedly). Otherwise usage is exactly the same as sonner, and business code
 * imports from here.
 */

type Kind = "success" | "error" | "info" | "warning";
type Message = Parameters<typeof sonnerToast.success>[0];

/** Consistent with <Toaster duration> */
const DEFAULT_DURATION = 2000;
const active = new Map<string, { id: string | number; until: number }>();

function show(kind: Kind, message: Message, options?: ExternalToast) {
  const key = typeof message === "string" ? `${kind}:${message}` : undefined;
  const now = Date.now();
  const previous = key ? active.get(key) : undefined;
  const reuse =
    previous &&
    previous.id !== undefined &&
    previous.until > now &&
    options?.id === undefined
      ? { ...options, id: previous.id }
      : options;
  const id = reuse
    ? sonnerToast[kind](message, reuse)
    : sonnerToast[kind](message);
  if (key) {
    const duration = options?.duration ?? DEFAULT_DURATION;
    active.set(key, {
      id: reuse?.id ?? id,
      until: Number.isFinite(duration) ? now + duration : Infinity,
    });
  }
  return id;
}

export const toast = Object.assign(
  (message: Message, options?: ExternalToast) => sonnerToast(message, options),
  sonnerToast,
  {
    success: (message: Message, options?: ExternalToast) =>
      show("success", message, options),
    error: (message: Message, options?: ExternalToast) =>
      show("error", message, options),
    info: (message: Message, options?: ExternalToast) =>
      show("info", message, options),
    warning: (message: Message, options?: ExternalToast) =>
      show("warning", message, options),
  },
);

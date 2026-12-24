import { createContext, useContext } from "react";
import type { AppId } from "@/lib/api";

/**
 * Adding a provider has two steps (v7): pick a preset, then fill in. The form
 * stays mounted (both the preset list and the filled state live in the form);
 * in the preset step the preset selector draws into `host`, and the form itself
 * is hidden for the moment.
 */
export interface PresetStepState {
  appId: AppId;
  step: "pick" | "form";
  setStep: (step: "pick" | "form") => void;
  /** The canvas of step 1 (the content area of the add page) */
  host: HTMLElement | null;
  /** Registered when the preset selector mounts; when the form has no selector, the shell goes straight to step 2 */
  registerSelector: () => () => void;
}

export const PresetStepContext = createContext<PresetStepState | null>(null);

export const usePresetStep = () => useContext(PresetStepContext);

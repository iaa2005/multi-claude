import { useCallback, useState } from "react";
import type { AppId } from "@/lib/api/types";
import { SKILLS_APP_IDS } from "@/config/appConfig";
import { useToggleSkillApp } from "@/hooks/useSkills";

const STORAGE_KEY = "cc-switch:skills:install-to";
const DEFAULT_TARGETS: AppId[] = ["claude", "codex"];

function readStored(): AppId[] | null {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return null;
    const apps = parsed.filter((app): app is AppId =>
      SKILLS_APP_IDS.includes(app as AppId),
    );
    return apps.length ? apps : null;
  } catch {
    return null;
  }
}

function writeStored(apps: AppId[]) {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(apps));
  } catch {
    // Only remembers the last choice; failing to save doesn't affect installing
  }
}

/**
 * "安装到" (Install to): discovery, ZIP and backup restore all explicitly install
 * into the apps chosen here (remembering the last choice by default). The
 * backend install_skill_unified only accepts one app, so install into the first
 * and then enable the rest one by one, which is not atomic.
 */
export function useSkillInstallTargets(visibleAppIds: readonly AppId[]) {
  const [stored, setStored] = useState<AppId[]>(
    () => readStored() ?? DEFAULT_TARGETS,
  );
  const toggleMutation = useToggleSkillApp();

  // Only count visible apps; if none remain, fall back to the first visible app
  const targets = SKILLS_APP_IDS.filter(
    (app) => stored.includes(app) && visibleAppIds.includes(app),
  );
  const effective =
    targets.length > 0 ? targets : visibleAppIds.slice(0, 1).map((app) => app);

  const setTargets = useCallback((apps: AppId[]) => {
    setStored(apps);
    writeStored(apps);
  }, []);

  /**
   * First call install with the first app, then turn on the remaining apps one
   * by one. Returns the installed Skill and the apps that couldn't be enabled
   * (doesn't throw; throws only if install itself fails).
   */
  const installTo = async <T extends { id: string }>(
    install: (firstApp: AppId) => Promise<T[]>,
    apps: AppId[] = effective,
  ) => {
    const [first, ...rest] = apps;
    const installed = await install(first ?? "claude");
    const failures: Array<{ id: string; app: AppId; error: unknown }> = [];
    for (const skill of installed) {
      for (const app of rest) {
        try {
          await toggleMutation.mutateAsync({
            id: skill.id,
            app,
            enabled: true,
          });
        } catch (error) {
          failures.push({ id: skill.id, app, error });
        }
      }
    }
    return { installed, failures };
  };

  return { targets: effective, setTargets, installTo };
}

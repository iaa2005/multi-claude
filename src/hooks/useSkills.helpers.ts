import type { InstalledSkill } from "@/lib/api/skills";

/**
 * Merge the results of this import into the installed cache, deduplicated by
 * id.
 *
 * When the same skill appears twice the new record wins, so duplicate entries
 * don't show in the installed list when the mutation is triggered repeatedly.
 * When imported is empty, return the original reference so React Query skips
 * needless subscriber notifications.
 */
export function mergeImportedSkills(
  existing: InstalledSkill[] | undefined,
  imported: InstalledSkill[],
): InstalledSkill[] {
  if (imported.length === 0) return existing ?? imported;

  const merged = new Map(existing?.map((skill) => [skill.id, skill]));
  for (const skill of imported) {
    merged.set(skill.id, skill);
  }
  return Array.from(merged.values());
}

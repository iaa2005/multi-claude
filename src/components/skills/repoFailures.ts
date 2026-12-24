import type { TFunction } from "i18next";
import type { SkillRepoFailure } from "@/lib/api/skills";
import { skillErrorReason } from "@/lib/errors/skillErrorParser";

export const repoFailureKey = (failure: { owner: string; name: string }) =>
  `${failure.owner}/${failure.name}`.toLowerCase();

/** "owner/name（原因）、owner2/name2（原因）" ("原因" = reason): put into the "N 个仓库没有读到：…" (N repos weren't read: …) banner */
export function describeRepoFailures(
  failures: readonly SkillRepoFailure[],
  t: TFunction,
): string {
  return failures
    .map((failure) =>
      t("skillsPage.repoFail.item", {
        repo: `${failure.owner}/${failure.name}`,
        reason: skillErrorReason(failure.error, t),
      }),
    )
    .join(t("mcpPage.listSeparator"));
}

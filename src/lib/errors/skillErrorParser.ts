import { TFunction } from "i18next";

/**
 * Structured error object
 */
export interface SkillError {
  code: string;
  context: Record<string, string>;
  suggestion?: string;
}

/**
 * Try to parse the error string returned by the backend. If it is JSON, return
 * the structured error; otherwise return null
 */
export function parseSkillError(errorString: string): SkillError | null {
  try {
    const parsed = JSON.parse(errorString);
    if (parsed.code && parsed.context) {
      return parsed as SkillError;
    }
  } catch {
    // Not JSON; return null
  }
  return null;
}

/**
 * Map the error code to an i18n key
 */
function getErrorI18nKey(code: string): string {
  const mapping: Record<string, string> = {
    SKILL_NOT_FOUND: "skills.error.skillNotFound",
    MISSING_REPO_INFO: "skills.error.missingRepoInfo",
    DOWNLOAD_TIMEOUT: "skills.error.downloadTimeout",
    DOWNLOAD_FAILED: "skills.error.downloadFailed",
    SKILL_DIR_NOT_FOUND: "skills.error.skillDirNotFound",
    SKILL_DIRECTORY_CONFLICT: "skills.error.directoryConflict",
    EMPTY_ARCHIVE: "skills.error.emptyArchive",
    INVALID_REPO_REF: "skills.error.invalidRepoRef",
    ARCHIVE_TOO_LARGE: "skills.error.archiveTooLarge",
    ARCHIVE_TOO_MANY_ENTRIES: "skills.error.archiveTooManyEntries",
    GET_HOME_DIR_FAILED: "skills.error.getHomeDirFailed",
    NO_SKILLS_IN_ZIP: "skills.error.noSkillsInZip",
  };

  return mapping[code] || "skills.error.unknownError";
}

/**
 * Map the suggestion code to an i18n key
 */
function getSuggestionI18nKey(suggestion: string): string {
  const mapping: Record<string, string> = {
    checkNetwork: "skills.error.suggestion.checkNetwork",
    checkProxy: "skills.error.suggestion.checkProxy",
    retryLater: "skills.error.suggestion.retryLater",
    checkRepoUrl: "skills.error.suggestion.checkRepoUrl",
    checkPermission: "skills.error.suggestion.checkPermission",
    uninstallFirst: "skills.error.suggestion.uninstallFirst",
    checkZipContent: "skills.error.suggestion.checkZipContent",
    http403: "skills.error.http403",
    http404: "skills.error.http404",
    http429: "skills.error.http429",
  };

  return mapping[suggestion] || suggestion;
}

/**
 * Format a skill error into a user-friendly message
 * @param errorString error string returned by the backend
 * @param t i18next translation function
 * @param defaultTitle i18n key of the default title (e.g.
 * "skills.installFailed")
 * @returns object containing the title and description
 */
export function formatSkillError(
  errorString: string,
  t: TFunction,
  defaultTitle: string = "skills.installFailed",
): { title: string; description: string } {
  const parsedError = parseSkillError(errorString);

  if (!parsedError) {
    // If it is not a structured error, return the original error string
    return {
      title: t(defaultTitle),
      description: errorString || t("common.error"),
    };
  }

  const { code, context, suggestion } = parsedError;

  // Get the i18n key of the error message
  const errorKey = getErrorI18nKey(code);

  // Build the description (error message + suggestion)
  let description = t(errorKey, context);

  // If there is a suggestion, append it to the description
  if (suggestion) {
    const suggestionKey = getSuggestionI18nKey(suggestion);
    const suggestionText = t(suggestionKey);
    description += `\n\n${suggestionText}`;
  }

  return {
    title: t(defaultTitle),
    description,
  };
}

/**
 * One-sentence failure reason, placed in banners such as "N
 * 个仓库没有读到：owner/name（原因）" (N repositories could not be read: owner/name
 * (reason)). HTTP 403 / 404 / 429 use the corresponding explanation (e.g.
 * "GitHub access restricted, possibly because of too frequent requests"), other
 * structured errors use the text of the error code, and unstructured errors
 * take the first line of the original.
 */
export function skillErrorReason(errorString: string, t: TFunction): string {
  const parsedError = parseSkillError(errorString);
  if (!parsedError) {
    return (errorString.split("\n")[0] ?? "").trim() || t("common.error");
  }
  const { code, context, suggestion } = parsedError;
  if (suggestion && /^http\d{3}$/.test(suggestion)) {
    return t(getSuggestionI18nKey(suggestion));
  }
  return t(getErrorI18nKey(code), context);
}

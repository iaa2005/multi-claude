import { useState, useCallback, useEffect, useRef } from "react";
import TOML from "smol-toml";

/**
 * Codex config.toml format validation hook.
 * Uses smol-toml for live TOML syntax validation (with debounce)
 */
export function useCodexTomlValidation() {
  const [configError, setConfigError] = useState("");
  const debounceTimerRef = useRef<NodeJS.Timeout | null>(null);

  /**
   * Validate the TOML format
   * @param tomlText - TOML text to validate
   * @returns whether validation passed
   */
  const validateToml = useCallback((tomlText: string): boolean => {
    // An empty string counts as valid (empty is allowed)
    if (!tomlText.trim()) {
      setConfigError("");
      return true;
    }

    try {
      TOML.parse(tomlText);
      setConfigError("");
      return true;
    } catch (error) {
      const errorMessage =
        error instanceof Error ? error.message : "TOML 格式错误";
      setConfigError(errorMessage);
      return false;
    }
  }, []);

  /**
   * Debounced validation function (500ms delay)
   * @param tomlText - TOML text to validate
   */
  const debouncedValidate = useCallback(
    (tomlText: string) => {
      // Clear the previous timer
      if (debounceTimerRef.current) {
        clearTimeout(debounceTimerRef.current);
      }

      // Set a new timer
      debounceTimerRef.current = setTimeout(() => {
        validateToml(tomlText);
      }, 500);
    },
    [validateToml],
  );

  /**
   * Clear the error message
   */
  const clearError = useCallback(() => {
    setConfigError("");
  }, []);

  // Clean up the timer
  useEffect(() => {
    return () => {
      if (debounceTimerRef.current) {
        clearTimeout(debounceTimerRef.current);
      }
    };
  }, []);

  return {
    configError,
    validateToml,
    debouncedValidate,
    clearError,
  };
}

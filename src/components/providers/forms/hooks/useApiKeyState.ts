import { useEffect, useState, useCallback } from "react";
import type { ProviderCategory } from "@/types";
import {
  getApiKeyFromConfig,
  setApiKeyInConfig,
  hasApiKeyField,
} from "@/utils/providerConfigUtils";

interface UseApiKeyStateProps {
  initialConfig?: string;
  onConfigChange: (config: string) => void;
  selectedPresetId: string | null;
  category?: ProviderCategory;
  appType?: string;
  apiKeyField?: string;
}

/**
 * Manage the API Key input state.
 * Automatically syncs the API Key and the JSON config
 */
export function useApiKeyState({
  initialConfig,
  onConfigChange,
  selectedPresetId,
  category,
  appType,
  apiKeyField,
}: UseApiKeyStateProps) {
  const [apiKey, setApiKey] = useState(() => {
    if (initialConfig) {
      return getApiKeyFromConfig(initialConfig, appType);
    }
    return "";
  });

  // When the config is updated externally via form.reset / reading live etc.,
  // sync back to the API Key state
  // - Only sync when the JSON is parseable, to avoid the input flickering when
  //   the JSON is temporarily invalid while the user edits it
  useEffect(() => {
    if (!initialConfig) return;

    try {
      JSON.parse(initialConfig);
    } catch {
      return;
    }

    // Extract the API Key from the config (empty string if it doesn't exist)
    const extracted = getApiKeyFromConfig(initialConfig, appType);
    if (extracted !== apiKey) {
      setApiKey(extracted);
    }
  }, [initialConfig, appType, apiKey]);

  const handleApiKeyChange = useCallback(
    (key: string) => {
      setApiKey(key);

      const configString = setApiKeyInConfig(
        initialConfig || "{}",
        key.trim(),
        {
          // Best practice: only fill in missing fields for "non-official /
          // non-cloud-vendor categories"
          // - Official category: don't create fields (the UI also disables the
          //   input)
          // - Cloud vendor category: usually uses dedicated auth fields, don't
          //   auto-create the Anthropic key
          // - No category passed: handle as a historically imported / custom
          //   provider, filling is allowed
          createIfMissing:
            category !== "official" && category !== "cloud_provider",
          appType,
          apiKeyField,
        },
      );

      onConfigChange(configString);
    },
    [
      initialConfig,
      selectedPresetId,
      category,
      appType,
      apiKeyField,
      onConfigChange,
    ],
  );

  const showApiKey = useCallback(
    (config: string, isEditMode: boolean) => {
      return (
        selectedPresetId !== null ||
        (isEditMode &&
          category !== "official" &&
          category !== "cloud_provider") ||
        (isEditMode && hasApiKeyField(config, appType))
      );
    },
    [selectedPresetId, category, appType],
  );

  return {
    apiKey,
    setApiKey,
    handleApiKeyChange,
    showApiKey,
  };
}

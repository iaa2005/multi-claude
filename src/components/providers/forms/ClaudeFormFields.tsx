import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { HelpTip } from "@/components/ui/help-tip";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { toast } from "@/lib/toast";
import { Checkbox } from "@/components/ui/checkbox";
import { FormLabel } from "@/components/ui/form";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  ChevronDown,
  ChevronRight,
  Download,
  Loader2,
  Wand2,
} from "lucide-react";
import EndpointSpeedTest from "./EndpointSpeedTest";
import {
  ApiKeySection,
  DirectModeFormatWarning,
  EndpointField,
  FullUrlToggle,
  ModelDropdown,
  ModelInputWithFetch,
  type DirectModeFormatNotice,
} from "./shared";
import { CopilotAuthSection } from "./CopilotAuthSection";
import { CodexOAuthSection } from "./CodexOAuthSection";
import { XaiOAuthSection } from "./XaiOAuthSection";
import {
  copilotGetModels,
  copilotGetModelsForAccount,
} from "@/lib/api/copilot";
import type { CopilotModel } from "@/lib/api/copilot";
import {
  fetchCodexOauthModels,
  fetchXaiOauthModels,
  fetchModelsForConfig,
  modelFetchRequestHeaders,
  showFetchModelsError,
  type FetchedModel,
} from "@/lib/api/model-fetch";
import { ONE_M_WINDOW, parseContextWindow } from "@/lib/contextWindow";
import { ContextWindowInput } from "./ContextWindowInput";
import { CustomUserAgentField } from "./CustomUserAgentField";
import {
  ClaudeStackModelsField,
  type ClaudeStackModelRow,
} from "./ClaudeStackModelsField";
import { LocalProxyRequestOverridesField } from "./LocalProxyRequestOverridesField";
import type {
  ProviderCategory,
  ClaudeApiFormat,
  ClaudeApiKeyField,
} from "@/types";
import type { ManagedAuthProvider } from "@/lib/api";
import {
  hasClaudeOneMMarker,
  setClaudeOneMMarker,
  stripClaudeOneMMarker,
  type ClaudeModelEnvField,
} from "./hooks/useModelState";
import {
  providerPresets,
  type TemplateValueConfig,
} from "@/config/claudeProviderPresets";

interface EndpointCandidate {
  url: string;
}

interface ClaudeFormFieldsProps {
  providerId?: string;
  // API Key
  shouldShowApiKey: boolean;
  apiKey: string;
  onApiKeyChange: (key: string) => void;
  category?: ProviderCategory;
  shouldShowApiKeyLink: boolean;
  websiteUrl: string;
  isPartner?: boolean;
  partnerPromotionKey?: string;

  // GitHub Copilot OAuth
  isCopilotPreset?: boolean;
  usesOAuth?: boolean;
  isCopilotAuthenticated?: boolean;
  /** Currently selected GitHub account ID (multi-account support) */
  selectedGitHubAccountId?: string | null;
  /** GitHub account selection callback (multi-account support) */
  onGitHubAccountSelect?: (accountId: string | null) => void;
  /** Open the managed account management entry */
  onManageAuthAccounts?: (target: ManagedAuthProvider) => void;

  // Codex OAuth (ChatGPT Plus/Pro)
  isCodexOauthPreset?: boolean;
  isCodexOauthAuthenticated?: boolean;
  selectedCodexAccountId?: string | null;
  onCodexAccountSelect?: (accountId: string | null) => void;
  codexFastMode?: boolean;
  onCodexFastModeChange?: (enabled: boolean) => void;

  // xAI OAuth
  isXaiOauthPreset?: boolean;
  isXaiOauthAuthenticated?: boolean;
  selectedXaiAccountId?: string | null;
  onXaiAccountSelect?: (accountId: string | null) => void;

  // Template Values
  templateValueEntries: Array<[string, TemplateValueConfig]>;
  templateValues: Record<string, TemplateValueConfig>;
  templatePresetName: string;
  onTemplateValueChange: (key: string, value: string) => void;

  // Base URL
  shouldShowSpeedTest: boolean;
  baseUrl: string;
  onBaseUrlChange: (url: string) => void;
  isEndpointModalOpen: boolean;
  onEndpointModalToggle: (open: boolean) => void;
  onCustomEndpointsChange?: (endpoints: string[]) => void;
  autoSelect: boolean;
  onAutoSelectChange: (checked: boolean) => void;
  showEndpointTools?: boolean;

  // Model Selector
  shouldShowModelSelector: boolean;
  claudeModel: string;
  defaultHaikuModel: string;
  defaultHaikuModelName: string;
  defaultSonnetModel: string;
  defaultSonnetModelName: string;
  defaultOpusModel: string;
  defaultOpusModelName: string;
  defaultFableModel: string;
  defaultFableModelName: string;
  subagentModel: string;
  /** `CLAUDE_CODE_MAX_CONTEXT_TOKENS`: the window shared by all of this provider's models; empty means not set. */
  maxContextTokens?: string;
  onModelChange: (field: ClaudeModelEnvField, value: string) => void;

  // Speed Test Endpoints
  speedTestEndpoints: EndpointCandidate[];

  // API Format (for Claude-compatible providers that need request/response conversion)
  apiFormat: ClaudeApiFormat;
  onApiFormatChange: (format: ClaudeApiFormat) => void;

  // Auth Field (ANTHROPIC_AUTH_TOKEN or ANTHROPIC_API_KEY)
  apiKeyField: ClaudeApiKeyField;
  onApiKeyFieldChange: (field: ClaudeApiKeyField) => void;

  // Full URL mode
  isFullUrl: boolean;
  onFullUrlChange: (value: boolean) => void;

  // Local proxy User-Agent override
  customUserAgent: string;
  onCustomUserAgentChange: (value: string) => void;
  localProxyHeadersOverride: string;
  onLocalProxyHeadersOverrideChange: (value: string) => void;
  localProxyBodyOverride: string;
  onLocalProxyBodyOverrideChange: (value: string) => void;

  /**
   * Layout: `classic` is the full form used by direct / routing; `stack` is the
   * simplified Stack mode panel (connection + model list + advanced), without
   * model mapping.
   */
  variant?: "classic" | "stack";
  /** Passed when the app is actually in direct mode: hint the consequence below the format when a format needing routing conversion is selected. */
  directModeFormatNotice?: DirectModeFormatNotice;
  /** Model list of the Stack layout (the first row is this provider's default model). */
  stackModelRows?: ClaudeStackModelRow[];
  onStackModelRowsChange?: (rows: ClaudeStackModelRow[]) => void;
}

export function ClaudeFormFields({
  providerId,
  shouldShowApiKey,
  apiKey,
  onApiKeyChange,
  category,
  shouldShowApiKeyLink,
  websiteUrl,
  isPartner,
  partnerPromotionKey,
  isCopilotPreset,
  usesOAuth,
  isCopilotAuthenticated,
  selectedGitHubAccountId,
  onGitHubAccountSelect,
  onManageAuthAccounts,
  isCodexOauthPreset,
  isCodexOauthAuthenticated,
  selectedCodexAccountId,
  onCodexAccountSelect,
  codexFastMode,
  onCodexFastModeChange,
  isXaiOauthPreset,
  isXaiOauthAuthenticated,
  selectedXaiAccountId,
  onXaiAccountSelect,
  templateValueEntries,
  templateValues,
  templatePresetName,
  onTemplateValueChange,
  shouldShowSpeedTest,
  baseUrl,
  onBaseUrlChange,
  isEndpointModalOpen,
  onEndpointModalToggle,
  onCustomEndpointsChange,
  autoSelect,
  onAutoSelectChange,
  showEndpointTools = true,
  shouldShowModelSelector,
  claudeModel,
  defaultHaikuModel,
  defaultHaikuModelName,
  defaultSonnetModel,
  defaultSonnetModelName,
  defaultOpusModel,
  defaultOpusModelName,
  defaultFableModel,
  defaultFableModelName,
  subagentModel,
  maxContextTokens = "",
  onModelChange,
  speedTestEndpoints,
  apiFormat,
  onApiFormatChange,
  apiKeyField,
  onApiKeyFieldChange,
  isFullUrl,
  onFullUrlChange,
  customUserAgent,
  onCustomUserAgentChange,
  localProxyHeadersOverride,
  onLocalProxyHeadersOverrideChange,
  localProxyBodyOverride,
  onLocalProxyBodyOverrideChange,
  variant = "classic",
  directModeFormatNotice,
  stackModelRows = [],
  onStackModelRowsChange,
}: ClaudeFormFieldsProps) {
  const { t } = useTranslation();
  const hasRequestOverrides = Boolean(
    localProxyHeadersOverride.trim() || localProxyBodyOverride.trim(),
  );
  const hasAnyAdvancedValue = !!(
    claudeModel ||
    defaultHaikuModel ||
    defaultSonnetModel ||
    defaultOpusModel ||
    defaultFableModel ||
    subagentModel ||
    (!isXaiOauthPreset && !isCodexOauthPreset && apiFormat !== "anthropic") ||
    apiKeyField !== "ANTHROPIC_AUTH_TOKEN" ||
    isFullUrl ||
    customUserAgent ||
    hasRequestOverrides
  );
  const [advancedExpanded, setAdvancedExpanded] = useState(
    isXaiOauthPreset ? false : hasAnyAdvancedValue,
  );

  // Auto expand after a preset fills advanced values (only collapsed →
  // expanded, never auto collapses)
  useEffect(() => {
    if (isXaiOauthPreset) {
      setAdvancedExpanded(false);
    } else if (hasAnyAdvancedValue) {
      setAdvancedExpanded(true);
    }
  }, [hasAnyAdvancedValue, isXaiOauthPreset]);

  // The advanced section of the Stack layout has only full URL, User-Agent and
  // request overrides, and expands only if on or filled.
  const [stackAdvancedExpanded, setStackAdvancedExpanded] = useState(
    isFullUrl || !!customUserAgent || hasRequestOverrides,
  );

  // List of models available to Copilot
  const [copilotModels, setCopilotModels] = useState<CopilotModel[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const copilotModelsRequestRef = useRef(0);

  // List of models available to Codex OAuth
  const [codexOauthModels, setCodexOauthModels] = useState<FetchedModel[]>([]);
  const [codexOauthModelsLoading, setCodexOauthModelsLoading] = useState(false);
  const codexOauthModelsRequestRef = useRef(0);

  const [xaiOauthModels, setXaiOauthModels] = useState<FetchedModel[]>([]);
  const [xaiOauthModelsLoading, setXaiOauthModelsLoading] = useState(false);
  const xaiOauthModelsRequestRef = useRef(0);
  const fallbackUsesOneM = hasClaudeOneMMarker(claudeModel);

  // Generic model fetching (non-Copilot providers)
  const [fetchedModels, setFetchedModels] = useState<FetchedModel[]>([]);
  const [isFetchingModels, setIsFetchingModels] = useState(false);

  // After the model list of the aggregation layout is fetched successfully,
  // open the selection popup directly without a success message.
  const opensModelPicker = variant === "stack" && !!onStackModelRowsChange;
  const showModelFetchResult = useCallback(
    (count: number) => {
      if (count === 0) {
        toast.info(t("providerForm.fetchModelsEmpty"));
      } else if (!opensModelPicker) {
        toast.success(t("providerForm.fetchModelsSuccess", { count }));
      }
    },
    [opensModelPicker, t],
  );

  const handleFetchModels = useCallback(() => {
    if (!baseUrl || !apiKey) {
      showFetchModelsError(null, t, {
        hasApiKey: !!apiKey,
        hasBaseUrl: !!baseUrl,
      });
      return;
    }
    // When baseURL is still a preset's default, prefer the modelsUrl override
    // on the preset, avoiding one more failing candidate request (e.g. DeepSeek
    // serves /models at the root rather than under the /anthropic subpath)
    const matchedPreset = providerPresets.find((p) => {
      const env = (p.settingsConfig as { env?: Record<string, string> })?.env;
      return env?.ANTHROPIC_BASE_URL === baseUrl;
    });
    const modelsUrl = matchedPreset?.modelsUrl;

    setIsFetchingModels(true);
    fetchModelsForConfig(
      baseUrl,
      apiKey,
      isFullUrl,
      modelsUrl,
      customUserAgent,
      {
        requestHeaders: modelFetchRequestHeaders(localProxyHeadersOverride),
      },
    )
      .then((models) => {
        setFetchedModels(models);
        showModelFetchResult(models.length);
      })
      .catch((err) => {
        console.warn("[ModelFetch] Failed:", err);
        showFetchModelsError(err, t);
      })
      .finally(() => setIsFetchingModels(false));
  }, [
    baseUrl,
    apiKey,
    isFullUrl,
    customUserAgent,
    localProxyHeadersOverride,
    showModelFetchResult,
    t,
  ]);

  const handleFetchCopilotModels = useCallback(() => {
    if (!isCopilotAuthenticated) {
      toast.error(
        t("copilot.loginRequired", {
          defaultValue: "请先登录 GitHub Copilot",
        }),
      );
      return;
    }

    const requestId = copilotModelsRequestRef.current + 1;
    copilotModelsRequestRef.current = requestId;
    setModelsLoading(true);
    const fetchModels = selectedGitHubAccountId
      ? copilotGetModelsForAccount(selectedGitHubAccountId)
      : copilotGetModels();

    fetchModels
      .then((models) => {
        if (copilotModelsRequestRef.current !== requestId) return;
        setCopilotModels(models);
        showModelFetchResult(models.length);
      })
      .catch((err) => {
        if (copilotModelsRequestRef.current !== requestId) return;
        console.warn("[Copilot] Failed to fetch models:", err);
        toast.error(
          t("copilot.loadModelsFailed", {
            defaultValue: "加载 Copilot 模型列表失败",
          }),
        );
      })
      .finally(() => {
        if (copilotModelsRequestRef.current === requestId) {
          setModelsLoading(false);
        }
      });
  }, [
    isCopilotAuthenticated,
    selectedGitHubAccountId,
    showModelFetchResult,
    t,
  ]);

  const handleFetchCodexOauthModels = useCallback(() => {
    if (!isCodexOauthAuthenticated) {
      toast.error(
        t("codexOauth.loginRequired", {
          defaultValue: "请先登录 ChatGPT 账号",
        }),
      );
      return;
    }

    const requestId = codexOauthModelsRequestRef.current + 1;
    codexOauthModelsRequestRef.current = requestId;
    setCodexOauthModelsLoading(true);
    fetchCodexOauthModels(selectedCodexAccountId)
      .then((models) => {
        if (codexOauthModelsRequestRef.current !== requestId) return;
        setCodexOauthModels(models);
        showModelFetchResult(models.length);
      })
      .catch((err) => {
        if (codexOauthModelsRequestRef.current !== requestId) return;
        console.warn("[CodexOAuth] Failed to fetch models:", err);
        showFetchModelsError(err, t);
      })
      .finally(() => {
        if (codexOauthModelsRequestRef.current === requestId) {
          setCodexOauthModelsLoading(false);
        }
      });
  }, [
    isCodexOauthAuthenticated,
    selectedCodexAccountId,
    showModelFetchResult,
    t,
  ]);

  const handleFetchXaiOauthModels = useCallback(() => {
    if (!isXaiOauthAuthenticated) {
      toast.error(
        t("xaiOauth.loginRequired", {
          defaultValue: "请先登录 xAI 账号",
        }),
      );
      return;
    }

    const requestId = xaiOauthModelsRequestRef.current + 1;
    xaiOauthModelsRequestRef.current = requestId;
    setXaiOauthModelsLoading(true);
    fetchXaiOauthModels(selectedXaiAccountId)
      .then((models) => {
        if (xaiOauthModelsRequestRef.current !== requestId) return;
        setXaiOauthModels(models);
        showModelFetchResult(models.length);
      })
      .catch((err) => {
        if (xaiOauthModelsRequestRef.current !== requestId) return;
        console.warn("[XaiOAuth] Failed to fetch models:", err);
        showFetchModelsError(err, t);
      })
      .finally(() => {
        if (xaiOauthModelsRequestRef.current === requestId) {
          setXaiOauthModelsLoading(false);
        }
      });
  }, [isXaiOauthAuthenticated, selectedXaiAccountId, showModelFetchResult, t]);

  useEffect(() => {
    copilotModelsRequestRef.current += 1;
    setCopilotModels([]);
    setModelsLoading(false);
  }, [isCopilotPreset, isCopilotAuthenticated, selectedGitHubAccountId]);

  useEffect(() => {
    codexOauthModelsRequestRef.current += 1;
    setCodexOauthModels([]);
    setCodexOauthModelsLoading(false);
  }, [isCodexOauthPreset, isCodexOauthAuthenticated, selectedCodexAccountId]);

  useEffect(() => {
    xaiOauthModelsRequestRef.current += 1;
    setXaiOauthModels([]);
    setXaiOauthModelsLoading(false);
  }, [isXaiOauthPreset, isXaiOauthAuthenticated, selectedXaiAccountId]);

  const modelFetchLoading = isCopilotPreset
    ? modelsLoading
    : isCodexOauthPreset
      ? codexOauthModelsLoading
      : isXaiOauthPreset
        ? xaiOauthModelsLoading
        : isFetchingModels;
  const handleModelFetchClick = isCopilotPreset
    ? handleFetchCopilotModels
    : isCodexOauthPreset
      ? handleFetchCodexOauthModels
      : isXaiOauthPreset
        ? handleFetchXaiOauthModels
        : handleFetchModels;

  // Model input: supports manual typing + dropdown selection
  const renderModelInput = (
    id: string,
    value: string,
    field: ClaudeModelEnvField,
    placeholder?: string,
    onValueChange?: (value: string) => void,
  ) => {
    const updateValue =
      onValueChange ?? ((next: string) => onModelChange(field, next));

    if (isCodexOauthPreset) {
      return (
        <ModelInputWithFetch
          id={id}
          value={value}
          onChange={updateValue}
          placeholder={placeholder}
          fetchedModels={codexOauthModels}
          isLoading={codexOauthModelsLoading}
        />
      );
    }

    if (isXaiOauthPreset) {
      return (
        <ModelInputWithFetch
          id={id}
          value={value}
          onChange={updateValue}
          placeholder={placeholder}
          fetchedModels={xaiOauthModels}
          isLoading={xaiOauthModelsLoading}
        />
      );
    }

    if (isCopilotPreset && copilotModels.length > 0) {
      // Reuse the searchable dropdown by mapping Copilot models to FetchedModel.
      const copilotFetchedModels: FetchedModel[] = copilotModels.map((m) => ({
        id: m.id,
        ownedBy: m.vendor || null,
      }));

      return (
        <div className="flex gap-1">
          <Input
            id={id}
            type="text"
            value={value}
            onChange={(e) => updateValue(e.target.value)}
            placeholder={placeholder}
            autoComplete="off"
            className="flex-1"
          />
          <ModelDropdown models={copilotFetchedModels} onSelect={updateValue} />
        </div>
      );
    }

    if (isCopilotPreset && modelsLoading) {
      return (
        <div className="flex gap-1">
          <Input
            id={id}
            type="text"
            value={value}
            onChange={(e) => updateValue(e.target.value)}
            placeholder={placeholder}
            autoComplete="off"
            className="flex-1"
          />
          <Button variant="outline" size="icon" className="shrink-0" disabled>
            <Loader2 className="h-4 w-4 animate-spin" />
          </Button>
        </div>
      );
    }

    if (isCopilotPreset) {
      return (
        <Input
          id={id}
          type="text"
          value={value}
          onChange={(e) => updateValue(e.target.value)}
          placeholder={placeholder}
          autoComplete="off"
        />
      );
    }

    // Ordinary providers: use ModelInputWithFetch (the fetch button is next to
    // the section title)
    return (
      <ModelInputWithFetch
        id={id}
        value={value}
        onChange={updateValue}
        placeholder={placeholder}
        fetchedModels={fetchedModels}
        isLoading={isFetchingModels}
      />
    );
  };

  type ModelRoleRow = {
    role: "sonnet" | "opus" | "fable" | "haiku" | "subagent";
    label: string;
    model: string;
    displayName?: string;
    modelField: ClaudeModelEnvField;
    displayNameField?: ClaudeModelEnvField;
    inputId: string;
    supportsOneM: boolean;
  };

  const modelRoleRows: ModelRoleRow[] = [
    {
      role: "sonnet",
      label: t("providerForm.modelRoleSonnet", { defaultValue: "Sonnet" }),
      model: defaultSonnetModel,
      displayName: defaultSonnetModelName,
      modelField: "ANTHROPIC_DEFAULT_SONNET_MODEL",
      displayNameField: "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
      inputId: "claudeDefaultSonnetModel",
      supportsOneM: true,
    },
    {
      role: "opus",
      label: t("providerForm.modelRoleOpus", { defaultValue: "Opus" }),
      model: defaultOpusModel,
      displayName: defaultOpusModelName,
      modelField: "ANTHROPIC_DEFAULT_OPUS_MODEL",
      displayNameField: "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
      inputId: "claudeDefaultOpusModel",
      supportsOneM: true,
    },
    {
      role: "fable",
      label: t("providerForm.modelRoleFable", { defaultValue: "Fable" }),
      model: defaultFableModel,
      displayName: defaultFableModelName,
      modelField: "ANTHROPIC_DEFAULT_FABLE_MODEL",
      displayNameField: "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
      inputId: "claudeDefaultFableModel",
      supportsOneM: true,
    },
    {
      role: "haiku",
      label: t("providerForm.modelRoleHaiku", { defaultValue: "Haiku" }),
      model: defaultHaikuModel,
      displayName: defaultHaikuModelName,
      modelField: "ANTHROPIC_DEFAULT_HAIKU_MODEL",
      displayNameField: "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
      inputId: "claudeDefaultHaikuModel",
      supportsOneM: false,
    },
    {
      role: "subagent",
      label: t("providerForm.modelRoleSubagent", {
        defaultValue: "Subagent",
      }),
      model: subagentModel,
      modelField: "CLAUDE_CODE_SUBAGENT_MODEL",
      inputId: "claudeCodeSubagentModel",
      supportsOneM: true,
    },
  ];

  const handleRoleModelChange = (row: ModelRoleRow, value: string) => {
    const oldModelBase = stripClaudeOneMMarker(row.model).trim();
    const normalizedValue = row.supportsOneM
      ? value
      : stripClaudeOneMMarker(value);
    const nextModelBase = stripClaudeOneMMarker(normalizedValue).trim();
    const displayName = row.displayName?.trim() ?? "";
    const shouldSyncDisplayName = !displayName || displayName === oldModelBase;
    onModelChange(row.modelField, normalizedValue);
    if (row.displayNameField && shouldSyncDisplayName) {
      onModelChange(row.displayNameField, nextModelBase);
    }
  };

  const handleRoleOneMChange = (row: ModelRoleRow, enabled: boolean) => {
    if (!row.supportsOneM) return;
    handleRoleModelChange(row, setClaudeOneMMarker(row.model, enabled));
  };

  const oauthSections = (
    <>
      {/* GitHub Copilot OAuth authentication */}
      {isCopilotPreset && (
        <CopilotAuthSection
          mode="select"
          selectedAccountId={selectedGitHubAccountId}
          onAccountSelect={onGitHubAccountSelect}
          onManageAccounts={
            onManageAuthAccounts
              ? () => onManageAuthAccounts("github_copilot")
              : undefined
          }
        />
      )}

      {/* Codex OAuth authentication (ChatGPT Plus/Pro) */}
      {isCodexOauthPreset && (
        <CodexOAuthSection
          mode="select"
          selectedAccountId={selectedCodexAccountId}
          onAccountSelect={onCodexAccountSelect}
          onManageAccounts={
            onManageAuthAccounts
              ? () => onManageAuthAccounts("codex_oauth")
              : undefined
          }
          fastModeEnabled={codexFastMode}
          onFastModeChange={onCodexFastModeChange}
        />
      )}

      {isXaiOauthPreset && (
        <XaiOAuthSection
          selectedAccountId={selectedXaiAccountId}
          onAccountSelect={onXaiAccountSelect}
        />
      )}
    </>
  );

  const apiKeySection = (
    <>
      {/* API Key input (shown for non-OAuth presets) */}
      {shouldShowApiKey && !usesOAuth && (
        <ApiKeySection
          value={apiKey}
          onChange={onApiKeyChange}
          category={category}
          required
          shouldShowLink={shouldShowApiKeyLink}
          websiteUrl={websiteUrl}
          isPartner={isPartner}
          partnerPromotionKey={partnerPromotionKey}
        />
      )}
    </>
  );

  const templateSection = (
    <>
      {/* Template variable inputs */}
      {templateValueEntries.length > 0 && (
        <div className="space-y-3">
          <FormLabel>
            {t("providerForm.parameterConfig", {
              name: templatePresetName,
              defaultValue: `${templatePresetName} 参数配置`,
            })}
          </FormLabel>
          <div className="space-y-4">
            {templateValueEntries.map(([key, config]) => (
              <div key={key} className="space-y-2">
                <FormLabel htmlFor={`template-${key}`}>
                  {config.label}
                </FormLabel>
                <Input
                  id={`template-${key}`}
                  type="text"
                  required
                  value={
                    templateValues[key]?.editorValue ??
                    config.editorValue ??
                    config.defaultValue ??
                    ""
                  }
                  onChange={(e) => onTemplateValueChange(key, e.target.value)}
                  placeholder={config.placeholder || config.label}
                  autoComplete="off"
                />
              </div>
            ))}
          </div>
        </div>
      )}
    </>
  );

  // Field explanations all go into the "?" after the field name (consistent
  // with the Codex form); the page keeps only consequence hints.
  const endpointHint =
    apiFormat === "openai_responses"
      ? t("providerForm.apiHintResponses")
      : apiFormat === "openai_chat"
        ? t("providerForm.apiHintOAI")
        : apiFormat === "gemini_native"
          ? t("providerForm.apiHintGeminiNative")
          : t("providerForm.apiHint");

  const endpointSection = (
    <>
      {/* Base URL input; not shown for Codex / xAI managed account cards, whose upstream address is fixed by the backend */}
      {shouldShowSpeedTest && !isCodexOauthPreset && !isXaiOauthPreset && (
        <EndpointField
          id="baseUrl"
          label={t("providerForm.apiEndpoint")}
          value={baseUrl}
          onChange={onBaseUrlChange}
          placeholder={t("providerForm.apiEndpointPlaceholder")}
          help={endpointHint}
          showManageButton={showEndpointTools}
          onManageClick={
            showEndpointTools ? () => onEndpointModalToggle(true) : undefined
          }
        />
      )}
    </>
  );

  const speedTestModal = (
    <>
      {/* Endpoint speed test popup */}
      {shouldShowSpeedTest && showEndpointTools && isEndpointModalOpen && (
        <EndpointSpeedTest
          appId="claude"
          providerId={providerId}
          value={baseUrl}
          onChange={onBaseUrlChange}
          initialEndpoints={speedTestEndpoints}
          visible={isEndpointModalOpen}
          onClose={() => onEndpointModalToggle(false)}
          autoSelect={autoSelect}
          onAutoSelectChange={onAutoSelectChange}
          onCustomEndpointsChange={onCustomEndpointsChange}
        />
      )}
    </>
  );

  // Upstream format and auth field: in advanced options for the classic layout,
  // in the connection area for the Stack layout.
  const apiFormatLabel = t("providerForm.apiFormat", {
    defaultValue: "上游格式",
  });

  const apiFormatField = (
    <>
      {/* Upstream format selection (shown only for non cloud service providers; the format of xAI and Codex managed account cards is fixed by the backend) */}
      {category !== "cloud_provider" &&
        !isXaiOauthPreset &&
        !isCodexOauthPreset && (
          <div className="space-y-2">
            <div className="flex items-center gap-0.5">
              <FormLabel htmlFor="apiFormat">{apiFormatLabel}</FormLabel>
              <HelpTip title={apiFormatLabel}>
                {t("providerForm.apiFormatHelp", {
                  defaultValue:
                    "看供应商原生支持哪种协议：Anthropic Messages 原样转发、不转换格式；其余三种由路由转成 Anthropic Messages。",
                })}
              </HelpTip>
            </div>
            <Select value={apiFormat} onValueChange={onApiFormatChange}>
              <SelectTrigger id="apiFormat" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="anthropic">
                  {t("providerForm.apiFormatAnthropic", {
                    defaultValue: "Anthropic Messages (原生)",
                  })}
                </SelectItem>
                <SelectItem value="openai_chat">
                  {t("providerForm.apiFormatOpenAIChat", {
                    defaultValue: "OpenAI Chat Completions (需转换)",
                  })}
                </SelectItem>
                <SelectItem value="openai_responses">
                  {t("providerForm.apiFormatOpenAIResponses", {
                    defaultValue: "OpenAI Responses API (需转换)",
                  })}
                </SelectItem>
                <SelectItem value="gemini_native">
                  {t("providerForm.apiFormatGeminiNative", {
                    defaultValue: "Gemini Native generateContent (需转换)",
                  })}
                </SelectItem>
              </SelectContent>
            </Select>
            {directModeFormatNotice && apiFormat !== "anthropic" && (
              <DirectModeFormatWarning notice={directModeFormatNotice} />
            )}
          </div>
        )}
    </>
  );

  // Auth field selector
  const authFieldLabel = t("providerForm.authField", {
    defaultValue: "认证字段",
  });
  const authFieldSelect = (
    <div className="space-y-2">
      <div className="flex items-center gap-0.5">
        <FormLabel>{authFieldLabel}</FormLabel>
        <HelpTip title={authFieldLabel}>
          {t("providerForm.authFieldHint", {
            defaultValue:
              "直连时是写进 settings.json 的变量名；经过路由时，AUTH_TOKEN 以 Bearer、API_KEY 以 x-api-key 发给上游。",
          })}
        </HelpTip>
      </div>
      <Select
        value={apiKeyField}
        onValueChange={(v) => onApiKeyFieldChange(v as ClaudeApiKeyField)}
      >
        <SelectTrigger>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="ANTHROPIC_AUTH_TOKEN">
            {t("providerForm.authFieldAuthToken", {
              defaultValue: "ANTHROPIC_AUTH_TOKEN（默认）",
            })}
          </SelectItem>
          <SelectItem value="ANTHROPIC_API_KEY">
            {t("providerForm.authFieldApiKey", {
              defaultValue: "ANTHROPIC_API_KEY",
            })}
          </SelectItem>
        </SelectContent>
      </Select>
    </div>
  );

  const fallbackModelLabel = t("providerForm.fallbackModelLabel", {
    defaultValue: "默认兜底模型",
  });
  // Only third-party endpoints fail to recognize original Claude model names:
  // direct looks at the Haiku tier used by background tasks, routing looks at
  // the fallback model itself.
  const usesThirdPartyEndpoint =
    category !== "official" && category !== "cloud_provider";
  const fallbackModelMissing =
    usesThirdPartyEndpoint &&
    !(directModeFormatNotice ? defaultHaikuModel : claudeModel).trim();

  // Full URL follows the address box: the address of managed account cards is
  // fixed by the backend and has no such switch.
  const fullUrlToggle = shouldShowSpeedTest &&
    showEndpointTools &&
    !isCodexOauthPreset &&
    !isXaiOauthPreset && (
      <FullUrlToggle
        checked={isFullUrl}
        onCheckedChange={onFullUrlChange}
        geminiNative={apiFormat === "gemini_native"}
      />
    );

  // Both items take effect only in routing and aggregation modes: say so once
  // at the start of the group, with each one's effect in the "?" after the
  // field name.
  const userAgentAndOverrides = (
    <>
      <p className="text-xs leading-relaxed text-fg-2">
        {t("codexConfig.routeOnlySettingsHint", {
          defaultValue: "以下两项只在路由、聚合模式下生效。",
        })}
      </p>
      <CustomUserAgentField
        id="claude-custom-user-agent"
        value={customUserAgent}
        onChange={onCustomUserAgentChange}
        help={t("providerForm.customUserAgentHelp", {
          defaultValue: "替换转发到供应商的请求里的 User-Agent。",
        })}
      />
      <div className="border-t border-border pt-3">
        <LocalProxyRequestOverridesField
          headersJson={localProxyHeadersOverride}
          bodyJson={localProxyBodyOverride}
          onHeadersJsonChange={onLocalProxyHeadersOverrideChange}
          onBodyJsonChange={onLocalProxyBodyOverrideChange}
          help={t("providerForm.localProxyRequestOverridesHelp", {
            defaultValue: "作用于格式转换后发给上游的请求。",
          })}
        />
      </div>
    </>
  );

  if (variant === "stack") {
    // Batch model checking uses the upstream list corresponding to the current
    // preset.
    const stackFetchedModels: FetchedModel[] = isCopilotPreset
      ? copilotModels.map((m) => ({ id: m.id, ownedBy: m.vendor || null }))
      : isCodexOauthPreset
        ? codexOauthModels
        : isXaiOauthPreset
          ? xaiOauthModels
          : fetchedModels;
    // The auth field is meaningful only for Anthropic format providers with a
    // self-filled Key; put it next to the Key.
    const showAuthField =
      shouldShowApiKey &&
      !usesOAuth &&
      !isCodexOauthPreset &&
      !isXaiOauthPreset &&
      apiFormat === "anthropic";

    return (
      <>
        {oauthSections}
        {apiFormatField}
        {apiKeySection}
        {showAuthField && authFieldSelect}
        {templateSection}
        {endpointSection}
        {speedTestModal}

        {onStackModelRowsChange && (
          <ClaudeStackModelsField
            rows={stackModelRows}
            onRowsChange={onStackModelRowsChange}
            fetchedModels={stackFetchedModels}
            onFetchModels={handleModelFetchClick}
            isFetchingModels={modelFetchLoading}
            baseUrl={baseUrl}
          />
        )}

        {/* The advanced section has only UA and request overrides; Copilot forwarding skips both, so the whole block is not shown */}
        {!isCopilotPreset && (
          <Collapsible
            open={stackAdvancedExpanded}
            onOpenChange={setStackAdvancedExpanded}
            className="rounded-lg border border-border p-4"
          >
            <CollapsibleTrigger asChild>
              <Button
                type="button"
                variant={null}
                size="sm"
                className="h-8 w-full justify-start gap-1.5 px-0 text-sm font-medium text-fg-1 hover:opacity-70"
              >
                {stackAdvancedExpanded ? (
                  <ChevronDown className="h-4 w-4" />
                ) : (
                  <ChevronRight className="h-4 w-4" />
                )}
                {t("providerForm.advancedOptionsToggle")}
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent className="space-y-4 pt-2">
              {fullUrlToggle && (
                <div className="border-b border-border pb-3">
                  {fullUrlToggle}
                </div>
              )}
              {userAgentAndOverrides}
            </CollapsibleContent>
          </Collapsible>
        )}
      </>
    );
  }

  return (
    <>
      {oauthSections}
      {apiKeySection}
      {templateSection}
      {endpointSection}
      {speedTestModal}

      {shouldShowModelSelector && (
        <Collapsible
          open={advancedExpanded}
          onOpenChange={setAdvancedExpanded}
          className="rounded-lg border border-border p-4"
        >
          <CollapsibleTrigger asChild>
            <Button
              type="button"
              variant={null}
              size="sm"
              className="h-8 w-full justify-start gap-1.5 px-0 text-sm font-medium text-fg-1 hover:opacity-70"
            >
              {advancedExpanded ? (
                <ChevronDown className="h-4 w-4" />
              ) : (
                <ChevronRight className="h-4 w-4" />
              )}
              {t("providerForm.advancedOptionsToggle")}
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="space-y-4 pt-2">
            {apiFormatField}

            {fullUrlToggle}

            {/*
             * The auth field only decides the auth header of Anthropic format
             * upstreams (OpenAI format always uses Bearer); Copilot uses it to
             * decide which variable the placeholder is written into; auth of
             * Codex / xAI managed account cards is injected by the backend.
             */}
            {!isCodexOauthPreset &&
              !isXaiOauthPreset &&
              (apiFormat === "anthropic" || isCopilotPreset) &&
              authFieldSelect}

            {/* Model mapping */}
            <div className="space-y-1 border-t border-border pt-2">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-0.5">
                  <FormLabel>{t("providerForm.modelMappingLabel")}</FormLabel>
                  <HelpTip title={t("providerForm.modelMappingLabel")}>
                    {t("providerForm.modelMappingHint")}
                  </HelpTip>
                </div>
                <div className="flex gap-2">
                  {/* One-click setup button */}
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() => {
                      // Take values from the panel top to bottom, with the
                      // default fallback model used last.
                      const value =
                        defaultSonnetModel ||
                        defaultOpusModel ||
                        defaultFableModel ||
                        defaultHaikuModel ||
                        subagentModel ||
                        claudeModel;
                      if (value) {
                        for (const row of modelRoleRows) {
                          const roleValue = row.supportsOneM
                            ? value
                            : stripClaudeOneMMarker(value);
                          onModelChange(row.modelField, roleValue);
                          if (row.displayNameField) {
                            onModelChange(
                              row.displayNameField,
                              stripClaudeOneMMarker(roleValue),
                            );
                          }
                        }
                        toast.success(
                          t("providerForm.quickSetSuccess", {
                            defaultValue: "已将模型名称应用到所有角色",
                          }),
                        );
                      }
                    }}
                    disabled={
                      !claudeModel &&
                      !defaultHaikuModel &&
                      !defaultSonnetModel &&
                      !defaultOpusModel &&
                      !defaultFableModel &&
                      !subagentModel
                    }
                    className="h-7 gap-1"
                  >
                    <Wand2 className="h-3.5 w-3.5" />
                    {t("providerForm.quickSetModels", {
                      defaultValue: "一键设置",
                    })}
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={handleModelFetchClick}
                    disabled={modelFetchLoading}
                    className="h-7 gap-1"
                  >
                    {modelFetchLoading ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Download className="h-3.5 w-3.5" />
                    )}
                    {t("providerForm.fetchModels")}
                  </Button>
                </div>
              </div>
            </div>

            <div className="space-y-3">
              <div className="hidden grid-cols-[120px_1fr_minmax(0,1fr)_104px] gap-2 px-1 text-xs font-medium text-fg-2 md:grid">
                <span>
                  {t("providerForm.modelRoleLabel", {
                    defaultValue: "模型角色",
                  })}
                </span>
                <span>
                  {t("providerForm.modelDisplayNameLabel", {
                    defaultValue: "显示名称",
                  })}
                </span>
                <span>
                  {t("providerForm.requestModelLabel", {
                    defaultValue: "实际请求模型",
                  })}
                </span>
                <span>
                  {t("providerForm.modelOneMHeader", {
                    defaultValue: "声明支持 1M",
                  })}
                </span>
              </div>

              {modelRoleRows.map((row) => {
                const modelBase = stripClaudeOneMMarker(row.model);
                const usesOneM =
                  row.supportsOneM && hasClaudeOneMMarker(row.model);

                return (
                  <div
                    key={row.role}
                    className="grid grid-cols-1 gap-2 md:grid-cols-[120px_1fr_minmax(0,1fr)_104px]"
                  >
                    <div className="flex h-9 items-center rounded-md border border-input bg-subtle px-3 text-sm font-medium text-fg-2">
                      {row.label}
                    </div>
                    {row.displayNameField ? (
                      <Input
                        value={row.displayName ?? ""}
                        onChange={(event) =>
                          onModelChange(
                            row.displayNameField!,
                            event.target.value,
                          )
                        }
                        placeholder={
                          modelBase ||
                          t("providerForm.modelDisplayNamePlaceholder", {
                            defaultValue: "例如 DeepSeek V4 Pro",
                          })
                        }
                        autoComplete="off"
                      />
                    ) : (
                      <div className="flex h-9 items-center rounded-md border border-input bg-subtle px-3 text-sm text-fg-2">
                        {t("providerForm.modelNoDisplayName", {
                          defaultValue: "不显示在 /model 菜单",
                        })}
                      </div>
                    )}
                    {renderModelInput(
                      row.inputId,
                      modelBase,
                      row.modelField,
                      t("providerForm.modelPlaceholder", { defaultValue: "" }),
                      (value) =>
                        handleRoleModelChange(
                          row,
                          row.supportsOneM
                            ? setClaudeOneMMarker(value, usesOneM)
                            : stripClaudeOneMMarker(value),
                        ),
                    )}
                    {row.supportsOneM && (
                      <label className="flex h-9 items-center gap-2 text-sm text-fg-2">
                        <Checkbox
                          checked={usesOneM}
                          onCheckedChange={(checked) =>
                            handleRoleOneMChange(row, checked === true)
                          }
                        />
                        {t("providerForm.modelOneMLabel", {
                          defaultValue: "1M",
                        })}
                      </label>
                    )}
                  </div>
                );
              })}
            </div>

            <div className="space-y-2 border-t border-border pt-4">
              <div className="flex items-center gap-0.5">
                <FormLabel htmlFor="claudeModel">
                  {fallbackModelLabel}
                </FormLabel>
                {/* In direct mode it is Claude Code's main model; only through routing is it the fallback for empty tiers and unmatched tiers. */}
                <HelpTip title={fallbackModelLabel}>
                  {directModeFormatNotice
                    ? t("providerForm.fallbackModelHelpDirect", {
                        defaultValue:
                          "写进 ANTHROPIC_MODEL，是 Claude Code 启动时用的主模型。后台任务另用 Haiku 那一档。",
                      })
                    : t("providerForm.fallbackModelHelp", {
                        defaultValue:
                          "没落到 Sonnet、Opus、Fable、Haiku 任一档的请求，改用这个模型发给上游。",
                      })}
                </HelpTip>
              </div>
              <div className="grid grid-cols-1 gap-2 md:grid-cols-[1fr_minmax(0,104px)]">
                {renderModelInput(
                  "claudeModel",
                  stripClaudeOneMMarker(claudeModel),
                  "ANTHROPIC_MODEL",
                  t("providerForm.modelPlaceholder", { defaultValue: "" }),
                  (value) =>
                    onModelChange(
                      "ANTHROPIC_MODEL",
                      setClaudeOneMMarker(value, fallbackUsesOneM),
                    ),
                )}
                <label className="flex h-9 items-center gap-2 text-sm text-fg-2">
                  <Checkbox
                    checked={fallbackUsesOneM}
                    onCheckedChange={(checked) => {
                      const base = stripClaudeOneMMarker(claudeModel).trim();
                      if (!base) return;
                      onModelChange(
                        "ANTHROPIC_MODEL",
                        setClaudeOneMMarker(base, checked === true),
                      );
                    }}
                  />
                  {t("providerForm.modelOneMLabel", {
                    defaultValue: "1M",
                  })}
                </label>
              </div>
              {fallbackModelMissing && (
                <p className="text-xs leading-relaxed text-warning-text">
                  {directModeFormatNotice
                    ? t("providerForm.fallbackModelHaikuMissing", {
                        defaultValue:
                          "Haiku 一档没填：后台任务会用原始 Claude 模型名请求上游，第三方端点可能报错。",
                      })
                    : t("providerForm.fallbackModelMissing", {
                        defaultValue:
                          "没填：没落到任何一档的请求会用原始 Claude 模型名发给上游，可能报错。",
                      })}
                </p>
              )}
            </div>

            <div className="space-y-2 border-t border-border pt-4">
              <div className="flex items-center gap-0.5">
                <FormLabel htmlFor="claudeMaxContextTokens">
                  {t("providerForm.contextWindowLabel", {
                    defaultValue: "上下文窗口",
                  })}
                </FormLabel>
                <HelpTip
                  title={t("providerForm.contextWindowLabel", {
                    defaultValue: "上下文窗口",
                  })}
                >
                  {t("providerForm.contextWindowEnvHelp", {
                    defaultValue:
                      "写进 CLAUDE_CODE_MAX_CONTEXT_TOKENS，这家所有模型共用：200K、4M，或准确的 token 数。小于 1M 时要取消勾选模型上的 1M。大于 1M 在直连和聚合模式下生效；路由模式下 Claude Code 看到的是 claude-* 名字，最多 1M。",
                  })}
                </HelpTip>
              </div>
              <div className="max-w-40">
                <ContextWindowInput
                  id="claudeMaxContextTokens"
                  contextWindow={
                    parseContextWindow(maxContextTokens) ?? undefined
                  }
                  oneM={false}
                  onChange={({ contextWindow, oneM }) =>
                    onModelChange(
                      "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
                      String(contextWindow ?? (oneM ? ONE_M_WINDOW : "")),
                    )
                  }
                  placeholder={t("providerForm.contextWindowPlaceholder", {
                    defaultValue: "自动",
                  })}
                  aria-label={t("providerForm.contextWindowLabel", {
                    defaultValue: "上下文窗口",
                  })}
                />
              </div>
            </div>

            {/* Copilot requests are sent by the forwarding layer in the form of the Copilot client, and UA and request overrides are both skipped */}
            {!isCopilotPreset && (
              <div className="space-y-4 border-t border-border pt-4">
                {userAgentAndOverrides}
              </div>
            )}
          </CollapsibleContent>
        </Collapsible>
      )}
    </>
  );
}

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { HelpTip } from "@/components/ui/help-tip";
import { HoverTip } from "@/components/ui/hover-tip";
import { FormLabel } from "@/components/ui/form";
import { fieldClass, Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { toast } from "@/lib/toast";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Download,
  Loader2,
  Plus,
  Trash2,
} from "lucide-react";
import EndpointSpeedTest from "./EndpointSpeedTest";
import { CodexOAuthSection } from "./CodexOAuthSection";
import { CopilotAuthSection } from "./CopilotAuthSection";
import {
  ApiKeySection,
  DirectModeFormatWarning,
  EndpointField,
  FullUrlToggle,
  ModelDropdown,
  type DirectModeFormatNotice,
} from "./shared";
import { XaiOAuthSection } from "./XaiOAuthSection";
import {
  copilotGetModels,
  copilotGetModelsForAccount,
  type CopilotModel,
} from "@/lib/api/copilot";
import {
  fetchModelsForConfig,
  fetchXaiOauthModels,
  modelFetchRequestHeaders,
  showFetchModelsError,
  type FetchedModel,
} from "@/lib/api/model-fetch";
import { CustomUserAgentField } from "./CustomUserAgentField";
import {
  FetchedModelPicker,
  type FetchedModelSelection,
} from "./FetchedModelPicker";
import { LocalProxyRequestOverridesField } from "./LocalProxyRequestOverridesField";
import { cn } from "@/lib/utils";
import { useCommittableRef } from "@/hooks/useLatestRef";
import { useModelMetadataFill } from "@/hooks/useModelMetadataFill";
import { codexPresetModelSources } from "@/config/presetModelMetadata";
import {
  fillCodexCatalogModel,
  metadataFilledAnything,
} from "./modelMetadataFill";
import type {
  ClaudeApiKeyField,
  CodexApiFormat,
  CodexCopilotApiFormat,
  CodexCatalogModel,
  CodexChatReasoning,
  PromptCacheRoutingMode,
  ProviderCategory,
} from "@/types";
import type { ManagedAuthProvider } from "@/lib/api";
import type { AppId } from "@/lib/api";

interface EndpointCandidate {
  url: string;
}

export function isCopilotModelSupportedByCodex(
  model: CopilotModel,
  format: CodexCopilotApiFormat = "auto",
): boolean {
  const endpoints =
    format === "openai_responses"
      ? ["/responses", "/v1/responses"]
      : format === "openai_chat"
        ? ["/chat/completions", "/v1/chat/completions"]
        : [
            "/responses",
            "/v1/responses",
            "/chat/completions",
            "/v1/chat/completions",
          ];
  return (model.supported_endpoints ?? []).some((endpoint) =>
    endpoints.includes(
      endpoint.split("?")[0].replace(/\/+$/, "").toLowerCase(),
    ),
  );
}

export function resolveCopilotReportedPromptLimit(
  current: CodexCatalogModel["contextWindow"],
  reported: number | undefined,
): CodexCatalogModel["contextWindow"] {
  return reported ?? current;
}

interface CodexFormFieldsProps {
  appId?: AppId;
  providerId?: string;
  isCopilotPreset?: boolean;
  isCopilotAuthenticated?: boolean;
  selectedGitHubAccountId?: string | null;
  onGitHubAccountSelect?: (accountId: string | null) => void;
  // xAI OAuth managed preset (Grok subscription): hide the API Key / endpoint
  // inputs and attach the account selection section
  isXaiOauthPreset?: boolean;
  isXaiOauthAuthenticated?: boolean;
  selectedXaiAccountId?: string | null;
  onXaiAccountSelect?: (accountId: string | null) => void;
  // API Key
  codexApiKey: string;
  onApiKeyChange: (key: string) => void;
  category?: ProviderCategory;
  shouldShowApiKeyLink: boolean;
  websiteUrl: string;
  isPartner?: boolean;
  partnerPromotionKey?: string;
  isCodexOauthPreset?: boolean;
  selectedCodexAccountId?: string | null;
  onCodexAccountSelect?: (accountId: string | null) => void;
  onCodexAuthSelectionConfirmed?: () => void;
  onCodexAuthSelectionInvalidated?: () => void;
  onManageAuthAccounts?: (target: ManagedAuthProvider) => void;
  codexOauthSelectionLabel?: string;
  codexOauthNoneOptionLabel?: string;
  codexOauthNoneOptionDescription?: string;
  codexOauthAllowUnboundSelection?: boolean;
  codexOauthAllowUnboundSelectionWithoutStatus?: boolean;
  codexOauthNativeLoginOnly?: boolean;
  codexOauthRequireExplicitSelection?: boolean;

  // Base URL
  shouldShowSpeedTest: boolean;
  codexBaseUrl: string;
  onBaseUrlChange: (url: string) => void;
  isFullUrl: boolean;
  onFullUrlChange: (value: boolean) => void;
  isEndpointModalOpen: boolean;
  onEndpointModalToggle: (open: boolean) => void;
  onCustomEndpointsChange?: (endpoints: string[]) => void;
  autoSelect: boolean;
  onAutoSelectChange: (checked: boolean) => void;

  // Default model (config.toml top-level `model`)
  codexModel?: string;
  onModelChange?: (model: string) => void;

  // Subagent defaults (config.toml `[agents]`). Codex only: Grok Build has no
  // such keys, and the Stack layout omits them (subagents follow the main model).
  subagentModel?: string;
  onSubagentModelChange?: (model: string) => void;
  subagentReasoningEffort?: string;
  onSubagentReasoningEffortChange?: (effort: string) => void;

  // API Format
  // Note: wire_api is always "responses" for Codex; apiFormat controls proxy-layer conversion
  apiFormat: CodexApiFormat;
  onApiFormatChange: (format: CodexApiFormat) => void;
  copilotApiFormat?: CodexCopilotApiFormat;
  onCopilotApiFormatChange?: (format: CodexCopilotApiFormat) => void;
  // Auth field for the Anthropic Messages upstream (only used when apiFormat === "anthropic")
  anthropicAuthField: ClaudeApiKeyField;
  onAnthropicAuthFieldChange: (value: ClaudeApiKeyField) => void;
  // Anthropic path: whether to emulate the Claude Code client
  impersonateClaudeCode: boolean;
  onImpersonateClaudeCodeChange: (value: boolean) => void;
  // Anthropic path: output ceiling override (empty string = use default). Digits only.
  maxOutputTokens: string;
  onMaxOutputTokensChange: (value: string) => void;
  codexChatReasoning?: CodexChatReasoning;
  onCodexChatReasoningChange?: (value: CodexChatReasoning) => void;
  promptCacheRouting: PromptCacheRoutingMode;
  onPromptCacheRoutingChange: (value: PromptCacheRoutingMode) => void;

  // Model Catalog
  catalogModels?: CodexCatalogModel[];
  onCatalogModelsChange?: (models: CodexCatalogModel[]) => void;

  // Speed Test Endpoints
  speedTestEndpoints: EndpointCandidate[];

  // Local proxy User-Agent override
  customUserAgent: string;
  onCustomUserAgentChange: (value: string) => void;
  localProxyHeadersOverride: string;
  onLocalProxyHeadersOverrideChange: (value: string) => void;
  localProxyBodyOverride: string;
  onLocalProxyBodyOverrideChange: (value: string) => void;

  /**
   * Layout: `classic` is the full form used by direct / routing; `stack` is the
   * simplified Stack mode panel (connection + model list + advanced), with no
   * default model field; the first row of the list is the default model.
   */
  variant?: "classic" | "stack";
  /** Passed when the app is actually in direct mode: hint the consequence below the format when a format needing routing conversion is selected. */
  directModeFormatNotice?: DirectModeFormatNotice;
}

type CodexCatalogRow = CodexCatalogModel & { rowId: string };

function createCatalogRow(seed?: Partial<CodexCatalogModel>): CodexCatalogRow {
  return {
    rowId: crypto.randomUUID(),
    model: seed?.model ?? "",
    displayName: seed?.displayName ?? "",
    contextWindow: seed?.contextWindow ?? "",
    // Carry native-profile overrides verbatim (not user-editable in the row UI,
    // but must survive load->save so the official catalog fidelity is kept).
    ...(seed?.supportsParallelToolCalls !== undefined
      ? { supportsParallelToolCalls: seed.supportsParallelToolCalls }
      : {}),
    ...(seed?.inputModalities ? { inputModalities: seed.inputModalities } : {}),
    ...(seed?.baseInstructions
      ? { baseInstructions: seed.baseInstructions }
      : {}),
    ...(seed?.reasoningLevels && seed.reasoningLevels.length > 0
      ? { reasoningLevels: seed.reasoningLevels }
      : {}),
    ...(seed?.defaultReasoningLevel
      ? { defaultReasoningLevel: seed.defaultReasoningLevel }
      : {}),
  };
}

// With a model list the first row is the default model (`model`). In old data
// the default model can be any row of the list; such a row is moved to the
// front for display; if not in the list nothing moves.
function withDefaultModelFirst<T extends CodexCatalogModel>(
  models: T[],
  defaultModel: string,
): T[] {
  const target = defaultModel.trim();
  const index = target
    ? models.findIndex((model) => model.model.trim() === target)
    : -1;
  if (index <= 0) return models;
  return [models[index], ...models.filter((_, i) => i !== index)];
}

// Compares rows (with rowId) to incoming models (without) by data fields only,
// so both sync effects can use the same equality definition. Hidden native-profile
// fields are included so switching between providers with identical visible fields
// but different base_instructions / tools / modalities still rebuilds the rows.
function catalogRowsMatchModels(
  rows: CodexCatalogModel[],
  models: CodexCatalogModel[],
): boolean {
  if (rows.length !== models.length) return false;
  return rows.every((row, i) => {
    const incoming = models[i];
    return (
      row.model === (incoming.model ?? "") &&
      (row.displayName ?? "") === (incoming.displayName ?? "") &&
      String(row.contextWindow ?? "") ===
        String(incoming.contextWindow ?? "") &&
      (row.supportsParallelToolCalls ?? null) ===
        (incoming.supportsParallelToolCalls ?? null) &&
      (row.baseInstructions ?? "") === (incoming.baseInstructions ?? "") &&
      JSON.stringify(row.inputModalities ?? []) ===
        JSON.stringify(incoming.inputModalities ?? []) &&
      JSON.stringify(row.reasoningLevels ?? []) ===
        JSON.stringify(incoming.reasoningLevels ?? []) &&
      (row.defaultReasoningLevel ?? "") ===
        (incoming.defaultReasoningLevel ?? "")
    );
  });
}

// Reasoning effort levels Codex understands, in ascending depth order. The
// backend drops unknown values, so the UI only offers canonical ones.
const CODEX_REASONING_LEVELS = [
  "none",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
  "ultra",
] as const;

// Select value standing for "don't write the effort key" (Radix Select items
// can't use an empty string). Shared by the main and subagent effort pickers.
const EFFORT_INHERIT = "__inherit__";

// Trigger label for the picked levels, kept narrow for the catalog cell. Each
// run of three or more adjacent canonical levels collapses to "first → last"
// ("none, low → max" when minimal is skipped); a range never spans a gap, so
// it can't imply an unpicked level. Non-canonical order stays a plain list.
export function formatReasoningLevelsLabel(levels: string[]): string {
  const canonical = CODEX_REASONING_LEVELS as readonly string[];
  const positions = levels.map((level) => canonical.indexOf(level));
  const ordered = positions.every(
    (position, index) =>
      position >= 0 && (index === 0 || position > positions[index - 1]),
  );
  if (!ordered) return levels.join(", ");

  const parts: string[] = [];
  let runStart = 0;
  for (let index = 1; index <= levels.length; index++) {
    if (
      index < levels.length &&
      positions[index] === positions[index - 1] + 1
    ) {
      continue;
    }
    const run = levels.slice(runStart, index);
    if (run.length >= 3) {
      parts.push(`${run[0]} → ${run[run.length - 1]}`);
    } else {
      parts.push(...run);
    }
    runStart = index;
  }
  return parts.join(", ");
}

// Sentinel for the default-level Select: Radix Select forbids empty item
// values, so "back to Auto" needs a non-empty value mapped to undefined.
const AUTO_DEFAULT_REASONING_LEVEL = "__auto__";

function ReasoningLevelsEditor({
  levels,
  defaultLevel,
  onLevelsChange,
  onDefaultLevelChange,
}: {
  levels?: string[];
  defaultLevel?: string;
  onLevelsChange: (levels: string[] | undefined) => void;
  onDefaultLevelChange: (level: string | undefined) => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const selected = (levels ?? []).filter((level) =>
    (CODEX_REASONING_LEVELS as readonly string[]).includes(level),
  );

  const toggleLevel = (level: string) => {
    const picked = selected.includes(level)
      ? selected.filter((item) => item !== level)
      : [...selected, level];
    // Store in canonical ascending-depth order (not click order): the Codex
    // picker and the generated catalog both follow array order.
    const next = (CODEX_REASONING_LEVELS as readonly string[]).filter((item) =>
      picked.includes(item),
    );
    onLevelsChange(next.length > 0 ? next : undefined);
    if (defaultLevel && !next.includes(defaultLevel)) {
      onDefaultLevelChange(undefined);
    }
  };

  const triggerLabel =
    selected.length > 0
      ? formatReasoningLevelsLabel(selected)
      : t("codexConfig.reasoningLevelsNotSet", {
          defaultValue: "Not set",
        });

  // The label may be a range or truncated, so hovering spells out every
  // picked level plus the default one.
  const triggerTip =
    selected.length > 0 ? (
      <>
        <div>{selected.join(", ")}</div>
        {defaultLevel && (
          <div>
            {t("codexConfig.defaultReasoningLevelTip", {
              level: defaultLevel,
              defaultValue: "Default level: {{level}}",
            })}
          </div>
        )}
      </>
    ) : undefined;

  return (
    <Popover modal open={open} onOpenChange={setOpen}>
      <HoverTip content={triggerTip}>
        <PopoverTrigger asChild>
          <button
            type="button"
            role="combobox"
            aria-expanded={open}
            // Same look as the Input and Select in the same row, so row heights
            // align.
            className={cn(
              fieldClass,
              "flex h-8 items-center justify-between gap-1 whitespace-nowrap text-start data-[state=open]:border-ring data-[state=open]:ring-[3px] data-[state=open]:ring-ring/20",
            )}
          >
            <span
              className={cn("truncate", selected.length === 0 && "text-fg-3")}
            >
              {triggerLabel}
            </span>
            <ChevronDown className="h-4 w-4 shrink-0 opacity-50" />
          </button>
        </PopoverTrigger>
      </HoverTip>
      <PopoverContent
        side="bottom"
        align="start"
        sideOffset={6}
        avoidCollisions
        collisionPadding={8}
        className="z-[1000] w-[var(--radix-popover-trigger-width)] p-0 border-border"
      >
        <Command>
          <CommandInput
            placeholder={t("codexConfig.reasoningLevelsSearch", {
              defaultValue: "Search reasoning levels...",
            })}
          />
          <CommandList>
            <CommandEmpty>
              {t("codexConfig.reasoningLevelsEmpty", {
                defaultValue: "No levels",
              })}
            </CommandEmpty>
            <CommandGroup>
              {CODEX_REASONING_LEVELS.map((level) => (
                <CommandItem
                  key={level}
                  value={level}
                  onSelect={() => toggleLevel(level)}
                >
                  <Check
                    className={cn(
                      "mr-2 h-4 w-4",
                      selected.includes(level) ? "opacity-100" : "opacity-0",
                    )}
                  />
                  <span className="flex-1">{level}</span>
                </CommandItem>
              ))}
            </CommandGroup>
          </CommandList>
        </Command>
        {selected.length > 0 && (
          <div className="border-t border-border p-2">
            <span className="text-xs text-fg-2">
              {t("codexConfig.defaultReasoningLevelLabel", {
                defaultValue: "Default level",
              })}
            </span>
            <Select
              value={defaultLevel ?? AUTO_DEFAULT_REASONING_LEVEL}
              onValueChange={(value) =>
                onDefaultLevelChange(
                  value === AUTO_DEFAULT_REASONING_LEVEL ? undefined : value,
                )
              }
            >
              <SelectTrigger className="mt-1 h-8 w-full">
                <SelectValue
                  placeholder={t(
                    "codexConfig.defaultReasoningLevelPlaceholder",
                    { defaultValue: "Auto" },
                  )}
                />
              </SelectTrigger>
              {/* Must render above the enclosing z-[1000] popover: the
                  default SelectContent z-[100] would hide the menu behind
                  the panel when it flips upward. */}
              <SelectContent className="z-[1100]">
                <SelectItem value={AUTO_DEFAULT_REASONING_LEVEL}>
                  {t("codexConfig.defaultReasoningLevelPlaceholder", {
                    defaultValue: "Auto",
                  })}
                </SelectItem>
                {selected.map((level) => (
                  <SelectItem key={level} value={level}>
                    {level}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        )}
      </PopoverContent>
    </Popover>
  );
}

export function CodexFormFields({
  appId = "codex",
  providerId,
  isCopilotPreset,
  isCopilotAuthenticated,
  selectedGitHubAccountId,
  onGitHubAccountSelect,
  isXaiOauthPreset,
  isXaiOauthAuthenticated,
  selectedXaiAccountId,
  onXaiAccountSelect,
  codexApiKey,
  onApiKeyChange,
  category,
  shouldShowApiKeyLink,
  websiteUrl,
  isPartner,
  partnerPromotionKey,
  isCodexOauthPreset = false,
  selectedCodexAccountId,
  onCodexAccountSelect,
  onCodexAuthSelectionConfirmed,
  onCodexAuthSelectionInvalidated,
  onManageAuthAccounts,
  codexOauthSelectionLabel,
  codexOauthNoneOptionLabel,
  codexOauthNoneOptionDescription,
  codexOauthAllowUnboundSelection,
  codexOauthAllowUnboundSelectionWithoutStatus,
  codexOauthNativeLoginOnly,
  codexOauthRequireExplicitSelection,
  shouldShowSpeedTest,
  codexBaseUrl,
  onBaseUrlChange,
  isFullUrl,
  onFullUrlChange,
  isEndpointModalOpen,
  onEndpointModalToggle,
  onCustomEndpointsChange,
  autoSelect,
  onAutoSelectChange,
  codexModel = "",
  onModelChange,
  subagentModel = "",
  onSubagentModelChange,
  subagentReasoningEffort = "",
  onSubagentReasoningEffortChange,
  apiFormat,
  onApiFormatChange,
  copilotApiFormat = "auto",
  onCopilotApiFormatChange,
  anthropicAuthField,
  onAnthropicAuthFieldChange,
  impersonateClaudeCode,
  onImpersonateClaudeCodeChange,
  maxOutputTokens,
  onMaxOutputTokensChange,
  codexChatReasoning = {},
  onCodexChatReasoningChange,
  promptCacheRouting,
  onPromptCacheRoutingChange,
  catalogModels = [],
  onCatalogModelsChange,
  speedTestEndpoints,
  customUserAgent,
  onCustomUserAgentChange,
  localProxyHeadersOverride,
  onLocalProxyHeadersOverrideChange,
  localProxyBodyOverride,
  onLocalProxyBodyOverrideChange,
  variant = "classic",
  directModeFormatNotice,
}: CodexFormFieldsProps) {
  const { t } = useTranslation();

  const [fetchedModels, setFetchedModels] = useState<FetchedModel[]>([]);
  const [isFetchingModels, setIsFetchingModels] = useState(false);
  // Fetch request sequence number: increments as soon as the request identity
  // (Base URL / full address switch / API Key / custom UA / Header overrides)
  // changes, clearing the old list and voiding in-flight responses: /models
  // results may be returned according to the Key's model grants or header
  // identity, and a leftover old list after changing account/headers would
  // mislead the choice
  const fetchModelsSeqRef = useRef(0);

  useEffect(() => {
    fetchModelsSeqRef.current += 1;
    setFetchedModels((prev) => (prev.length === 0 ? prev : []));
  }, [
    codexBaseUrl,
    isFullUrl,
    codexApiKey,
    customUserAgent,
    isCopilotPreset,
    copilotApiFormat,
    isCopilotAuthenticated,
    selectedGitHubAccountId,
    localProxyHeadersOverride,
    isXaiOauthPreset,
    isXaiOauthAuthenticated,
    selectedXaiAccountId,
  ]);
  // Reasoning capability is shown with the Chat format (only the Chat
  // Completions conversion path uses it); model mapping is always present
  // (catalog generated only when filled). Both are now decoupled from the
  // "routing takeover" concept.
  const effectiveApiFormat = isCopilotPreset
    ? copilotApiFormat === "auto"
      ? "openai_chat"
      : copilotApiFormat
    : apiFormat;
  const isChatFormat = effectiveApiFormat === "openai_chat";
  const isAnthropicFormat = effectiveApiFormat === "anthropic";
  // Grok Build reuses this form, but its semantics differ from Codex (no model
  // mapping, protocol declared by api_backend in TOML, and the request body is
  // not sent by Codex): the hint text is split by appId, with the corresponding
  // entries under grokBuild.*.
  const isGrokBuild = appId === "grokbuild";
  const canEditCatalog = Boolean(onCatalogModelsChange);
  // Cards with a model list (both layouts): the first row of the list is the
  // default model, with no separate default model box; the direct layout shows
  // the default model box only when the list is empty. Grok Build has no list,
  // and official cards do not show one.
  const firstRowIsDefault = canEditCatalog && category !== "official";
  const canEditReasoning = Boolean(onCodexChatReasoningChange);
  const supportsThinking =
    codexChatReasoning.supportsThinking === true ||
    codexChatReasoning.supportsEffort === true;
  const supportsEffort = codexChatReasoning.supportsEffort === true;

  // The advanced section expands automatically when there is any visible config
  // (only collapsed → expanded, never auto collapses): custom UA / request
  // overrides / non-default upstream format / configured reasoning capability.
  // The model list is outside the advanced section and does not count.
  const hasRequestOverrides = Boolean(
    localProxyHeadersOverride.trim() || localProxyBodyOverride.trim(),
  );
  const hasAnyAdvancedValue =
    isCopilotPreset ||
    !!customUserAgent ||
    hasRequestOverrides ||
    isAnthropicFormat ||
    supportsThinking ||
    supportsEffort ||
    promptCacheRouting !== "auto" ||
    !!maxOutputTokens ||
    isFullUrl;
  const [advancedExpanded, setAdvancedExpanded] = useState(
    isXaiOauthPreset ? false : hasAnyAdvancedValue,
  );

  // Auto expand after preset/edit loading fills advanced values (only collapsed
  // → expanded, never auto collapses); the advanced values of xAI OAuth managed
  // presets all come with the preset and need not be shown, so stay collapsed
  useEffect(() => {
    if (isXaiOauthPreset) {
      return;
    }
    if (hasAnyAdvancedValue) {
      setAdvancedExpanded(true);
    }
  }, [hasAnyAdvancedValue, isXaiOauthPreset]);

  // Advanced section of the Stack layout (reasoning capability,
  // Anthropic-specific items, User-Agent, request overrides): expands only if
  // UA or request overrides are filled; the rest mostly come with the preset.
  const [stackAdvancedExpanded, setStackAdvancedExpanded] = useState(
    isFullUrl || !!customUserAgent || hasRequestOverrides,
  );

  // Display order. Moving the default row does not count as a change: saving
  // without touching the list keeps the original order.
  const orderCatalogModels = (models: CodexCatalogModel[]) =>
    firstRowIsDefault ? withDefaultModelFirst(models, codexModel) : models;

  const [catalogRows, setCatalogRows] = useState<CodexCatalogRow[]>(() =>
    orderCatalogModels(catalogModels).map((m) => createCatalogRow(m)),
  );

  // Record the data last sent to the parent component, to avoid repeated
  // triggers
  const lastSentModelsRef = useRef<CodexCatalogModel[]>(
    orderCatalogModels(catalogModels),
  );

  // Parent → child: rebuild rowIds only when the prop data really changes
  // (preset switch / edit load); with the same shape keep the existing rowIds,
  // to avoid losing focus during editing.
  useEffect(() => {
    const models = orderCatalogModels(catalogModels);
    setCatalogRows((current) => {
      if (catalogRowsMatchModels(current, models)) return current;
      return models.map((m) => createCatalogRow(m));
    });
    // Update the ref synchronously, so that when the parent passes new data the
    // child→parent effect does not misjudge it as a local edit
    lastSentModelsRef.current = models;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [catalogModels]);

  // Child → parent: rowId is a view layer concept and should not enter
  // persisted data; strip it before passing back. Note: the dependency array
  // does not include catalogModels, so parent→child updates do not trigger the
  // child→parent callback and form a loop.
  useEffect(() => {
    if (!onCatalogModelsChange) return;
    const next: CodexCatalogModel[] = catalogRows.map(
      ({ rowId: _rowId, ...rest }) => rest,
    );
    // Notify the parent only when the data really changes
    if (catalogRowsMatchModels(catalogRows, lastSentModelsRef.current)) return;
    lastSentModelsRef.current = next;
    onCatalogModelsChange(next);
  }, [catalogRows, onCatalogModelsChange]);

  // `model` arrives later than the list (on edit load the parent gives the list
  // first and then reads `model` from TOML): move it to the first row on the
  // current rows, keeping row ids, without passing back to the parent. During
  // editing `model` only follows the first row and nothing moves here. Placed
  // after the child → parent effect: rows changed in the same render are passed
  // back first, then check whether to move.
  useEffect(() => {
    if (!firstRowIsDefault) return;
    const ordered = withDefaultModelFirst(catalogRows, codexModel);
    if (ordered === catalogRows) return;
    lastSentModelsRef.current = ordered.map(
      ({ rowId: _rowId, ...rest }) => rest,
    );
    setCatalogRows(ordered);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [codexModel, firstRowIsDefault]);

  const handleReasoningThinkingChange = useCallback(
    (checked: boolean) => {
      if (!onCodexChatReasoningChange) return;
      onCodexChatReasoningChange({
        ...codexChatReasoning,
        supportsThinking: checked,
        supportsEffort: checked ? codexChatReasoning.supportsEffort : false,
      });
    },
    [codexChatReasoning, onCodexChatReasoningChange],
  );

  const handleReasoningEffortChange = useCallback(
    (checked: boolean) => {
      if (!onCodexChatReasoningChange) return;
      onCodexChatReasoningChange({
        ...codexChatReasoning,
        supportsThinking: checked ? true : codexChatReasoning.supportsThinking,
        supportsEffort: checked,
        effortParam: checked
          ? (codexChatReasoning.effortParam ?? "reasoning_effort")
          : "none",
      });
    },
    [codexChatReasoning, onCodexChatReasoningChange],
  );

  const receiveFetchedModels = useCallback((models: FetchedModel[]) => {
    setFetchedModels(models);
    return models.length;
  }, []);

  const runModelFetch = useCallback(
    <T,>(
      fetchModels: () => Promise<T>,
      receiveModels: (models: T) => number,
      errorLogMessage: string,
    ) => {
      const seq = ++fetchModelsSeqRef.current;
      setIsFetchingModels(true);
      fetchModels()
        .then((models) => {
          if (seq !== fetchModelsSeqRef.current) return;
          const count = receiveModels(models);
          if (count === 0) {
            toast.info(t("providerForm.fetchModelsEmpty"));
          } else if (!canEditCatalog) {
            // With a model list, a successful fetch opens the selection popup
            // directly without a success message.
            toast.success(t("providerForm.fetchModelsSuccess", { count }));
          }
        })
        .catch((err) => {
          if (seq !== fetchModelsSeqRef.current) return;
          console.warn(errorLogMessage, err);
          showFetchModelsError(err, t);
        })
        .finally(() => setIsFetchingModels(false));
    },
    [canEditCatalog, t],
  );

  const handleFetchModels = useCallback(() => {
    if (isCopilotPreset) {
      if (!isCopilotAuthenticated) {
        toast.error(
          t("copilot.loginRequired", {
            defaultValue: "请先登录 GitHub Copilot",
          }),
        );
        return;
      }
      runModelFetch(
        () =>
          selectedGitHubAccountId
            ? copilotGetModelsForAccount(selectedGitHubAccountId)
            : copilotGetModels(),
        (models) => {
          const usableModels = models.filter((model) =>
            isCopilotModelSupportedByCodex(model, copilotApiFormat),
          );
          const fetched = usableModels.map((model) => ({
            id: model.id,
            ownedBy: model.vendor || null,
          }));
          setFetchedModels(fetched);

          if (onCatalogModelsChange) {
            const existing = new Map(
              catalogModels.map((model) => [model.model, model]),
            );
            onCatalogModelsChange(
              usableModels.map((model) => ({
                ...(existing.get(model.id) ?? {}),
                model: model.id,
                displayName: model.name || model.id,
                contextWindow: resolveCopilotReportedPromptLimit(
                  existing.get(model.id)?.contextWindow,
                  model.context_window,
                ),
                supportsParallelToolCalls:
                  model.supports_parallel_tool_calls ??
                  existing.get(model.id)?.supportsParallelToolCalls ??
                  false,
                inputModalities: existing.get(model.id)?.inputModalities ?? [
                  "text",
                ],
                ...(model.reasoning_effort !== undefined
                  ? { reasoningLevels: model.reasoning_effort }
                  : {}),
              })),
            );
          }
          if (
            usableModels.length > 0 &&
            onModelChange &&
            !usableModels.some((model) => model.id === codexModel)
          ) {
            const defaultModel =
              usableModels.find((model) =>
                model.id.toLowerCase().startsWith("gpt-"),
              ) ?? usableModels[0];
            onModelChange(defaultModel.id);
          }
          return usableModels.length;
        },
        "[Copilot] Failed to fetch models:",
      );
      return;
    }

    // xAI OAuth managed preset: does not probe /models with base_url + key;
    // fetches directly with the managed account token (same backend command as
    // the Claude form)
    if (isXaiOauthPreset) {
      if (!isXaiOauthAuthenticated) {
        toast.error(
          t("xaiOauth.loginRequired", {
            defaultValue: "请先登录 xAI 账号",
          }),
        );
        return;
      }
      runModelFetch(
        () => fetchXaiOauthModels(selectedXaiAccountId ?? null),
        receiveFetchedModels,
        "[XaiOAuth] Failed to fetch models:",
      );
      return;
    }

    if (!codexBaseUrl || !codexApiKey) {
      showFetchModelsError(null, t, {
        hasApiKey: !!codexApiKey,
        hasBaseUrl: !!codexBaseUrl,
      });
      return;
    }
    runModelFetch(
      () =>
        fetchModelsForConfig(
          codexBaseUrl,
          codexApiKey,
          isFullUrl,
          undefined,
          customUserAgent,
          {
            requestHeaders: modelFetchRequestHeaders(localProxyHeadersOverride),
          },
        ),
      receiveFetchedModels,
      "[ModelFetch] Failed:",
    );
  }, [
    runModelFetch,
    receiveFetchedModels,
    codexBaseUrl,
    codexApiKey,
    codexModel,
    catalogModels,
    isFullUrl,
    customUserAgent,
    isCopilotPreset,
    copilotApiFormat,
    isCopilotAuthenticated,
    selectedGitHubAccountId,
    onCatalogModelsChange,
    onModelChange,
    localProxyHeadersOverride,
    isXaiOauthPreset,
    isXaiOauthAuthenticated,
    selectedXaiAccountId,
    t,
  ]);

  const fillModelMetadata = useModelMetadataFill({
    baseUrl: codexBaseUrl,
    presets: codexPresetModelSources,
    prefetch: fetchedModels.length > 0,
  });
  // Completion must read that row right after the "change model name" commit,
  // so these two places commit synchronously through the ref.
  const [catalogRowsRef, commitCatalogRows] = useCommittableRef(
    catalogRows,
    setCatalogRows,
  );

  // Fill in this row's known window, tiers and modalities by model name (only
  // the empty ones).
  const fillCatalogRowMetadata = useCallback(
    (rowId: string, modelId: string, silent?: boolean) =>
      fillModelMetadata(
        modelId,
        (metadata) => {
          const rows = catalogRowsRef.current;
          const current = rows.find((row) => row.rowId === rowId);
          if (current?.model.trim() !== modelId) return false;
          const filled = fillCodexCatalogModel(
            current,
            metadata,
            CODEX_REASONING_LEVELS,
          );
          if (!metadataFilledAnything(current, filled)) return false;
          commitCatalogRows(
            rows.map((row) => (row.rowId === rowId ? filled : row)),
          );
          return true;
        },
        { silent },
      ),
    [catalogRowsRef, commitCatalogRows, fillModelMetadata],
  );

  // The first row is `model` (moved to the front on load): when it is not in
  // the list there is no such row; when not filled, saving uses the first row.
  const trimmedDefaultModel = codexModel.trim();
  const defaultRowIndex = trimmedDefaultModel
    ? catalogRows.findIndex((row) => row.model.trim() === trimmedDefaultModel)
    : 0;
  // The default model row represents `model`: changing its name or deleting it
  // changes `model` immediately. It is -1 when there is no such row.
  const linkedDefaultIndex =
    firstRowIsDefault && trimmedDefaultModel ? defaultRowIndex : -1;

  // When the list goes from empty to having rows, the current default model
  // takes the first row (if already among the added rows, move it to the front,
  // otherwise add a row), and the default model box hides accordingly, so the
  // default is not silently swapped.
  const seedWithDefaultModel = useCallback(
    (additions: CodexCatalogRow[]): CodexCatalogRow[] => {
      if (!firstRowIsDefault || !trimmedDefaultModel) return additions;
      const ordered = withDefaultModelFirst(additions, trimmedDefaultModel);
      if (ordered[0]?.model.trim() === trimmedDefaultModel) return ordered;
      return [
        createCatalogRow({
          model: trimmedDefaultModel,
          displayName: trimmedDefaultModel,
        }),
        ...additions,
      ];
    },
    [firstRowIsDefault, trimmedDefaultModel],
  );

  const handleAddCatalogRow = useCallback(() => {
    if (!onCatalogModelsChange) return;
    const rows = catalogRowsRef.current;
    const added =
      rows.length === 0
        ? seedWithDefaultModel([createCatalogRow()])
        : [createCatalogRow()];
    commitCatalogRows([...rows, ...added]);
    for (const row of added) {
      if (row.model) fillCatalogRowMetadata(row.rowId, row.model);
    }
  }, [
    catalogRowsRef,
    commitCatalogRows,
    fillCatalogRowMetadata,
    onCatalogModelsChange,
    seedWithDefaultModel,
  ]);

  const handleUpdateCatalogRow = useCallback(
    (index: number, patch: Partial<CodexCatalogModel>) => {
      if (patch.model !== undefined && index === linkedDefaultIndex) {
        onModelChange?.(patch.model);
      }
      setCatalogRows((current) =>
        current.map((row, i) => (i === index ? { ...row, ...patch } : row)),
      );
    },
    [linkedDefaultIndex, onModelChange],
  );

  const handleSelectFetchedCatalogModel = useCallback(
    (rowId: string, modelId: string) => {
      const rows = catalogRowsRef.current;
      if (rows.findIndex((row) => row.rowId === rowId) === linkedDefaultIndex) {
        onModelChange?.(modelId);
      }
      commitCatalogRows(
        rows.map((row) =>
          row.rowId === rowId
            ? {
                ...row,
                model: modelId,
                displayName: row.displayName?.trim()
                  ? row.displayName
                  : modelId,
              }
            : row,
        ),
      );
      fillCatalogRowMetadata(rowId, modelId);
    },
    [
      catalogRowsRef,
      commitCatalogRows,
      fillCatalogRowMetadata,
      linkedDefaultIndex,
      onModelChange,
    ],
  );

  const handleRemoveCatalogRow = useCallback(
    (index: number) => {
      if (index === linkedDefaultIndex) {
        const next = catalogRows
          .filter((_, i) => i !== index)
          .map((row) => row.model.trim())
          .find(Boolean);
        // If all rows are deleted, keep `model`: it is exactly what is
        // published when the list is empty.
        if (next) onModelChange?.(next);
      }
      setCatalogRows((current) => current.filter((_, i) => i !== index));
    },
    [catalogRows, linkedDefaultIndex, onModelChange],
  );

  // Add and remove list rows according to the checks in the popup: kept rows
  // stay unchanged, newly checked ones are appended at the end and get their
  // parameters filled.
  const handleApplyFetchedCatalogRows = useCallback(
    ({ add, remove }: FetchedModelSelection) => {
      const current = catalogRowsRef.current;
      const removed = new Set(remove);
      const kept = current.filter((row) => !removed.has(row.model.trim()));
      const configured = new Set(kept.map((row) => row.model.trim()));
      const picked = add
        .filter((id) => !configured.has(id))
        .map((id) => createCatalogRow({ model: id, displayName: id }));
      const additions =
        current.length === 0 ? seedWithDefaultModel(picked) : picked;
      const next = [...kept, ...additions];
      // If the default model row is unchecked: like deleting a row, use the new
      // first row; if all are deleted keep `model`.
      if (linkedDefaultIndex >= 0 && removed.has(trimmedDefaultModel)) {
        const first = next.map((row) => row.model.trim()).find(Boolean);
        if (first) onModelChange?.(first);
      }
      commitCatalogRows(next);
      // These parameters have already been shown in the popup; no further
      // message after filling.
      for (const row of additions) {
        fillCatalogRowMetadata(row.rowId, row.model, true);
      }
    },
    [
      catalogRowsRef,
      commitCatalogRows,
      fillCatalogRowMetadata,
      linkedDefaultIndex,
      onModelChange,
      seedWithDefaultModel,
      trimmedDefaultModel,
    ],
  );

  // Default model dropdown suggestions = the "actual request model" column of
  // the model mapping ∪ the fetched /models list
  const defaultModelSuggestions = useMemo<FetchedModel[]>(() => {
    const seen = new Set<string>();
    const suggestions: FetchedModel[] = [];
    for (const row of catalogRows) {
      const id = row.model.trim();
      if (!id || seen.has(id)) continue;
      seen.add(id);
      suggestions.push({
        id,
        ownedBy: t("codexConfig.modelListTitle", {
          defaultValue: "模型列表",
        }),
      });
    }
    for (const model of fetchedModels) {
      if (seen.has(model.id)) continue;
      seen.add(model.id);
      suggestions.push(model);
    }
    return suggestions;
  }, [catalogRows, fetchedModels, t]);

  // Hint "default model is not in the mapping" only when a mapping is filled
  // (providers without mapping request arbitrary model names directly anyway)
  const isDefaultModelOutsideCatalog =
    catalogRows.length > 0 &&
    !!trimmedDefaultModel &&
    !catalogRows.some((row) => row.model.trim() === trimmedDefaultModel);

  const handleAddDefaultModelToCatalog = useCallback(() => {
    if (!onCatalogModelsChange || !trimmedDefaultModel) return;
    const row = createCatalogRow({
      model: trimmedDefaultModel,
      displayName: trimmedDefaultModel,
    });
    // The default model ranks first.
    const rows = catalogRowsRef.current;
    commitCatalogRows(firstRowIsDefault ? [row, ...rows] : [...rows, row]);
    fillCatalogRowMetadata(row.rowId, trimmedDefaultModel);
  }, [
    catalogRowsRef,
    commitCatalogRows,
    fillCatalogRowMetadata,
    firstRowIsDefault,
    onCatalogModelsChange,
    trimmedDefaultModel,
  ]);

  // The subagent model is not in the model mapping: Codex cannot get its window
  // and reasoning tiers; when converted through routing to the Chat / Anthropic
  // protocol it is also replaced by the default model (the conversion path only
  // passes models in the mapping). Providers without mapping that use native
  // Responses request arbitrary model names directly, so no hint.
  const trimmedSubagentModel = subagentModel.trim();
  const isSubagentModelOutsideCatalog =
    !!trimmedSubagentModel &&
    (catalogRows.length > 0 || isChatFormat || isAnthropicFormat) &&
    !catalogRows.some((row) => row.model.trim() === trimmedSubagentModel);

  const handleAddSubagentModelToCatalog = useCallback(() => {
    if (!onCatalogModelsChange || !trimmedSubagentModel) return;
    const rows = catalogRowsRef.current;
    const added: CodexCatalogRow[] = [];
    // When the mapping was empty, add the default model too, otherwise after
    // adding it becomes a model outside the mapping.
    if (
      rows.length === 0 &&
      trimmedDefaultModel &&
      trimmedDefaultModel !== trimmedSubagentModel
    ) {
      added.push(
        createCatalogRow({
          model: trimmedDefaultModel,
          displayName: trimmedDefaultModel,
        }),
      );
    }
    added.push(
      createCatalogRow({
        model: trimmedSubagentModel,
        displayName: trimmedSubagentModel,
      }),
    );
    commitCatalogRows([...rows, ...added]);
    for (const row of added) fillCatalogRowMetadata(row.rowId, row.model);
  }, [
    catalogRowsRef,
    commitCatalogRows,
    fillCatalogRowMetadata,
    onCatalogModelsChange,
    trimmedDefaultModel,
    trimmedSubagentModel,
  ]);

  const renderCatalogActionButtons = (onAdd: () => void, addLabel: string) => (
    <div className="flex gap-1">
      <FetchedModelPicker
        models={fetchedModels}
        configuredModelIds={catalogRows.map((row) => row.model)}
        onApply={handleApplyFetchedCatalogRows}
        onFetch={handleFetchModels}
        isFetching={isFetchingModels}
        metadataSource={{
          baseUrl: codexBaseUrl,
          presets: codexPresetModelSources,
        }}
      />
      <Button
        type="button"
        variant="outline"
        size="sm"
        onClick={onAdd}
        className="h-7 gap-1"
      >
        <Plus className="h-3.5 w-3.5" />
        {addLabel}
      </Button>
    </div>
  );

  // Upstream format and items specific to the Anthropic format: in the classic
  // layout all are in advanced options; the Stack layout puts upstream format
  // and auth field in the connection area and keeps the rest in advanced
  // options. The "?" after field names holds rules and term explanations;
  // consequences (routing must be on, an error will occur) are still written on
  // the page.
  const labelWithHelp = (label: string, help: ReactNode, htmlFor?: string) => (
    <div className="flex items-center gap-0.5">
      <FormLabel htmlFor={htmlFor}>{label}</FormLabel>
      <HelpTip title={label}>{help}</HelpTip>
    </div>
  );

  const upstreamFormatSelect = (
    <div className="space-y-1.5">
      {labelWithHelp(
        t("codexConfig.upstreamFormatLabel", { defaultValue: "上游格式" }),
        isCopilotPreset
          ? t("codexConfig.upstreamFormatCopilotHint")
          : t("codexConfig.upstreamFormatHint", {
              defaultValue:
                "看供应商原生支持哪种协议：Responses 原样转发、不转换格式；Chat 或 Anthropic 由路由转成 Responses。",
            }),
        "codex-upstream-format",
      )}
      <Select
        value={isCopilotPreset ? copilotApiFormat : apiFormat}
        onValueChange={(value) => {
          if (isCopilotPreset) {
            if (
              value === "auto" ||
              value === "openai_chat" ||
              value === "openai_responses"
            ) {
              onCopilotApiFormatChange?.(value);
            }
          } else if (
            value === "openai_chat" ||
            value === "openai_responses" ||
            value === "anthropic"
          ) {
            onApiFormatChange(value);
          }
        }}
      >
        <SelectTrigger id="codex-upstream-format" className="w-full">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {isCopilotPreset && (
            <SelectItem value="auto">
              {t("codexConfig.upstreamFormatAuto")}
            </SelectItem>
          )}
          <SelectItem value="openai_chat">
            {t("codexConfig.upstreamFormatChat", {
              defaultValue: "Chat Completions（需转换）",
            })}
          </SelectItem>
          <SelectItem value="openai_responses">
            {isCopilotPreset
              ? t("codexConfig.upstreamFormatCopilotResponses")
              : t("codexConfig.upstreamFormatResponses", {
                  defaultValue: "Responses（原生）",
                })}
          </SelectItem>
          {!isCopilotPreset && (
            <SelectItem value="anthropic">
              {t("codexConfig.upstreamFormatAnthropic", {
                defaultValue: "Anthropic Messages（需转换）",
              })}
            </SelectItem>
          )}
        </SelectContent>
      </Select>
      {/* In direct mode Chat / Anthropic requests cannot be sent; hint the consequence by the actual mode; Copilot always needs routing and is hinted separately. */}
      {directModeFormatNotice &&
        !isCopilotPreset &&
        (isChatFormat || isAnthropicFormat) && (
          <DirectModeFormatWarning notice={directModeFormatNotice} />
        )}
      {isCopilotPreset && (
        <p className="text-xs leading-relaxed text-fg-2">
          {t("codexConfig.upstreamFormatCopilotRouteHint")}
        </p>
      )}
    </div>
  );

  const anthropicAuthFieldSelect = (
    <div className="space-y-1.5">
      {labelWithHelp(
        t("codexConfig.anthropicAuthFieldLabel", { defaultValue: "认证字段" }),
        t("codexConfig.anthropicAuthFieldHint", {
          defaultValue: "按网关读取 API Key 的请求头选择，两者只发其一。",
        }),
        "codex-anthropic-auth-field",
      )}
      <Select
        value={anthropicAuthField}
        onValueChange={(value) =>
          onAnthropicAuthFieldChange(value as ClaudeApiKeyField)
        }
      >
        <SelectTrigger id="codex-anthropic-auth-field" className="w-full">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="ANTHROPIC_AUTH_TOKEN">
            {t("codexConfig.anthropicAuthFieldAuthToken", {
              defaultValue: "ANTHROPIC_AUTH_TOKEN（Authorization）",
            })}
          </SelectItem>
          <SelectItem value="ANTHROPIC_API_KEY">
            {t("codexConfig.anthropicAuthFieldApiKey", {
              defaultValue: "ANTHROPIC_API_KEY（x-api-key）",
            })}
          </SelectItem>
        </SelectContent>
      </Select>
    </div>
  );

  const impersonateClaudeCodeToggle = (
    <div className="flex items-center justify-between gap-4 border-t border-border pt-3">
      {labelWithHelp(
        t("codexConfig.impersonateClaudeCodeLabel", {
          defaultValue: "模拟 Claude Code 客户端",
        }),
        t("codexConfig.impersonateClaudeCodeHint", {
          defaultValue:
            "网关只允许 Claude Code 使用时打开：伪装 Claude Code 的请求头，并在系统提示首行注入它的身份。",
        }),
      )}
      <Switch
        checked={impersonateClaudeCode}
        onCheckedChange={onImpersonateClaudeCodeChange}
        aria-label={t("codexConfig.impersonateClaudeCodeLabel", {
          defaultValue: "模拟 Claude Code 客户端",
        })}
      />
    </div>
  );

  const maxOutputTokensField = (
    <div className="space-y-1.5 border-t border-border pt-3">
      {labelWithHelp(
        t("codexConfig.maxOutputTokensLabel", {
          defaultValue: "最大输出 tokens",
        }),
        isGrokBuild
          ? t("grokBuild.maxOutputTokensHint", {
              defaultValue:
                "默认上限 8192，长回答或深度思考容易被截断。这里的值会作为 Anthropic 的 max_tokens 发出。",
            })
          : t("codexConfig.maxOutputTokensHint", {
              defaultValue:
                "Codex 不带输出上限，默认 8192，长回答或深度思考容易被截断。这里的值会作为 Anthropic 的 max_tokens 发出。",
            }),
        "codex-anthropic-max-output-tokens",
      )}
      <Input
        id="codex-anthropic-max-output-tokens"
        type="number"
        min={1}
        inputMode="numeric"
        value={maxOutputTokens}
        onChange={(event) =>
          onMaxOutputTokensChange(event.target.value.replace(/[^\d]/g, ""))
        }
        placeholder={t("codexConfig.maxOutputTokensPlaceholder", {
          defaultValue: "留空则使用默认 8192",
        })}
      />
      <p className="text-xs leading-relaxed text-fg-2">
        {t("codexConfig.maxOutputTokensWarning", {
          defaultValue: "不要超过模型或网关的真实输出上限，否则会返回 400。",
        })}
      </p>
    </div>
  );

  const reasoningFields = (
    <>
      <div className="space-y-2">
        {labelWithHelp(
          t("codexConfig.promptCacheRoutingLabel", {
            defaultValue: "提示词缓存路由",
          }),
          t("codexConfig.promptCacheRoutingHint", {
            defaultValue:
              "自动：只对确认兼容的上游发送 prompt_cache_key。开启：用于其他兼容网关。关闭：避免严格网关因未知字段返回 400。",
          }),
        )}
        <Select
          value={promptCacheRouting}
          onValueChange={(value) =>
            onPromptCacheRoutingChange(value as PromptCacheRoutingMode)
          }
        >
          <SelectTrigger>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="auto">
              {t("codexConfig.promptCacheRoutingAuto", {
                defaultValue: "自动（推荐）",
              })}
            </SelectItem>
            <SelectItem value="enabled">
              {t("codexConfig.promptCacheRoutingEnabled", {
                defaultValue: "开启",
              })}
            </SelectItem>
            <SelectItem value="disabled">
              {t("codexConfig.promptCacheRoutingDisabled", {
                defaultValue: "关闭",
              })}
            </SelectItem>
          </SelectContent>
        </Select>
      </div>

      <FormLabel>
        {t("codexConfig.reasoningGroupTitle", {
          defaultValue: "思考能力",
        })}
      </FormLabel>

      <div className="flex items-center justify-between gap-4">
        {labelWithHelp(
          t("codexConfig.reasoningModeToggle", {
            defaultValue: "支持思考模式",
          }),
          t("codexConfig.reasoningModeHint", {
            defaultValue:
              "上游 Chat 接口能开关 thinking 时打开，Kimi、GLM、Qwen 等通常属于这一类。",
          }),
        )}
        <Switch
          checked={supportsThinking}
          onCheckedChange={handleReasoningThinkingChange}
          aria-label={t("codexConfig.reasoningModeToggle", {
            defaultValue: "支持思考模式",
          })}
        />
      </div>

      <div className="flex items-center justify-between gap-4 border-t border-border pt-3">
        {labelWithHelp(
          t("codexConfig.reasoningEffortToggle", {
            defaultValue: "支持思考等级",
          }),
          isGrokBuild
            ? t("grokBuild.reasoningEffortHint", {
                defaultValue:
                  "上游支持 low/high/max 等思考深度时打开。会同时打开思考模式，并把请求中的 reasoning effort 转成上游 Chat 参数。",
              })
            : t("codexConfig.reasoningEffortHint", {
                defaultValue:
                  "上游支持 low/high/max 等思考深度时打开。会同时打开思考模式，并把 Codex 的 reasoning.effort 转成上游 Chat 参数。",
              }),
        )}
        <Switch
          checked={supportsEffort}
          onCheckedChange={handleReasoningEffortChange}
          aria-label={t("codexConfig.reasoningEffortToggle", {
            defaultValue: "支持思考等级",
          })}
        />
      </div>
    </>
  );

  // Both items take effect only in routing mode: say so once at the start of
  // the group, with each one's effect in the "?" after the field name. Copilot
  // requests are sent by the forwarding layer in the form of the Copilot
  // client, and UA and request overrides are skipped, so they are not shown.
  const userAgentAndOverrides = isCopilotPreset ? null : (
    <>
      <p className="text-xs leading-relaxed text-fg-2">
        {isGrokBuild
          ? t("grokBuild.routeOnlySettingsHint", {
              defaultValue: "以下两项只在路由模式下生效。",
            })
          : t("codexConfig.routeOnlySettingsHint", {
              defaultValue: "以下两项只在路由、聚合模式下生效。",
            })}
      </p>
      <CustomUserAgentField
        id="codex-custom-user-agent"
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

  // Rows of model mapping / model list.
  const renderCatalogRows = () => (
    <div className="space-y-2">
      {/* Column header: shown at md+ */}
      <div className="hidden grid-cols-[minmax(0,1fr)_minmax(0,1fr)_140px_minmax(0,1fr)_36px] gap-2 px-1 text-xs font-medium text-fg-2 md:grid">
        <span>
          {t("codexConfig.catalogColumnDisplay", {
            defaultValue: "菜单显示名",
          })}
        </span>
        <span>
          {t("codexConfig.catalogColumnModel", {
            defaultValue: "实际请求模型",
          })}
        </span>
        <span>
          {t("codexConfig.catalogColumnContext", {
            defaultValue: "上下文窗口",
          })}
        </span>
        <span>
          {t("codexConfig.catalogColumnReasoning", {
            defaultValue: "思考等级",
          })}
        </span>
        <span />
      </div>

      {catalogRows.map((row, index) => (
        <div
          key={row.rowId}
          className="grid grid-cols-1 gap-2 md:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_140px_minmax(0,1fr)_36px]"
        >
          <Input
            value={row.displayName ?? ""}
            onChange={(event) =>
              handleUpdateCatalogRow(index, {
                displayName: event.target.value,
              })
            }
            placeholder={t("codexConfig.catalogDisplayNamePlaceholder", {
              defaultValue: "例如: DeepSeek V4 Flash",
            })}
            aria-label={t("codexConfig.catalogColumnDisplay", {
              defaultValue: "菜单显示名",
            })}
          />
          <div className="flex gap-1">
            <Input
              value={row.model}
              onChange={(event) =>
                handleUpdateCatalogRow(index, {
                  model: event.target.value,
                })
              }
              placeholder={t("codexConfig.catalogModelPlaceholder", {
                defaultValue: "例如: deepseek-v4-flash",
              })}
              aria-label={t("codexConfig.catalogColumnModel", {
                defaultValue: "实际请求模型",
              })}
              className="flex-1"
            />
            {fetchedModels.length > 0 && (
              <ModelDropdown
                models={fetchedModels}
                onSelect={(id) =>
                  handleSelectFetchedCatalogModel(row.rowId, id)
                }
              />
            )}
          </div>
          <Input
            type="number"
            min={1}
            inputMode="numeric"
            value={row.contextWindow ?? ""}
            onChange={(event) =>
              handleUpdateCatalogRow(index, {
                contextWindow: event.target.value.replace(/[^\d]/g, ""),
              })
            }
            placeholder={t("codexConfig.contextWindowPlaceholder", {
              defaultValue: "例如: 128000",
            })}
            aria-label={t("codexConfig.catalogColumnContext", {
              defaultValue: "上下文窗口",
            })}
          />
          <ReasoningLevelsEditor
            levels={row.reasoningLevels}
            defaultLevel={row.defaultReasoningLevel}
            onLevelsChange={(levels) =>
              handleUpdateCatalogRow(index, {
                reasoningLevels: levels,
              })
            }
            onDefaultLevelChange={(level) =>
              handleUpdateCatalogRow(index, {
                defaultReasoningLevel: level,
              })
            }
          />
          <HoverTip content={t("common.delete", { defaultValue: "删除" })}>
            <Button
              aria-label={t("common.delete", { defaultValue: "删除" })}
              type="button"
              variant="ghost"
              size="icon"
              className="text-fg-2 hover:text-destructive"
              onClick={() => handleRemoveCatalogRow(index)}
            >
              <Trash2 className="h-4 w-4" />
            </Button>
          </HoverTip>
        </div>
      ))}
    </div>
  );

  const oauthSections = (
    <>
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

      {/* Codex OAuth account selection */}
      {isCodexOauthPreset && (
        <CodexOAuthSection
          mode="select"
          selectedAccountId={selectedCodexAccountId}
          onAccountSelect={onCodexAccountSelect}
          onSelectionConfirmed={onCodexAuthSelectionConfirmed}
          onSelectionInvalidated={onCodexAuthSelectionInvalidated}
          onManageAccounts={
            onManageAuthAccounts
              ? () => onManageAuthAccounts("codex_oauth")
              : undefined
          }
          selectionLabel={codexOauthSelectionLabel}
          noneOptionLabel={codexOauthNoneOptionLabel}
          noneOptionDescription={codexOauthNoneOptionDescription}
          allowUnboundSelection={codexOauthAllowUnboundSelection}
          allowUnboundSelectionWithoutStatus={
            codexOauthAllowUnboundSelectionWithoutStatus
          }
          nativeLoginOnly={codexOauthNativeLoginOnly}
          requireExplicitSelection={codexOauthRequireExplicitSelection}
        />
      )}

      {/* xAI OAuth authentication (Grok subscription managed account) */}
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
      {/* Codex API Key input (managed OAuth presets need no Key) */}
      {!isCopilotPreset && !isCodexOauthPreset && !isXaiOauthPreset && (
        <ApiKeySection
          id="codexApiKey"
          label="API Key"
          value={codexApiKey}
          onChange={onApiKeyChange}
          category={category}
          required
          shouldShowLink={shouldShowApiKeyLink}
          websiteUrl={websiteUrl}
          isPartner={isPartner}
          partnerPromotionKey={partnerPromotionKey}
          placeholder={{
            official: t("providerForm.codexOfficialNoApiKey", {
              defaultValue: "官方供应商无需 API Key",
            }),
            thirdParty: t("providerForm.codexApiKeyAutoFill", {
              defaultValue: "输入 API Key，将自动填充到配置",
            }),
          }}
        />
      )}
    </>
  );

  const endpointSection = (
    <>
      {/* Codex Base URL input (managed OAuth endpoints are hard-routed by the adapter and not shown) */}
      {shouldShowSpeedTest && !isCopilotPreset && !isXaiOauthPreset && (
        <EndpointField
          id="codexBaseUrl"
          label={t("codexConfig.apiUrlLabel")}
          value={codexBaseUrl}
          onChange={onBaseUrlChange}
          placeholder={t("providerForm.codexApiEndpointPlaceholder")}
          help={t("providerForm.codexApiHint")}
          onManageClick={() => onEndpointModalToggle(true)}
        />
      )}
    </>
  );

  // Full URL follows the address box (managed OAuth endpoints are hard-routed
  // by the adapter and have no such switch).
  const showFullUrlToggle =
    shouldShowSpeedTest && !isCopilotPreset && !isXaiOauthPreset;
  const fullUrlToggle = (
    <FullUrlToggle
      checked={isFullUrl}
      onCheckedChange={onFullUrlChange}
      className="border-t border-border pt-3"
    />
  );

  const speedTestModal = (
    <>
      {/* Endpoint speed test popup - Codex */}
      {shouldShowSpeedTest && isEndpointModalOpen && (
        <EndpointSpeedTest
          appId={appId}
          providerId={providerId}
          value={codexBaseUrl}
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

  // The default model (`model`) is not in the list: no row is the default, so
  // hint and offer to add it to the list (first row).
  const defaultModelNotInListNotice = isDefaultModelOutsideCatalog && (
    <p className="flex flex-wrap items-center gap-x-2 text-xs leading-relaxed text-fg-2">
      {t("codexConfig.defaultModelNotInList", {
        model: trimmedDefaultModel,
        defaultValue:
          "默认模型 {{model}} 不在列表里：Codex 默认仍请求它，但 /model 里没有这一项。",
      })}
      <Button
        type="button"
        variant="link"
        size="sm"
        className="h-auto p-0 text-xs"
        onClick={handleAddDefaultModelToCatalog}
      >
        {t("codexConfig.addToModelList", {
          defaultValue: "加入列表",
        })}
      </Button>
    </p>
  );

  // Subagent reasoning effort dropdown: the first item means not writing this
  // key; a value not among the known tiers is listed as is, so a hand-written
  // value is not swallowed by the dropdown.
  const renderEffortSelect = (
    value: string,
    onChange: (effort: string) => void,
    ariaLabel: string,
    inheritLabel: string,
    className: string,
  ) => (
    <Select
      value={value || EFFORT_INHERIT}
      onValueChange={(next) => onChange(next === EFFORT_INHERIT ? "" : next)}
    >
      <SelectTrigger aria-label={ariaLabel} className={className}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={EFFORT_INHERIT}>{inheritLabel}</SelectItem>
        {value &&
          !(CODEX_REASONING_LEVELS as readonly string[]).includes(value) && (
            <SelectItem value={value}>{value}</SelectItem>
          )}
        {CODEX_REASONING_LEVELS.map((level) => (
          <SelectItem key={level} value={level}>
            {level}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );

  // Default model: the top-level model of config.toml, the model Codex requests
  // by default at startup. Written back to TOML in real time; leaving it empty
  // removes the line. With a model list the first row is it and this box is not
  // shown (Grok Build has no list and always shows it); with an empty list both
  // layouts show it, and in aggregation mode it is what is published.
  const defaultModelField = category !== "official" &&
    onModelChange &&
    (!firstRowIsDefault || catalogRows.length === 0) && (
      <div className="space-y-1.5">
        {labelWithHelp(
          t("codexConfig.defaultModelLabel", { defaultValue: "默认模型" }),
          isGrokBuild
            ? t("grokBuild.defaultModelHint", {
                defaultValue: "Grok Build 默认请求的模型，随时可改。",
              })
            : t("codexConfig.defaultModelHint", {
                defaultValue:
                  "Codex 默认请求的模型。添加模型列表后，列表第一行就是默认模型。",
              }),
          "codexDefaultModel",
        )}
        <div className="flex gap-1">
          <Input
            id="codexDefaultModel"
            value={codexModel}
            onChange={(event) => onModelChange(event.target.value)}
            placeholder={
              isGrokBuild
                ? t("grokBuild.defaultModelPlaceholder", {
                    defaultValue: "例如: grok-4.5",
                  })
                : t("codexConfig.defaultModelPlaceholder", {
                    defaultValue: "例如: gpt-5.6",
                  })
            }
            className="flex-1"
          />
          {/* With a model list use "获取模型列表" (Fetch model list) on the list; do not put another one here. */}
          {!canEditCatalog && (
            <HoverTip content={t("providerForm.fetchModels")}>
              <Button
                aria-label={t("providerForm.fetchModels")}
                type="button"
                variant="outline"
                size="icon"
                onClick={handleFetchModels}
                disabled={isFetchingModels}
                className="shrink-0"
              >
                {isFetchingModels ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <Download className="h-4 w-4" />
                )}
              </Button>
            </HoverTip>
          )}
          {defaultModelSuggestions.length > 0 && (
            <ModelDropdown
              models={defaultModelSuggestions}
              onSelect={(id) => onModelChange(id)}
            />
          )}
        </div>
      </div>
    );

  if (variant === "stack") {
    const showFormatFields = shouldShowSpeedTest && !isXaiOauthPreset;
    const showReasoning = isChatFormat && canEditReasoning;
    // Copilot does not show UA and request overrides, so the advanced section
    // is empty under the Responses format.
    const hasStackAdvancedContent =
      showFullUrlToggle ||
      (showFormatFields && isAnthropicFormat) ||
      showReasoning ||
      userAgentAndOverrides !== null;
    return (
      <>
        {oauthSections}
        {showFormatFields && upstreamFormatSelect}
        {apiKeySection}
        {showFormatFields && isAnthropicFormat && anthropicAuthFieldSelect}
        {endpointSection}

        {canEditCatalog && (
          <div className="space-y-3">
            <div className="space-y-1">
              <div className="flex items-center justify-between gap-3">
                <div className="flex items-center gap-0.5">
                  <FormLabel>
                    {t("codexConfig.modelListTitle", {
                      defaultValue: "模型列表",
                    })}
                  </FormLabel>
                  <HelpTip
                    title={t("codexConfig.modelListTitle", {
                      defaultValue: "模型列表",
                    })}
                  >
                    {t("codexConfig.stackModelDefaultHelp", {
                      defaultValue:
                        "这些模型会出现在 Codex 的 /model 里，选中后请求直达这家。第一行是默认模型：这家被设为默认时，Codex 默认用它。",
                    })}
                  </HelpTip>
                </div>
                {renderCatalogActionButtons(
                  handleAddCatalogRow,
                  t("codexConfig.addCatalogModel", {
                    defaultValue: "手动添加",
                  }),
                )}
              </div>
              <p className="text-xs leading-relaxed text-fg-2">
                {t("codexConfig.modelListHint", {
                  defaultValue: "修改后需要重启 Codex。",
                })}
              </p>
            </div>
            {defaultModelNotInListNotice}
            {catalogRows.length > 0 ? (
              renderCatalogRows()
            ) : (
              <p className="text-xs leading-relaxed text-fg-2">
                {t("codexConfig.modelListEmpty", {
                  defaultValue: "未配置模型：聚合模式下只发布下面的默认模型。",
                })}
              </p>
            )}
          </div>
        )}
        {defaultModelField}

        {hasStackAdvancedContent && (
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
                {t("providerForm.advancedOptionsToggle", {
                  defaultValue: "高级选项",
                })}
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent className="space-y-3 pt-3">
              {showFullUrlToggle && (
                <FullUrlToggle
                  checked={isFullUrl}
                  onCheckedChange={onFullUrlChange}
                />
              )}
              {showFormatFields &&
                isAnthropicFormat &&
                impersonateClaudeCodeToggle}
              {showFormatFields && isAnthropicFormat && maxOutputTokensField}
              {showReasoning && (
                <div
                  className={cn(
                    "space-y-3",
                    showFormatFields &&
                      isAnthropicFormat &&
                      "border-t border-border pt-3",
                  )}
                >
                  {reasoningFields}
                </div>
              )}
              {userAgentAndOverrides && (
                <div
                  className={cn(
                    "space-y-3",
                    (showFullUrlToggle ||
                      (showFormatFields && isAnthropicFormat) ||
                      showReasoning) &&
                      "border-t border-border pt-3",
                  )}
                >
                  {userAgentAndOverrides}
                </div>
              )}
            </CollapsibleContent>
          </Collapsible>
        )}

        {speedTestModal}
      </>
    );
  }

  return (
    <>
      {oauthSections}
      {apiKeySection}
      {endpointSection}

      {/*
       * Model list: generates Codex's model catalog (model_catalog_json): which
       * models the /model menu lists, and each one's window and reasoning
       * levels. Not generated if empty. The first row is the default model, and
       * subagents also pick from here.
       */}
      {firstRowIsDefault && (
        <div className="space-y-3">
          <div className="space-y-1">
            <div className="flex items-center justify-between gap-3">
              <div className="flex items-center gap-0.5">
                <FormLabel>
                  {t("codexConfig.modelListTitle", {
                    defaultValue: "模型列表",
                  })}
                </FormLabel>
                <HelpTip
                  title={t("codexConfig.modelListTitle", {
                    defaultValue: "模型列表",
                  })}
                >
                  {t("codexConfig.modelListDefaultHelp", {
                    defaultValue:
                      "这些模型会出现在 Codex 的 /model 里，第一行是默认模型。名字是官方 GPT 模型的行按官方条目生成，行里的显示名、窗口和思考等级不生效。",
                  })}
                </HelpTip>
              </div>
              {renderCatalogActionButtons(
                handleAddCatalogRow,
                t("codexConfig.addCatalogModel", {
                  defaultValue: "手动添加",
                }),
              )}
            </div>
            <p className="text-xs leading-relaxed text-fg-2">
              {t("codexConfig.modelListHint", {
                defaultValue: "修改后需要重启 Codex。",
              })}
            </p>
          </div>

          {defaultModelNotInListNotice}
          {catalogRows.length > 0 && renderCatalogRows()}
        </div>
      )}

      {/* Default model: shown only when the list is empty (or there is no list) */}
      {defaultModelField}

      {/*
       * Subagent: [agents] default_subagent_model /
       * default_subagent_reasoning_effort of config.toml. Empty deletes the key
       * and subagents follow the main model; not written into live in
       * aggregation mode.
       */}
      {category !== "official" && onSubagentModelChange && (
        <div className="space-y-1.5">
          {labelWithHelp(
            t("codexConfig.subagentModelLabel", {
              defaultValue: "子代理模型",
            }),
            t("codexConfig.subagentModelHint", {
              defaultValue:
                "Codex 派出的子代理默认用的模型和推理强度。留空时沿用主代理的；只填模型时用该模型自己的默认强度。聚合模式下不生效，子代理跟随主模型。",
            }),
            "codexSubagentModel",
          )}
          <div className="flex gap-1">
            <Input
              id="codexSubagentModel"
              value={subagentModel}
              onChange={(event) => onSubagentModelChange(event.target.value)}
              placeholder={t("codexConfig.subagentModelPlaceholder", {
                defaultValue: "留空则跟随主模型",
              })}
              className="flex-1"
            />
            {defaultModelSuggestions.length > 0 && (
              <ModelDropdown
                models={defaultModelSuggestions}
                onSelect={(id) => onSubagentModelChange(id)}
              />
            )}
            {onSubagentReasoningEffortChange &&
              renderEffortSelect(
                subagentReasoningEffort,
                onSubagentReasoningEffortChange,
                t("codexConfig.subagentReasoningEffortLabel", {
                  defaultValue: "子代理推理强度",
                }),
                t("codexConfig.subagentReasoningEffortDefault", {
                  defaultValue: "默认强度",
                }),
                "w-36 shrink-0",
              )}
          </div>
          {isSubagentModelOutsideCatalog && (
            <p className="flex flex-wrap items-center gap-x-2 text-xs leading-relaxed text-fg-2">
              {t("codexConfig.subagentModelNotInCatalog", {
                defaultValue:
                  "该模型不在模型列表中：Codex 拿不到它的上下文窗口；经路由转成 Chat / Anthropic 协议时会被换成默认模型。",
              })}
              {onCatalogModelsChange && (
                <Button
                  type="button"
                  variant="link"
                  size="sm"
                  className="h-auto p-0 text-xs"
                  onClick={handleAddSubagentModelToCatalog}
                >
                  {t("codexConfig.addToModelList", {
                    defaultValue: "加入列表",
                  })}
                </Button>
              )}
            </p>
          )}
        </div>
      )}

      {/* Advanced options: upstream format/reasoning capability/custom UA; preset providers usually need not expand */}
      {category !== "official" && (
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
              {t("providerForm.advancedOptionsToggle", {
                defaultValue: "高级选项",
              })}
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="space-y-3 pt-3">
            {/* Copilot supports automatic capability routing or an explicit protocol;
                other providers retain their existing format controls. */}
            {(shouldShowSpeedTest || isCopilotPreset) && !isXaiOauthPreset && (
              <div className="space-y-3">
                {upstreamFormatSelect}
                {isAnthropicFormat && anthropicAuthFieldSelect}
                {isAnthropicFormat && impersonateClaudeCodeToggle}
                {isAnthropicFormat && maxOutputTokensField}
                {showFullUrlToggle && fullUrlToggle}
              </div>
            )}

            {isChatFormat && canEditReasoning && (
              <div
                className={cn(
                  "space-y-3",
                  shouldShowSpeedTest && "border-t border-border pt-3",
                )}
              >
                {reasoningFields}
              </div>
            )}

            {userAgentAndOverrides && (
              <div
                className={cn(
                  "space-y-3",
                  (shouldShowSpeedTest || (isChatFormat && canEditReasoning)) &&
                    "border-t border-border pt-3",
                )}
              >
                {userAgentAndOverrides}
              </div>
            )}
          </CollapsibleContent>
        </Collapsible>
      )}

      {speedTestModal}
    </>
  );
}

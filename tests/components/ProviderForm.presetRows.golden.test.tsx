/**
 * Golden test from before the refactor: locks "the row written into the DB when
 * adding a provider from a preset".
 *
 * Renders the real ProviderForm (add mode, no initialData), clicks a preset in
 * the preset selector, fills the API Key (and template variables where
 * present), submits, and snapshots the payload received by onSubmit after
 * stabilizing it:
 * - first a JSON round trip (consistent with Tauri IPC serialization: keys
 *   whose value is undefined don't enter the DB);
 * - settingsConfig is parsed from the JSON string into an object, to make diffs
 *   readable;
 * - presetId is generated from the preset list index (claude-N / codex-N); the
 *   index is replaced with <index>, and it is asserted separately that it still
 *   points back to the clicked preset, to avoid unrelated snapshot churn from
 *   adding presets;
 * - meta is kept as is (commonConfigEnabled / apiFormat / endpointAutoSelect
 *   etc. are all in the snapshot);
 * - apiKeyLocations lists every place the test Key appears in the row
 *   (including inside TOML strings), for reviewing where the Key lands.
 *
 * Snapshot changed = the shape of the row changed: update only if you can
 * explain why.
 * To update: pnpm vitest run
 * tests/components/ProviderForm.presetRows.golden.test.tsx -u
 *
 * Stand-ins (none changes the row content):
 * - JsonEditor → textarea: CodeMirror is unreliable under jsdom, it only echoes
 *   value;
 * - CodexOAuthSection → empty stub: a new official card with the login method
 *   untouched = follow Codex's current login;
 * - OAuth hooks → not logged in; common config hooks → unticked, empty snippet,
 *   the snapshot is unrelated to snippets.
 *
 * Preset choices:
 * - Claude "openai_chat needing format conversion": OpenRouter now uses native
 *   Anthropic and GitHub Copilot requires OAuth login, so Nvidia is chosen;
 * - Claude "context window type keys": Kimi For Coding (has both
 *   CLAUDE_CODE_MAX_CONTEXT_TOKENS and CLAUDE_CODE_AUTO_COMPACT_WINDOW);
 * - Codex "native Responses third party": xAI (Grok) (category=third_party,
 *   explicit apiFormat=openai_responses, catalog with native Responses specific
 *   fields);
 * - Codex "openai_chat + model catalog": Nvidia (also has codexChatReasoning).
 */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  ProviderForm,
  type ProviderFormValues,
} from "@/components/providers/forms/ProviderForm";
import { providerPresets } from "@/config/claudeProviderPresets";
import { codexProviderPresets } from "@/config/codexProviderPresets";
import {
  PRESET_FAMILIES,
  type PresetFamilyInfo,
} from "@/config/presetFamilies";
import { createTestQueryClient } from "../utils/testQueryClient";

const TEST_API_KEY = "sk-golden-test";
const SUBMIT_LABEL = "save-provider";

const toastMocks = vi.hoisted(() => ({
  error: vi.fn(),
}));

vi.mock("sonner", () => ({
  toast: {
    error: toastMocks.error,
    success: vi.fn(),
    info: vi.fn(),
    warning: vi.fn(),
  },
}));

vi.mock("@/components/JsonEditor", () => ({
  default: ({
    value,
    onChange,
  }: {
    value: string;
    onChange: (value: string) => void;
  }) => (
    <textarea
      data-testid="json-editor"
      value={value}
      onChange={(event) => onChange(event.target.value)}
    />
  ),
}));

vi.mock("@/components/providers/forms/CodexOAuthSection", () => ({
  CodexOAuthSection: () => <div data-testid="codex-oauth-section" />,
}));

vi.mock("@/components/providers/forms/hooks", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("@/components/providers/forms/hooks")>();
  return {
    ...actual,
    useCopilotAuth: () => ({
      isAuthenticated: false,
      isStatusSuccess: true,
      isStatusError: false,
      accounts: [],
    }),
    useCodexOauth: () => ({
      isAuthenticated: false,
      isStatusSuccess: true,
      isStatusError: false,
      defaultAccountId: null,
      accounts: [],
    }),
    useXaiOauth: () => ({
      isAuthenticated: false,
      accounts: [],
    }),
  };
});

vi.mock("@/lib/query", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/query")>();
  return {
    ...actual,
    useSettingsQuery: () => ({
      data: { commonConfigConfirmed: true },
    }),
  };
});

type GoldenAppId = "claude" | "codex";

interface GoldenCase {
  /** Preset display name (the button text in the preset selector) */
  preset: string;
  /** Whether to fill the test Key into the API Key input (official presets have no Key) */
  fillApiKey: boolean;
  /** Template variable input (key → value), filled as the form requires */
  templateValues?: Record<string, string>;
}

const CLAUDE_CASES: GoldenCase[] = [
  { preset: "Claude Official", fillApiKey: false },
  { preset: "RelaxyCode", fillApiKey: true },
  {
    preset: "AWS Bedrock (API Key)",
    fillApiKey: true,
    templateValues: { AWS_REGION: "us-east-1" },
  },
  { preset: "Nvidia", fillApiKey: true },
  { preset: "Kimi For Coding", fillApiKey: true },
  { preset: "E-FlowCode", fillApiKey: true },
];

const CODEX_CASES: GoldenCase[] = [
  { preset: "OpenAI Official", fillApiKey: false },
  { preset: "xAI (Grok)", fillApiKey: true },
  { preset: "Nvidia", fillApiKey: true },
  { preset: "E-FlowCode", fillApiKey: true },
];

const API_KEY_INPUT_ID: Record<GoldenAppId, string> = {
  claude: "apiKey",
  codex: "codexApiKey",
};

function presetNameAt(appId: GoldenAppId, index: number): string | undefined {
  // Matches how ProviderForm generates presetEntries: number by the original
  // array index first, then filter out hidden, so the index looks up the
  // original array directly (AddProviderDialog looks it up the same way)
  return appId === "claude"
    ? providerPresets[index]?.name
    : codexProviderPresets[index]?.name;
}

function renderForm(
  appId: GoldenAppId,
  onSubmit: (values: ProviderFormValues) => void,
) {
  const queryClient = createTestQueryClient();
  return render(
    <QueryClientProvider client={queryClient}>
      <ProviderForm
        appId={appId}
        submitLabel={SUBMIT_LABEL}
        onSubmit={onSubmit}
        onCancel={vi.fn()}
      />
    </QueryClientProvider>,
  );
}

function clickRow(rowName: string) {
  const matches = screen
    .getAllByRole("button")
    .filter(
      (button) =>
        button.querySelector("span.truncate")?.textContent === rowName,
    );
  expect(matches, `预设按钮「${rowName}」应唯一`).toHaveLength(1);
  fireEvent.click(matches[0]);
}

function clickButtonIn(group: HTMLElement, label: string) {
  const button = Array.from(group.querySelectorAll("button")).find(
    (item) => item.textContent === label,
  );
  expect(button, `版本按钮「${label}」应存在`).toBeDefined();
  fireEvent.click(button!);
}

/**
 * Multiple versions of the same vendor merge into one row: click that row
 * first, then pick the version. When both plan and region vary (complete grid)
 * click plan and region separately; when only one dimension varies, the buttons
 * under "Version" only write that dimension.
 */
function clickPreset(appId: GoldenAppId, presetName: string) {
  const preset = (
    appId === "claude" ? providerPresets : codexProviderPresets
  ).find((item) => item.name === presetName);
  if (!preset?.family) {
    clickRow(presetName);
    return;
  }
  const family: PresetFamilyInfo = PRESET_FAMILIES[preset.family];
  clickRow(family.nameKey ?? family.name);
  const planLabel = `providerPreset.plan.${preset.planKey}`;
  const regionLabel = `providerPreset.region.${preset.regionKey}`;
  const plans = screen.queryByRole("group", {
    name: "providerPreset.planLabel",
  });
  if (plans) {
    clickButtonIn(plans, planLabel);
    clickButtonIn(
      screen.getByRole("group", { name: "providerPreset.regionLabel" }),
      regionLabel,
    );
    return;
  }
  const versions = screen.getByRole("group", {
    name: "providerPreset.versionLabel",
  });
  const label = Array.from(versions.querySelectorAll("button"))
    .map((item) => item.textContent)
    .find((text) => text === planLabel || text === regionLabel);
  clickButtonIn(versions, label ?? planLabel);
}

function fillInputById(container: HTMLElement, id: string, value: string) {
  const input = container.querySelector<HTMLInputElement>(`#${id}`);
  expect(input, `找不到输入框 #${id}`).not.toBeNull();
  expect(input!.disabled, `输入框 #${id} 不应被禁用`).toBe(false);
  fireEvent.change(input!, { target: { value } });
}

/** List every JSON path where the test Key appears in the row (containment within a string counts too, e.g. TOML text) */
function findApiKeyLocations(value: unknown, path = ""): string[] {
  if (typeof value === "string") {
    return value.includes(TEST_API_KEY) ? [path] : [];
  }
  if (Array.isArray(value)) {
    return value.flatMap((item, index) =>
      findApiKeyLocations(item, `${path}[${index}]`),
    );
  }
  if (value && typeof value === "object") {
    return Object.entries(value).flatMap(([key, item]) =>
      findApiKeyLocations(item, path ? `${path}.${key}` : key),
    );
  }
  return [];
}

function toGoldenRow(appId: GoldenAppId, values: ProviderFormValues) {
  // JSON round trip: consistent with invoke serialization, dropping keys whose
  // value is undefined
  const serialized = JSON.parse(JSON.stringify(values)) as Record<
    string,
    unknown
  >;
  const { settingsConfig, presetId, ...rest } = serialized;
  const row = {
    ...rest,
    presetId:
      typeof presetId === "string"
        ? presetId.replace(new RegExp(`^${appId}-\\d+$`), `${appId}-<index>`)
        : presetId,
    settingsConfig: JSON.parse(settingsConfig as string) as unknown,
  };
  return {
    apiKeyLocations: findApiKeyLocations(row),
    row,
  };
}

async function submitPresetRow(appId: GoldenAppId, testCase: GoldenCase) {
  const onSubmit = vi.fn();
  const { container } = renderForm(appId, onSubmit);

  clickPreset(appId, testCase.preset);

  for (const [key, value] of Object.entries(testCase.templateValues ?? {})) {
    fillInputById(container, `template-${key}`, value);
  }
  if (testCase.fillApiKey) {
    fillInputById(container, API_KEY_INPUT_ID[appId], TEST_API_KEY);
  }

  fireEvent.click(screen.getByRole("button", { name: SUBMIT_LABEL }));

  await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
  expect(toastMocks.error).not.toHaveBeenCalled();
  // The soft validation confirmation dialog didn't pop up: it means preset +
  // Key already satisfy the submit conditions
  expect(screen.queryByText("仍要保存")).not.toBeInTheDocument();

  const values = onSubmit.mock.calls[0][0] as ProviderFormValues;

  // presetId must point back to the clicked preset (the snapshot only keeps the
  // format like claude-<index>)
  const presetIndex = Number(values.presetId?.replace(`${appId}-`, ""));
  expect(presetNameAt(appId, presetIndex)).toBe(testCase.preset);

  return toGoldenRow(appId, values);
}

describe("ProviderForm 预设新增行金标", () => {
  beforeEach(() => {
    toastMocks.error.mockReset();
  });

  describe.each<[GoldenAppId, GoldenCase[]]>([
    ["claude", CLAUDE_CASES],
    ["codex", CODEX_CASES],
  ])("%s", (appId, cases) => {
    it.each(cases.map((testCase) => [testCase.preset, testCase] as const))(
      "%s",
      async (_presetName, testCase) => {
        const golden = await submitPresetRow(appId, testCase);
        expect(golden).toMatchSnapshot();
      },
    );
  });
});

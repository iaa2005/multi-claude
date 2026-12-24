/**
 * The "vendor / version" of presets: one vendor's domestic site, overseas site
 * and various plans are merged into one row in step 1 of adding a provider, and
 * the version is then chosen in the preset bar of step 2. This is only a
 * grouping for display and affects neither requests nor `category`.
 *
 * How to write it: add `family` (the id here) to a preset, then write two
 * dimensions according to how the versions actually differ:
 * `planKey` (plan, see PRESET_PLAN_KEYS) and `regionKey` (region, see
 * PRESET_REGION_KEYS).
 * When they differ in only one dimension, write only that one (for example
 * Zhipu only has domestic / overseas, and Volcengine only has different plans).
 * Only mark vendors that really have several versions within the same app; when
 * an app is left with only one version, don't mark it, and it stays on its own
 * row as before.
 * A version with neither written uses its domain as the label (for example
 * sudocode.chat / sudocode.us of SudoCode).
 */
export interface PresetFamilyInfo {
  /** Name of the merged row */
  name: string;
  /** i18n key used when the name needs translating */
  nameKey?: string;
  /** Display order of plans (the order in the design mockup); plans not written or not listed go after, in the order of first appearance in the preset files */
  planOrder?: readonly PresetPlanKey[];
}

export const PRESET_FAMILIES = {
  "aws-bedrock": { name: "AWS Bedrock" },
  "baidu-qianfan": { name: "Baidu Qianfan" },
  compshare: { name: "Compshare", nameKey: "providerForm.presets.ucloud" },
  kimi: {
    name: "Kimi",
    planOrder: ["payg", "coding"],
  },
  minimax: { name: "MiniMax" },
  // Go is a coding subscription and Zen is pay-as-you-go, on the same workspace
  // key
  opencode: {
    name: "OpenCode",
    planOrder: ["coding", "payg"],
  },
  qianwen: { name: "千问AI平台" },
  qwencloud: { name: "QwenCloud" },
  siliconflow: { name: "SiliconFlow" },
  soruxgpt: {
    name: "SoruxGPT",
    planOrder: ["payg", "codingPlan"],
  },
  stepfun: { name: "StepFun" },
  streamlake: { name: "StreamLake" },
  sudocode: { name: "SudoCode" },
  tencent: {
    name: "Tencent Cloud",
    nameKey: "providerPreset.family.tencent",
    planOrder: ["tokenPlan", "enterpriseLite", "enterprisePro"],
  },
  volcengine: {
    name: "Volcengine",
    nameKey: "providerPreset.family.volcengine",
  },
  "xiaomi-mimo": { name: "Xiaomi MiMo" },
  zhipu: { name: "Zhipu GLM" },
} as const satisfies Record<string, PresetFamilyInfo>;

export type PresetFamilyId = keyof typeof PRESET_FAMILIES;

/**
 * Plans, displayed as `providerPreset.plan.<key>`. AKSK / API Key of AWS
 * Bedrock are authentication methods and are put in this dimension too (it has
 * only this dimension, and the UI still calls it "版本" (version) as before).
 */
export const PRESET_PLAN_KEYS = [
  "payg",
  "coding",
  "codingPlan",
  "agentPlan",
  "tokenPlan",
  "enterpriseLite",
  "enterprisePro",
  "stepPlan",
  "aksk",
  "apiKey",
] as const;

export type PresetPlanKey = (typeof PRESET_PLAN_KEYS)[number];

/** Regions, displayed as `providerPreset.region.<key>`; the array order is the display order (domestic first, then overseas) */
export const PRESET_REGION_KEYS = ["cn", "intl"] as const;

export type PresetRegionKey = (typeof PRESET_REGION_KEYS)[number];

/** Fields shared by the preset interfaces of all apps */
export interface PresetFamilyFields {
  /** Vendor (several versions of one vendor merged into one row), see PRESET_FAMILIES */
  family?: PresetFamilyId;
  /** Plan, see PRESET_PLAN_KEYS */
  planKey?: PresetPlanKey;
  /** Region, see PRESET_REGION_KEYS */
  regionKey?: PresetRegionKey;
}

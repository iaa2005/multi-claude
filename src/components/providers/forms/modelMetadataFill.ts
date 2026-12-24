// After a model is picked from the fetched list, convert the known parameters
// found into each app's field format and fill them into the row.
// Uniform rule: only fill empty fields and never touch values the user filled;
// booleans and modalities only fill toward "supported".

import type { KnownModelMetadata } from "@/lib/modelMetadata";
import type { CodexCatalogModel, OpenClawModel, OpenCodeModel } from "@/types";
import type { HermesModel } from "@/config/hermesProviderPresets";
import {
  PI_THINKING_LEVELS,
  type PiThinkingLevelMap,
} from "@/config/piThinkingProfiles";

/** Whether it differs before and after filling: don't notify the user when no field was filled. */
export const metadataFilledAnything = (before: unknown, after: unknown) =>
  JSON.stringify(before) !== JSON.stringify(after);

const isBlank = (value: unknown) =>
  value === undefined || value === null || String(value).trim() === "";

/** Only recognize text and image inputs (the modality fields of Codex / OpenClaw / Pi only have these two). */
function textImageModalities(
  modalities: string[] | undefined,
): string[] | undefined {
  if (!modalities) return undefined;
  return modalities.includes("image") ? ["text", "image"] : ["text"];
}

export function fillCodexCatalogModel<T extends CodexCatalogModel>(
  row: T,
  metadata: KnownModelMetadata,
  knownLevels: readonly string[],
): T {
  const next = { ...row };
  if (isBlank(row.contextWindow) && metadata.contextWindow) {
    next.contextWindow = String(metadata.contextWindow);
  }
  if (!row.reasoningLevels?.length && metadata.reasoningEfforts) {
    // Order by Codex's tier order and drop values it doesn't recognize.
    const levels = knownLevels.filter((level) =>
      metadata.reasoningEfforts?.includes(level),
    );
    if (levels.length > 0) next.reasoningLevels = levels;
  }
  if (!row.inputModalities && metadata.inputModalities) {
    next.inputModalities = textImageModalities(metadata.inputModalities);
  }
  return next;
}

export function fillOpenClawModel(
  model: OpenClawModel,
  metadata: KnownModelMetadata,
): OpenClawModel {
  const next = { ...model };
  if (isBlank(model.contextWindow) && metadata.contextWindow) {
    next.contextWindow = metadata.contextWindow;
  }
  if (isBlank(model.maxTokens) && metadata.maxOutputTokens) {
    next.maxTokens = metadata.maxOutputTokens;
  }
  if (model.reasoning === undefined && metadata.reasoning !== undefined) {
    next.reasoning = metadata.reasoning;
  } else if (metadata.reasoning === true) {
    next.reasoning = true;
  }
  if (!model.input?.length) {
    const input = textImageModalities(metadata.inputModalities);
    if (input) next.input = input;
  } else if (
    metadata.inputModalities?.includes("image") &&
    !model.input.includes("image")
  ) {
    // New rows default to text only; add image if the model supports it.
    next.input = [...model.input, "image"];
  }
  if (!model.cost && metadata.cost) {
    next.cost = { ...metadata.cost };
  }
  return next;
}

export function fillHermesModel(
  model: HermesModel,
  metadata: KnownModelMetadata,
): HermesModel {
  return isBlank(model.context_length) && metadata.contextWindow
    ? { ...model, context_length: metadata.contextWindow }
    : model;
}

export function fillOpenCodeModel(
  model: OpenCodeModel,
  metadata: KnownModelMetadata,
): OpenCodeModel {
  const next = { ...model };
  const limit = { ...(model.limit ?? {}) };
  if (isBlank(limit.context) && metadata.contextWindow) {
    limit.context = metadata.contextWindow;
  }
  if (isBlank(limit.output) && metadata.maxOutputTokens) {
    limit.output = metadata.maxOutputTokens;
  }
  if (Object.keys(limit).length > 0) next.limit = limit;
  if (model.modalities === undefined && metadata.inputModalities) {
    next.modalities = {
      input: metadata.inputModalities,
      output: metadata.outputModalities ?? ["text"],
    };
  }
  // OpenCode only generates thinking tiers (ctrl+t) for models whose reasoning
  // is true. Only fill true:
  // writing false would mask the models.dev entry of the same name, and a false
  // the user wrote explicitly isn't touched either.
  if (model.reasoning === undefined && metadata.reasoning === true) {
    next.reasoning = true;
  }
  return next;
}

const PI_EFFORT_LEVELS = PI_THINKING_LEVELS.filter((level) => level !== "off");

/**
 * Convert effort tiers into Pi's thinkingLevelMap, copying the rules of
 * `getEffortThinkingLevelMap`, which Pi officially uses to generate its
 * built-in model catalog from models.dev: listed tiers send the same-named
 * value, unlisted ones are written `null` to hide them; `off` sends `"none"`
 * when `none` is listed, and is otherwise hidden too. Not generated when no Pi
 * tier matches at all.
 */
export function piThinkingLevelMapFromEfforts(
  efforts: readonly string[] | undefined,
): PiThinkingLevelMap | undefined {
  const supported = new Set(efforts);
  if (
    !PI_EFFORT_LEVELS.some((level) => supported.has(level)) &&
    !supported.has("none")
  ) {
    return undefined;
  }
  const map: PiThinkingLevelMap = {
    off: supported.has("none") ? "none" : null,
  };
  for (const level of PI_EFFORT_LEVELS) {
    map[level] = supported.has(level) ? level : null;
  }
  return map;
}

export interface PiProviderProtocol {
  api: string;
  baseUrl: string;
  providerId: string;
  compat: Record<string, unknown>;
}

/**
 * Pi's runtime detection of thinking behavior for Chat Completions
 * (`detectCompat`): recognizes the thinking format and whether to send
 * `reasoning_effort` by provider ID and address, with values written in compat
 * taking priority.
 */
function piCompletionsThinking({
  baseUrl,
  providerId,
  compat,
}: Omit<PiProviderProtocol, "api">): { format: string; effort: boolean } {
  const url = baseUrl.toLowerCase();
  const is = (ids: string[], hosts: string[]) =>
    ids.includes(providerId) || hosts.some((host) => url.includes(host));
  const isDeepSeek = is(["deepseek"], ["deepseek.com"]);
  const isZai = is(["zai", "zai-coding-cn"], ["api.z.ai", "open.bigmodel.cn"]);
  const isTogether = is(["together"], ["api.together.ai", "api.together.xyz"]);
  const isAntLing = is(["ant-ling"], ["api.ant-ling.com"]);
  const isOpenRouter = is(["openrouter"], ["openrouter.ai"]);
  const detectedFormat = isDeepSeek
    ? "deepseek"
    : isZai
      ? "zai"
      : isTogether
        ? "together"
        : isAntLing
          ? "ant-ling"
          : isOpenRouter
            ? "openrouter"
            : "openai";
  const detectedEffort =
    !is(["xai"], ["api.x.ai"]) &&
    !isZai &&
    !is(["moonshotai", "moonshotai-cn"], ["api.moonshot."]) &&
    !isTogether &&
    !is(["cloudflare-ai-gateway"], ["gateway.ai.cloudflare.com"]) &&
    !is(["nvidia"], ["integrate.api.nvidia.com"]) &&
    !isAntLing;
  return {
    format:
      typeof compat.thinkingFormat === "string"
        ? compat.thinkingFormat
        : detectedFormat,
    effort:
      typeof compat.supportsReasoningEffort === "boolean"
        ? compat.supportsReasoningEffort
        : detectedEffort,
  };
}

/**
 * Whether Pi sends the tier to the upstream as is as `reasoning_effort`. Pi
 * officially generates the mapping from effort tiers only under such protocols
 * (`supportsDirectReasoningEffort`): Responses always; Chat Completions depends
 * on `piCompletionsThinking`. Protocols such as Anthropic also need extra
 * compat, so nothing is generated.
 */
export function piSendsReasoningEffort(protocol: PiProviderProtocol): boolean {
  if (protocol.api === "openai-responses") return true;
  if (protocol.api !== "openai-completions") return false;
  const { format, effort } = piCompletionsThinking(protocol);
  return format === "openai" && effort;
}

/**
 * Whether the preset mapping can be used for this row: the protocol must be the
 * same, and the compat the preset writes explicitly must not conflict with
 * values the user already wrote; Chat Completions additionally requires that
 * after adding the missing compat, the thinking format and whether
 * `reasoning_effort` is sent as detected by Pi match the preset (the preset may
 * depend on defaults Pi detects by address).
 * Returns the mapping and the compat to add to the model when usable.
 */
export function piPresetThinkingFor(
  piThinking: KnownModelMetadata["piThinking"],
  effective: PiProviderProtocol,
): { map: PiThinkingLevelMap; missingCompat: Record<string, unknown> } | null {
  if (!piThinking || piThinking.api !== effective.api) {
    return null;
  }
  const missingCompat: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(piThinking.compat ?? {})) {
    if (effective.compat[key] === undefined) missingCompat[key] = value;
    else if (JSON.stringify(effective.compat[key]) !== JSON.stringify(value)) {
      return null;
    }
  }
  if (piThinking.api === "openai-completions") {
    const preset = piCompletionsThinking({
      baseUrl: piThinking.baseUrl,
      providerId: "",
      compat: piThinking.compat ?? {},
    });
    const actual = piCompletionsThinking({
      ...effective,
      compat: { ...effective.compat, ...missingCompat },
    });
    if (preset.format !== actual.format || preset.effort !== actual.effort) {
      return null;
    }
  }
  return { map: { ...piThinking.thinkingLevelMap }, missingCompat };
}

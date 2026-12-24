import {
  normalizeModelsDevModelId,
  type ModelsDevModel,
  type ModelsDevResponse,
} from "./modelsDev";

/**
 * Known parameters of a model, for the form to complete empty fields when the
 * user picks a model from the fetched list. Each app converts it to its own
 * field format (Codex `contextWindow`, Hermes `context_length`, OpenCode
 * `limit.context`…).
 */
export interface KnownModelMetadata {
  contextWindow?: number;
  maxOutputTokens?: number;
  reasoning?: boolean;
  /** Reasoning tiers accepted by the model (effort-type values of `reasoning_options` in models.dev). */
  reasoningEfforts?: string[];
  /**
   * Reasoning tier mapping manually verified in the Pi preset of the same
   * address. The mapping only holds under the preset's protocol and compat
   * (e.g. Moonshot needs compat to turn on `reasoning_effort`), so the three
   * are carried out together.
   */
  piThinking?: {
    thinkingLevelMap: Readonly<Record<string, string | null>>;
    api: string;
    baseUrl: string;
    compat?: Readonly<Record<string, unknown>>;
  };
  inputModalities?: string[];
  outputModalities?: string[];
  /** USD / million tokens. Taken only from the same provider; the original vendor fallback carries no price. */
  cost?: {
    input: number;
    output: number;
    cacheRead?: number;
    cacheWrite?: number;
  };
}

/** Where the parameters come from: a preset of the same address, or models.dev. Told to the user in the completion hint. */
export type ModelMetadataSource = "preset" | "models-dev";

export interface ResolvedModelMetadata extends KnownModelMetadata {
  /** The sources that actually contributed fields, ordered by priority. */
  sources: ModelMetadataSource[];
}

/** A preset's address and its manually verified model parameters. */
export interface PresetModelSource {
  baseUrl: string;
  models: ReadonlyMap<string, KnownModelMetadata>;
}

const VERSION_SEGMENT = /^v\d+(?:(?:alpha|beta)\d*)?$/;
const REQUEST_SEGMENTS = new Set(["responses", "messages"]);

/**
 * Normalizes the address to "domain + path", removing a trailing version number
 * (`v1`, `v4`, `v1beta`) and request path (`chat/completions`, `responses`,
 * `messages`): with or without these it is the same endpoint. The rest of the
 * path must be exactly the same to count as the same endpoint:
 * `opencode.ai/zen/v1` and `/zen/go/v1`, `api.z.ai/api/paas/v4` and
 * `/api/coding/paas/v4` are different plans under the same domain with
 * different windows and prices, and must not be mixed just because one is a
 * parent path of the other.
 */
function endpointKey(url: string): string | null {
  const trimmed = url.trim();
  if (!trimmed) return null;
  let parsed: URL;
  try {
    parsed = new URL(
      /^[a-z][a-z0-9+.-]*:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`,
    );
  } catch {
    return null;
  }
  const segments = parsed.pathname
    .split("/")
    .filter(Boolean)
    .map((segment) => segment.toLowerCase());
  for (;;) {
    const last = segments[segments.length - 1];
    if (last === "completions" && segments[segments.length - 2] === "chat") {
      segments.length -= 2;
    } else if (REQUEST_SEGMENTS.has(last) || VERSION_SEGMENT.test(last)) {
      segments.length -= 1;
    } else {
      break;
    }
  }
  return [parsed.hostname.toLowerCase(), ...segments].join("/");
}

/** Picks candidates that are the same endpoint as the address, keeping the original order. */
function matchEndpoint<T>(
  baseUrl: string,
  candidates: readonly T[],
  endpointOf: (candidate: T) => string | null,
): T[] {
  const target = endpointKey(baseUrl);
  if (!target) return [];
  return candidates.filter((candidate) => endpointOf(candidate) === target);
}

function findModelInMap<T>(
  models: ReadonlyMap<string, T>,
  modelId: string,
): T | undefined {
  const exact = models.get(modelId);
  if (exact !== undefined) return exact;
  const lower = modelId.toLowerCase();
  const normalized = normalizeModelsDevModelId(modelId);
  let normalizedMatch: T | undefined;
  for (const [id, value] of models) {
    if (id.toLowerCase() === lower) return value;
    if (
      normalizedMatch === undefined &&
      normalizeModelsDevModelId(id) === normalized
    ) {
      normalizedMatch = value;
    }
  }
  return normalizedMatch;
}

interface IndexedProvider {
  endpoint: string | null;
  models: Map<string, ModelsDevModel>;
}

interface ModelsDevIndex {
  providers: IndexedProvider[];
  byId: Map<string, IndexedProvider>;
  /** Normalized ID → same-named entries of each vendor, used by the original vendor fallback. */
  byNormalizedId: Map<string, { providerId: string; model: ModelsDevModel }[]>;
  /** Providers pointed to by `canonical_model_id`, i.e. original vendors. */
  vendors: Set<string>;
}

const indexCache = new WeakMap<ModelsDevResponse, ModelsDevIndex>();

function indexModelsDev(data: ModelsDevResponse): ModelsDevIndex {
  const cached = indexCache.get(data);
  if (cached) return cached;

  const providers: IndexedProvider[] = [];
  const byId = new Map<string, IndexedProvider>();
  const byNormalizedId = new Map<
    string,
    { providerId: string; model: ModelsDevModel }[]
  >();
  const vendors = new Set<string>();

  for (const [providerId, provider] of Object.entries(data)) {
    if (!provider || typeof provider !== "object") continue;
    const models = new Map<string, ModelsDevModel>();
    for (const [modelId, model] of Object.entries(provider.models ?? {})) {
      if (!model || typeof model !== "object") continue;
      models.set(modelId, model);
      const normalized = normalizeModelsDevModelId(modelId);
      if (normalized) {
        const list = byNormalizedId.get(normalized) ?? [];
        list.push({ providerId, model });
        byNormalizedId.set(normalized, list);
      }
      const canonical = model.canonical_model_id;
      if (typeof canonical === "string" && canonical.includes("/")) {
        vendors.add(canonical.slice(0, canonical.indexOf("/")));
      }
    }
    const indexed: IndexedProvider = {
      endpoint:
        typeof provider.api === "string" ? endpointKey(provider.api) : null,
      models,
    };
    providers.push(indexed);
    byId.set(providerId, indexed);
  }

  const index = { providers, byId, byNormalizedId, vendors };
  indexCache.set(data, index);
  return index;
}

/** Positive integer (accepts numeric strings; windows in forms are often stored as strings); otherwise returns undefined. */
export function positiveInteger(value: unknown): number | undefined {
  const parsed =
    typeof value === "string" && value.trim() ? Number(value) : value;
  return typeof parsed === "number" && Number.isFinite(parsed) && parsed > 0
    ? Math.trunc(parsed)
    : undefined;
}

/** String list with empties removed, lowercased and deduplicated; returns undefined for an empty list. */
export function stringList(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const list = value
    .filter((item): item is string => typeof item === "string")
    .map((item) => item.trim().toLowerCase())
    .filter(Boolean);
  return list.length > 0 ? [...new Set(list)] : undefined;
}

function metadataFromModelsDev(
  model: ModelsDevModel,
  withCost: boolean,
): KnownModelMetadata {
  const efforts = stringList(
    (model.reasoning_options ?? [])
      .filter((option) => option?.type === "effort")
      .flatMap((option) => option.values ?? []),
  );
  const cost = model.cost;
  const hasCost =
    withCost &&
    typeof cost?.input === "number" &&
    typeof cost?.output === "number";
  return {
    contextWindow: positiveInteger(model.limit?.context),
    maxOutputTokens: positiveInteger(model.limit?.output),
    reasoning:
      typeof model.reasoning === "boolean" ? model.reasoning : undefined,
    reasoningEfforts: efforts,
    inputModalities: stringList(model.modalities?.input),
    outputModalities: stringList(model.modalities?.output),
    cost: hasCost
      ? {
          input: cost.input as number,
          output: cost.output as number,
          ...(typeof cost.cache_read === "number"
            ? { cacheRead: cost.cache_read }
            : {}),
          ...(typeof cost.cache_write === "number"
            ? { cacheWrite: cost.cache_write }
            : {}),
        }
      : undefined,
  };
}

/** Recognizes the provider in models.dev by address, then looks up this model under it. */
function findByProvider(
  index: ModelsDevIndex,
  baseUrl: string,
  modelId: string,
): ModelsDevModel | undefined {
  for (const provider of matchEndpoint(
    baseUrl,
    index.providers,
    (p) => p.endpoint,
  )) {
    const model = findModelInMap(provider.models, modelId);
    if (model) return model;
  }
  return undefined;
}

/**
 * Original vendor fallback: the original vendor entry pointed to by same-named
 * entries; only when no entry points anywhere, use the same-named entry under
 * the vendor's own name. When pointing to more than one original vendor it is
 * unclear which model it is, so give up.
 *
 * "Under the original vendor's name" is only a fallback: original vendors also
 * host others' models (NVIDIA has `minimaxai/minimax-m2.7` under its name), and
 * counting it alongside the pointed results would treat it as a second original
 * vendor.
 */
function findByVendor(
  index: ModelsDevIndex,
  modelId: string,
): ModelsDevModel | undefined {
  const normalized = normalizeModelsDevModelId(modelId);
  const pointed = new Map<string, ModelsDevModel>();
  const owned = new Map<string, ModelsDevModel>();
  for (const { providerId, model } of index.byNormalizedId.get(normalized) ??
    []) {
    const canonical = model.canonical_model_id;
    if (typeof canonical === "string" && canonical.includes("/")) {
      const vendorId = canonical.slice(0, canonical.indexOf("/"));
      const vendorModel = index.byId
        .get(vendorId)
        ?.models.get(canonical.slice(vendorId.length + 1));
      if (vendorModel) {
        pointed.set(canonical, vendorModel);
        continue;
      }
    }
    if (index.vendors.has(providerId)) {
      owned.set(`${providerId}/${model.id ?? normalized}`, model);
    }
  }
  const found = pointed.size > 0 ? pointed : owned;
  return found.size === 1 ? found.values().next().value : undefined;
}

function mergeMissing(
  primary: KnownModelMetadata,
  fallback: KnownModelMetadata,
): KnownModelMetadata {
  const merged: KnownModelMetadata = { ...primary };
  for (const [key, value] of Object.entries(fallback) as [
    keyof KnownModelMetadata,
    KnownModelMetadata[keyof KnownModelMetadata],
  ][]) {
    if (merged[key] === undefined && value !== undefined) {
      (merged as Record<string, unknown>)[key] = value;
    }
  }
  return merged;
}

function fieldCount(metadata: KnownModelMetadata): number {
  return Object.values(metadata).filter((value) => value !== undefined).length;
}

/**
 * Looks up the known parameters of a model. Values are taken field by field by
 * priority:
 * 1. The manually verified row in the preset of the same address (windows of
 *    the same model differ a lot between deployments, e.g. glm-5.2 ranges from
 *    200K to 1M, and the preset states this provider's real value);
 * 2. The same provider recognized by address in models.dev;
 * 3. The original vendor entry in models.dev (without price: the resale price
 *    differs from the original price; reasoning tiers are used, since the vast
 *    majority of relays match the original vendor), also used to fill fields
 *    the provider entry lacks even when the provider is recognized.
 * Returns null if nothing is found.
 */
export function resolveModelMetadata(
  modelId: string,
  options: {
    baseUrl: string;
    presets?: readonly PresetModelSource[];
    modelsDev?: ModelsDevResponse;
  },
): ResolvedModelMetadata | null {
  const id = modelId.trim();
  if (!id) return null;

  let metadata: KnownModelMetadata = {};
  const sources: ModelMetadataSource[] = [];
  const add = (source: ModelMetadataSource, found: KnownModelMetadata) => {
    const before = fieldCount(metadata);
    metadata = mergeMissing(metadata, found);
    if (fieldCount(metadata) > before && !sources.includes(source)) {
      sources.push(source);
    }
  };

  for (const preset of matchEndpoint(
    options.baseUrl,
    options.presets ?? [],
    (source) => endpointKey(source.baseUrl),
  )) {
    const presetModel = findModelInMap(preset.models, id);
    if (presetModel) {
      add("preset", presetModel);
      break;
    }
  }

  if (options.modelsDev) {
    const index = indexModelsDev(options.modelsDev);
    const providerModel = findByProvider(index, options.baseUrl, id);
    if (providerModel) {
      add("models-dev", metadataFromModelsDev(providerModel, true));
    }
    const vendorModel = findByVendor(index, id);
    if (vendorModel) {
      add("models-dev", metadataFromModelsDev(vendorModel, false));
    }
  }

  return sources.length > 0 ? { ...metadata, sources } : null;
}

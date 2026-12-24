import { useEffect, useMemo, useState } from "react";
import {
  useInfiniteQuery,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { sessionsApi } from "@/lib/api/sessions";
import type {
  ContentRef,
  ImageRef,
  SessionMessage,
  TranscriptChunk,
} from "@/types";
import { buildTurnIndex, buildTurns } from "@/components/sessions/reader/turns";

/**
 * Data layer of the session reading page: read sessions in chunked streaming,
 * fetch block full text on demand, turn images into Blob URLs.
 */

export const sessionKeys = {
  messages: (providerId?: string, sourcePath?: string) =>
    ["sessionMessages", providerId, sourcePath] as const,
  transcript: (providerId?: string, sourcePath?: string) =>
    ["sessionTranscript", providerId, sourcePath] as const,
  blockContent: (providerId?: string, sourcePath?: string, ref?: ContentRef) =>
    [
      "sessionBlockContent",
      providerId,
      sourcePath,
      ref ? stableKey(ref) : null,
    ] as const,
};

/** Key-order-independent serialization: used for query keys and cache keys of ContentRef / ImageRef */
export const stableKey = (value: unknown): string => {
  if (Array.isArray(value)) return `[${value.map(stableKey).join(",")}]`;
  if (value && typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>)
      .filter(([, item]) => item !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : 1))
      .map(([key, item]) => `${JSON.stringify(key)}:${stableKey(item)}`);
    return `{${entries.join(",")}}`;
  }
  return JSON.stringify(value);
};

// ─── One-shot read (old interface, for scenarios such as copying a whole
// segment) ─────────────────────────────────

export const useSessionMessagesQuery = (
  providerId?: string,
  sourcePath?: string,
) => {
  return useQuery<SessionMessage[]>({
    queryKey: sessionKeys.messages(providerId, sourcePath),
    queryFn: async () => sessionsApi.getMessages(providerId!, sourcePath!),
    enabled: Boolean(providerId && sourcePath),
    staleTime: 30 * 1000,
  });
};

// ─── Chunked streaming read
// ─────────────────────────────────────────────────────────

export type TranscriptHeader = Extract<TranscriptChunk, { type: "header" }>;

export interface TranscriptState {
  header: TranscriptHeader | null;
  messages: SessionMessage[];
  /** Done received (or fell back to one-shot read) */
  done: boolean;
  payloadBytes?: number;
}

export const EMPTY_TRANSCRIPT: TranscriptState = {
  header: null,
  messages: [],
  done: false,
};

/** Merge one chunk into the accumulated state (immutable update); an Error chunk throws */
export const applyTranscriptChunk = (
  state: TranscriptState,
  chunk: TranscriptChunk,
): TranscriptState => {
  switch (chunk.type) {
    case "header":
      return { ...state, header: chunk };
    case "messages": {
      const messages = state.messages.slice(0, chunk.start);
      messages.push(...chunk.messages);
      return { ...state, messages };
    }
    case "done":
      return { ...state, done: true, payloadBytes: chunk.payloadBytes };
    case "error":
      throw new Error(chunk.message);
  }
};

/** Grace time to wait for Done after the command returns: the order of Channel messages and the command return value is not guaranteed */
export const TRANSCRIPT_DONE_GRACE_MS = 3000;

/** Fallback for old backends (without stream_session_messages): one-shot read + the frontend computes the turn index itself */
const loadTranscriptOnce = async (
  providerId: string,
  sourcePath: string,
): Promise<TranscriptState> => {
  const messages = await sessionsApi.getMessages(providerId, sourcePath);
  return {
    header: {
      type: "header",
      total: messages.length,
      turns: buildTurnIndex(buildTurns(messages)),
      cached: false,
      parseMs: 0,
    },
    messages,
    done: true,
  };
};

/**
 * Reads the whole session: calls back with the accumulated state on every chunk
 * received and resolves after Done. Falls back to get_session_messages if it
 * fails without receiving any chunk.
 */
export const loadTranscript = async (
  providerId: string,
  sourcePath: string,
  onProgress?: (state: TranscriptState) => void,
): Promise<TranscriptState> => {
  let state = EMPTY_TRANSCRIPT;
  let received = false;
  let failure: unknown;
  let settle: () => void = () => {};
  const finished = new Promise<void>((resolve) => {
    settle = resolve;
  });

  try {
    await sessionsApi.streamMessages(providerId, sourcePath, (chunk) => {
      received = true;
      try {
        state = applyTranscriptChunk(state, chunk);
      } catch (error) {
        failure = error;
        settle();
        return;
      }
      onProgress?.(state);
      if (state.done) settle();
    });
  } catch (error) {
    if (!received) return loadTranscriptOnce(providerId, sourcePath);
    throw error;
  }

  let timer: ReturnType<typeof setTimeout> | undefined;
  await Promise.race([
    finished,
    new Promise<void>((resolve) => {
      timer = setTimeout(resolve, TRANSCRIPT_DONE_GRACE_MS);
    }),
  ]);
  clearTimeout(timer);
  if (failure) throw failure;
  return { ...state, done: true };
};

export interface SessionTranscriptResult {
  header: TranscriptHeader | null;
  messages: SessionMessage[];
  /** Receiving the first data (background refresh does not count) */
  isStreaming: boolean;
  progress: { loaded: number; total: number | null };
  isLoading: boolean;
  isError: boolean;
  error: unknown;
  refetch: () => Promise<unknown>;
}

/**
 * TanStack Query wrapper of stream_session_messages: setQueryData on every
 * chunk received in queryFn, so rendering can happen as soon as the first
 * packet arrives. During background refresh intermediate states are not pushed
 * (to avoid already shown content flashing back to half).
 */
export const useSessionTranscript = (
  providerId?: string,
  sourcePath?: string,
): SessionTranscriptResult => {
  const queryClient = useQueryClient();
  const queryKey = sessionKeys.transcript(providerId, sourcePath);
  const query = useQuery<TranscriptState>({
    queryKey,
    queryFn: async () => {
      const previous = queryClient.getQueryData<TranscriptState>(queryKey);
      const live = !previous?.done;
      return loadTranscript(providerId!, sourcePath!, (state) => {
        if (live) queryClient.setQueryData(queryKey, state);
      });
    },
    enabled: Boolean(providerId && sourcePath),
    staleTime: 30 * 1000,
  });
  const data = query.data ?? EMPTY_TRANSCRIPT;
  return {
    header: data.header,
    messages: data.messages,
    isStreaming: query.isFetching && !data.done,
    progress: {
      loaded: data.messages.length,
      total: data.header?.total ?? null,
    },
    isLoading: query.isLoading,
    isError: query.isError,
    error: query.error,
    refetch: query.refetch,
  };
};

// ─── Block full text
// ───────────────────────────────────────────────────────────────

/** Characters fetched per request (§5.1 default 512KB) */
export const BLOCK_PAGE_CHARS = 512 * 1024;
/** The frontend stops loading after accumulating more than 2MB and suggests copying the source file path (rule 12) */
export const BLOCK_MAX_CHARS = 2 * 1024 * 1024;

export interface BlockContentResult {
  text: string;
  totalLen: number | null;
  /** Can still "加载更多" (load more) */
  hasMore: boolean;
  /** The 2MB limit is reached but there is more content */
  tooLarge: boolean;
  loadMore: () => void;
  isLoading: boolean;
  isFetchingMore: boolean;
  error: unknown;
}

/** get_session_block_content: fetch the full text on demand, paginated "加载更多" (load more), results never expire */
export const useBlockContent = (
  providerId: string | undefined,
  sourcePath: string | undefined,
  ref: ContentRef | undefined,
  options: { enabled?: boolean } = {},
): BlockContentResult => {
  const query = useInfiniteQuery({
    queryKey: sessionKeys.blockContent(providerId, sourcePath, ref),
    queryFn: ({ pageParam }) =>
      sessionsApi.getBlockContent(providerId!, sourcePath!, ref!, {
        offset: pageParam,
        limit: BLOCK_PAGE_CHARS,
      }),
    initialPageParam: 0,
    getNextPageParam: (last, pages) => {
      const loaded = pages.reduce((sum, page) => sum + page.text.length, 0);
      return last.truncated &&
        last.nextOffset !== undefined &&
        loaded < BLOCK_MAX_CHARS
        ? last.nextOffset
        : undefined;
    },
    enabled:
      Boolean(providerId && sourcePath && ref) && options.enabled !== false,
    staleTime: Infinity,
  });
  const pages = query.data?.pages ?? [];
  const text = useMemo(() => pages.map((page) => page.text).join(""), [pages]);
  const last = pages[pages.length - 1];
  return {
    text,
    totalLen: last?.totalLen ?? null,
    hasMore: Boolean(query.hasNextPage),
    tooLarge: Boolean(last?.truncated) && !query.hasNextPage,
    loadMore: () => {
      void query.fetchNextPage();
    },
    isLoading: query.isLoading,
    isFetchingMore: query.isFetchingNextPage,
    error: query.error,
  };
};

// ─── Images ─────────────────────────────────────────────────────────────────

/** Blob URL cache limit (§6.3: LRU 32 images) */
export const SESSION_IMAGE_CACHE_SIZE = 32;

interface CachedImage {
  url: string;
  refs: number;
}

const imageCache = new Map<string, CachedImage>();
const imageLoads = new Map<string, Promise<string>>();
/** Number of waiters per image still waiting for the load result and not yet holding it; images with waiters are not evicted */
const imageWaiters = new Map<string, number>();

const startWaiting = (key: string) =>
  imageWaiters.set(key, (imageWaiters.get(key) ?? 0) + 1);

const stopWaiting = (key: string) => {
  const left = (imageWaiters.get(key) ?? 0) - 1;
  if (left > 0) imageWaiters.set(key, left);
  else imageWaiters.delete(key);
};

/**
 * When over the limit, evict unused images least recently used and revoke. An
 * image that finished loading but whose waiters have not yet taken it also
 * counts as in use (when several images finish loading at once they would evict
 * each other)
 */
const evictImages = () => {
  for (const [key, entry] of imageCache) {
    if (imageCache.size <= SESSION_IMAGE_CACHE_SIZE) return;
    if (entry.refs > 0 || imageWaiters.has(key)) continue;
    URL.revokeObjectURL(entry.url);
    imageCache.delete(key);
  }
};

const loadImageUrl = (
  key: string,
  providerId: string,
  sourcePath: string,
  image: ImageRef,
) => {
  let pending = imageLoads.get(key);
  if (!pending) {
    pending = sessionsApi
      .getImage(providerId, sourcePath, image)
      .then((bytes) => {
        const url = URL.createObjectURL(
          new Blob([bytes], { type: image.mediaType }),
        );
        imageCache.set(key, { url, refs: 0 });
        evictImages();
        return url;
      })
      .finally(() => imageLoads.delete(key));
    imageLoads.set(key, pending);
  }
  return pending;
};

/** Take out and hold the cache entry (move to the LRU tail) */
const acquireImage = (key: string) => {
  const entry = imageCache.get(key);
  if (!entry) return undefined;
  imageCache.delete(key);
  imageCache.set(key, { ...entry, refs: entry.refs + 1 });
  return entry.url;
};

const releaseImage = (key: string) => {
  const entry = imageCache.get(key);
  if (entry) entry.refs = Math.max(0, entry.refs - 1);
  evictImages();
};

/** Clear the image cache and revoke all Blob URLs (leaving the reading page, for tests) */
export const clearSessionImageCache = () => {
  imageCache.forEach((entry) => URL.revokeObjectURL(entry.url));
  imageCache.clear();
  imageLoads.clear();
  imageWaiters.clear();
};

export interface SessionImageResult {
  url: string | null;
  isLoading: boolean;
  error: unknown;
}

/**
 * get_session_image → Blob URL. enabled is left to the caller (turned on only
 * when entering the viewport, rule 13); the same image used in several places
 * shares one URL, which stays in the LRU after unmount and is revoked only when
 * evicted.
 */
export const useSessionImage = (
  providerId: string | undefined,
  sourcePath: string | undefined,
  image: ImageRef | undefined,
  options: { enabled?: boolean } = {},
): SessionImageResult => {
  const enabled =
    Boolean(providerId && sourcePath && image) && options.enabled !== false;
  const key = image ? `${providerId}|${sourcePath}|${stableKey(image)}` : "";
  const [state, setState] = useState<SessionImageResult>({
    url: null,
    isLoading: false,
    error: null,
  });

  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    let acquired = false;
    const take = () => {
      const url = acquireImage(key);
      acquired = Boolean(url);
      setState({ url: url ?? null, isLoading: false, error: null });
    };
    if (imageCache.has(key)) {
      take();
    } else {
      setState({ url: null, isLoading: true, error: null });
      startWaiting(key);
      loadImageUrl(key, providerId!, sourcePath!, image!).then(
        () => {
          stopWaiting(key);
          // Do not hold if already unmounted; no longer waiting for it, run one
          // more eviction to avoid exceeding the limit
          if (cancelled) evictImages();
          else take();
        },
        (error: unknown) => {
          stopWaiting(key);
          if (!cancelled) setState({ url: null, isLoading: false, error });
        },
      );
    }
    return () => {
      cancelled = true;
      if (acquired) releaseImage(key);
    };
    // image content is already reflected in the key. eslint-disable-next-line
    // react-hooks/exhaustive-deps
  }, [enabled, key]);

  return enabled ? state : { url: null, isLoading: false, error: null };
};

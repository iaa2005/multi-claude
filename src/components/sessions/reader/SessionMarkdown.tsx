import { markdownLanguage } from "@codemirror/lang-markdown";
import { invoke } from "@tauri-apps/api/core";
import { ArrowUpRight } from "lucide-react";
import {
  createContext,
  Fragment,
  memo,
  type MouseEvent,
  type ReactNode,
  useContext,
  useMemo,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

import { toast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { highlightText } from "../utils";
import { fileUrlToPath, PathChip, shortenPath } from "./PathChip";
import {
  SESSION_INLINE_CODE_CLASS,
  SessionCodeBlock,
} from "./SessionCodeBlock";

// Base version: src/components/sessions/SessionMarkdown.tsx from
// farion1231/cc-switch#6332. After moving into the reader page it was changed
// to v7 tokens, links go through open_external, local paths render as PathChip,
// and a plain text fallback for very long content was added.

type MarkdownNode = ReturnType<typeof markdownLanguage.parser.parse>["topNode"];

/** Beyond this length Markdown isn't parsed and it falls back to "plain text + fenced code" (§7.1 single block ≤ 64KB) */
export const MARKDOWN_PARSE_LIMIT = 65536;

export interface SessionMarkdownProps {
  content: string;
  searchQuery?: string;
  /** Session project directory: local paths are shown as relative paths */
  projectDir?: string;
  /** body: the final reply body; note: in-process explanation (small text, secondary color) */
  variant?: "body" | "note";
  /** Open external links (http/https/mailto); when not passed, the `open_external` command is called */
  onOpenLink?: (url: string) => void;
  /** "Show in Finder"; when not passed, the `reveal_session_path` command is called */
  onRevealPath?: (path: string) => void;
  /** Whether remote images load directly; default false, the request is only sent after the user clicks */
  autoLoadRemoteImages?: boolean;
  /** Rendering of local images (`![](/abs/path.png)`); when not passed they show as a path chip */
  renderLocalImage?: (path: string, alt: string) => ReactNode;
  className?: string;
}

const MARKER_NODES = new Set([
  "CodeMark",
  "EmphasisMark",
  "HeaderMark",
  "LinkMark",
  "ListMark",
  "QuoteMark",
  "StrikethroughMark",
  "SubscriptMark",
  "SuperscriptMark",
  "TaskMarker",
]);

// Links/images that can't be resolved are output verbatim per CommonMark: these
// nodes render as literal text, while other inline markers (such as bold
// delimiters) are hidden as usual.
const LINK_SYNTAX_NODES: ReadonlySet<string> = new Set([
  "LinkMark",
  "LinkLabel",
  "LinkTitle",
  "URL",
]);
const LITERAL_LINK_SKIPPED_NODES: ReadonlySet<string> = new Set(
  [...MARKER_NODES].filter((name) => name !== "LinkMark"),
);
const NO_NODES: ReadonlySet<string> = new Set();

interface TraversalOptions {
  skippedNodes?: ReadonlySet<string>;
  // Nodes output verbatim from the source.
  literalNodes?: ReadonlySet<string>;
  // Only traverse the child nodes within this range (used to take only the
  // link's visible text).
  from?: number;
  to?: number;
}

const LITERAL_LINK_OPTIONS: TraversalOptions = {
  skippedNodes: LITERAL_LINK_SKIPPED_NODES,
  literalNodes: LINK_SYNTAX_NODES,
};

// Collapsed preview, visible match detection and rendering parse the same
// content consecutively in one render pass, so caching the latest parse result
// covers this access pattern.
let lastParse: {
  content: string;
  tree: ReturnType<typeof markdownLanguage.parser.parse>;
} | null = null;

const parseMarkdown = (content: string) => {
  if (lastParse?.content !== content) {
    lastParse = { content, tree: markdownLanguage.parser.parse(content) };
  }
  return lastParse.tree;
};

// `[docs](<https://example.com/page>)` is valid Markdown, but lezer's URL node
// text includes the angle brackets, which must be stripped before the protocol
// check.
const stripAngleBrackets = (value: string) => {
  const trimmed = value.trim();
  return trimmed.length > 1 && trimmed.startsWith("<") && trimmed.endsWith(">")
    ? trimmed.slice(1, -1).trim()
    : trimmed;
};

const safeExternalUrl = (value: string) => {
  const url = stripAngleBrackets(value);
  if (/^(https?:|mailto:)/i.test(url)) return url;
  if (/^www\./i.test(url)) return `https://${url}`;
  if (/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(url)) return `mailto:${url}`;
  return null;
};

const safeRemoteImageUrl = (value: string) => {
  const candidate = stripAngleBrackets(value);
  const normalized = /^www\./i.test(candidate)
    ? `https://${candidate}`
    : candidate;

  try {
    const url = new URL(normalized);
    return url.protocol === "http:" || url.protocol === "https:"
      ? normalized
      : null;
  } catch {
    return null;
  }
};

// Local path: a `file://` URL or an absolute path (POSIX, `~/`, Windows drive
// letter). Relative paths can't be resolved reliably and are still output
// literally.
const localPathTarget = (value: string) => {
  const target = stripAngleBrackets(value);
  if (/^file:\/\//i.test(target)) {
    const path = fileUrlToPath(target);
    return path ? path : null;
  }
  if (/^(\/(?!\/)|~\/|[A-Za-z]:[\\/])/.test(target)) return target;
  return null;
};

type LinkTarget =
  | { kind: "external"; url: string }
  | { kind: "path"; path: string };

const resolveLinkTargetValue = (value: string): LinkTarget | null => {
  const url = safeExternalUrl(value);
  if (url) return { kind: "external", url };
  const path = localPathTarget(value);
  return path ? { kind: "path", path } : null;
};

type ImageTarget =
  | { kind: "remote"; src: string }
  | { kind: "path"; path: string };

const resolveImageTargetValue = (value: string): ImageTarget | null => {
  const src = safeRemoteImageUrl(value);
  if (src) return { kind: "remote", src };
  const path = localPathTarget(value);
  return path ? { kind: "path", path } : null;
};

const renderText = (text: string, searchQuery?: string) =>
  searchQuery ? highlightText(text, searchQuery) : text;

const childNodes = (node: MarkdownNode) => {
  const children: MarkdownNode[] = [];
  for (let child = node.firstChild; child; child = child.nextSibling) {
    children.push(child);
  }
  return children;
};

const childNodesWithin = (node: MarkdownNode, from: number, to: number) =>
  childNodes(node).filter((child) => child.from >= from && child.to <= to);

// Reference definitions: label → raw target (already confirmed to resolve to a
// link or image).
type LinkReferences = ReadonlyMap<string, string>;
const EMPTY_LINK_REFERENCES: LinkReferences = new Map();

interface RenderContext {
  searchQuery?: string;
  linkReferences: LinkReferences;
  projectDir?: string;
}

const EMPTY_CONTEXT: RenderContext = { linkReferences: EMPTY_LINK_REFERENCES };

const normalizeReferenceLabel = (value: string) => {
  const label =
    value.startsWith("[") && value.endsWith("]") ? value.slice(1, -1) : value;
  return label.trim().replace(/\s+/g, " ").toLowerCase();
};

// Range of the link's visible text: between the first two LinkMarks. The URL,
// title and the whitespace between them are outside the range and must not get
// into the label.
const getLinkLabelRange = (node: MarkdownNode) => {
  const marks = childNodes(node).filter((child) => child.name === "LinkMark");
  return marks.length >= 2 ? { from: marks[0].to, to: marks[1].from } : null;
};

const getLinkLabelSource = (node: MarkdownNode, source: string) => {
  const range = getLinkLabelRange(node);
  return range ? source.slice(range.from, range.to) : "";
};

const getReferenceLabel = (node: MarkdownNode, source: string) => {
  const labelNode = node.getChild("LinkLabel");
  const explicitLabel = labelNode
    ? normalizeReferenceLabel(source.slice(labelNode.from, labelNode.to))
    : "";

  // Collapsed and shortcut references use their source label, not the rendered
  // text. Formatting markers are part of the CommonMark reference key.
  return (
    explicitLabel || normalizeReferenceLabel(getLinkLabelSource(node, source))
  );
};

const collectLinkReferences = (root: MarkdownNode, source: string) => {
  const references = new Map<string, string>();

  const visit = (node: MarkdownNode) => {
    if (node.name === "LinkReference") {
      const labelNode = node.getChild("LinkLabel");
      const urlNode = node.getChild("URL");
      if (labelNode && urlNode) {
        const label = normalizeReferenceLabel(
          source.slice(labelNode.from, labelNode.to),
        );
        const target = source.slice(urlNode.from, urlNode.to);
        if (
          !references.has(label) &&
          (resolveLinkTargetValue(target) || resolveImageTargetValue(target))
        ) {
          references.set(label, target);
        }
      }
    }

    childNodes(node).forEach(visit);
  };

  visit(root);
  return references;
};

const getTargetSource = (
  node: MarkdownNode,
  source: string,
  linkReferences: LinkReferences,
) => {
  const urlNode = node.getChild("URL");
  return urlNode
    ? source.slice(urlNode.from, urlNode.to)
    : linkReferences.get(getReferenceLabel(node, source));
};

const resolveLinkTarget = (
  node: MarkdownNode,
  source: string,
  linkReferences: LinkReferences,
) => {
  const target = getTargetSource(node, source, linkReferences);
  return target ? resolveLinkTargetValue(target) : null;
};

const resolveImageTarget = (
  node: MarkdownNode,
  source: string,
  linkReferences: LinkReferences,
) => {
  const target = getTargetSource(node, source, linkReferences);
  return target ? resolveImageTargetValue(target) : null;
};

interface UnclosedFence {
  fence: string;
  // Container prefix of the fence's opening line. The closing line keeps the
  // quote markers and equal-width indentation; a top-level fence without a
  // prefix would otherwise end the container first and then open a new code
  // block containing only an ellipsis.
  prefix: string;
}

const findUnclosedFence = (
  node: MarkdownNode,
  source: string,
): UnclosedFence | null => {
  if (node.name === "FencedCode" && node.to === source.length) {
    const marks = childNodes(node).filter((child) => child.name === "CodeMark");
    if (marks.length === 1) {
      const lineStart = source.lastIndexOf("\n", marks[0].from - 1) + 1;
      // A list marker may only appear on the first line of a list item; on the
      // closing line it is replaced by equal-width spaces to keep the
      // indentation, otherwise another list item would start.
      const prefix = source
        .slice(lineStart, marks[0].from)
        .replace(/[^>\s]/g, " ");
      return { fence: source.slice(marks[0].from, marks[0].to), prefix };
    }
  }

  for (const child of childNodes(node)) {
    const fence = findUnclosedFence(child, source);
    if (fence) return fence;
  }

  return null;
};

/** Collapsed preview: truncate to maxLength, and if the cut is inside an unclosed fence, add the closing fence */
export const createCollapsedMarkdownPreview = (
  content: string,
  maxLength: number,
) => {
  const preview = content.slice(0, maxLength);
  const tree = parseMarkdown(preview);
  const unclosed = findUnclosedFence(tree.topNode, preview);

  return unclosed
    ? `${preview}\n${unclosed.prefix}${unclosed.fence}\n\n…`
    : `${preview}…`;
};

// Nodes that, like in renderNode, produce no visible text (TableDelimiter, link
// reference definitions, code block language tags). CodeInfo is only output as
// the data-language attribute.
const HIDDEN_TEXT_NODES = new Set([
  "CodeInfo",
  "LinkReference",
  "TableDelimiter",
]);

const decodeEntityText = (raw: string) => {
  const element = document.createElement("textarea");
  element.innerHTML = raw;
  return element.value;
};

// Normalization of inline code before rendering: newlines become spaces, and
// paired leading/trailing spaces are removed.
const getInlineCodeText = (node: MarkdownNode, source: string) => {
  const marks = childNodes(node).filter((child) => child.name === "CodeMark");
  const firstMark = marks[0];
  const lastMark = marks[marks.length - 1];
  const code = (
    firstMark && lastMark
      ? source.slice(firstMark.to, lastMark.from)
      : source.slice(node.from, node.to)
  ).replace(/\n/g, " ");

  return code.startsWith(" ") && code.endsWith(" ") && code.trim()
    ? code.slice(1, -1)
    : code;
};

// Collect the text actually visible after rendering. For nodes transformed at
// render time (entities, escapes, inline code, path shortening), the
// transformed result must be pushed rather than the source slice, otherwise
// match detection goes out of step with the highlight result: detection says
// "highlightable" but rendering fails to match, losing both ways.
const collectVisibleTextPieces = (
  node: MarkdownNode,
  source: string,
  pieces: string[],
  ctx: RenderContext,
  {
    skippedNodes = MARKER_NODES,
    literalNodes = NO_NODES,
    from = node.from,
    to = node.to,
  }: TraversalOptions = {},
) => {
  // The `|` delimiter between table cells isn't output when rendering, so only
  // the cells themselves are collected.
  if (node.name === "TableHeader" || node.name === "TableRow") {
    for (const child of childNodes(node)) {
      if (child.name === "TableCell") {
        collectVisibleTextPieces(child, source, pieces, ctx);
      }
    }
    return;
  }

  let cursor = from;

  for (const child of childNodesWithin(node, from, to)) {
    if (child.from > cursor) {
      pieces.push(source.slice(cursor, child.from));
    }

    if (literalNodes.has(child.name)) {
      pieces.push(source.slice(child.from, child.to));
    } else if (
      !skippedNodes.has(child.name) &&
      !HIDDEN_TEXT_NODES.has(child.name)
    ) {
      if (child.name === "Image") {
        const target = resolveImageTarget(child, source, ctx.linkReferences);
        if (target?.kind === "remote") {
          pieces.push(getLinkLabelSource(child, source));
        } else if (target?.kind === "path") {
          pieces.push(shortenPath(target.path, ctx.projectDir));
        } else {
          collectVisibleTextPieces(
            child,
            source,
            pieces,
            ctx,
            LITERAL_LINK_OPTIONS,
          );
        }
      } else if (child.name === "Link" || child.name === "Autolink") {
        const range = getLinkLabelRange(child);
        const target = range
          ? resolveLinkTarget(child, source, ctx.linkReferences)
          : null;
        if (target?.kind === "path" && child.name === "Autolink") {
          pieces.push(shortenPath(target.path, ctx.projectDir));
        } else {
          collectVisibleTextPieces(
            child,
            source,
            pieces,
            ctx,
            range && target ? range : LITERAL_LINK_OPTIONS,
          );
        }
      } else if (child.name === "Entity") {
        pieces.push(decodeEntityText(source.slice(child.from, child.to)));
      } else if (child.name === "Escape") {
        pieces.push(source.slice(child.from + 1, child.to));
      } else if (child.name === "InlineCode") {
        pieces.push(getInlineCodeText(child, source));
      } else {
        collectVisibleTextPieces(child, source, pieces, ctx);
      }
    }
    cursor = child.to;
  }

  if (cursor < to) {
    pieces.push(source.slice(cursor, to));
  }
};

// ---------------------------------------------------------------------------
// Fallback for very long content: only recognize fenced code, show the rest as
// plain text
// ---------------------------------------------------------------------------

export type PlainTextBlock =
  | { type: "text"; text: string }
  | { type: "code"; language: string; code: string };

/** Split the content into plain text segments and fenced code segments; an unclosed fence extends to the end */
export const splitFencedCode = (content: string): PlainTextBlock[] => {
  const blocks: PlainTextBlock[] = [];
  const lines = content.replace(/\r\n/g, "\n").split("\n");
  let text: string[] = [];
  let code: string[] | null = null;
  let language = "";
  let fence = "";

  const pushText = () => {
    const value = text.join("\n").replace(/^\n+|\n+$/g, "");
    if (value.trim()) blocks.push({ type: "text", text: value });
    text = [];
  };

  for (const line of lines) {
    if (code === null) {
      const open = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)/.exec(line);
      if (open) {
        pushText();
        code = [];
        fence = open[1];
        language = open[2] ?? "";
      } else {
        text.push(line);
      }
      continue;
    }

    const trimmed = line.trim();
    if (
      trimmed.length >= fence.length &&
      trimmed === fence[0].repeat(trimmed.length)
    ) {
      blocks.push({ type: "code", language, code: code.join("\n") });
      code = null;
      continue;
    }
    code.push(line);
  }

  if (code !== null) {
    blocks.push({ type: "code", language, code: code.join("\n") });
  }
  pushText();
  return blocks;
};

export interface SessionPlainTextProps {
  content: string;
  searchQuery?: string;
  className?: string;
}

/**
 * Plain text + fenced code: used for user questions (decision D7) and for the
 * very long Markdown fallback; no inline syntax is parsed.
 */
export const SessionPlainText = memo(function SessionPlainText({
  content,
  searchQuery,
  className,
}: SessionPlainTextProps) {
  const blocks = useMemo(() => splitFencedCode(content), [content]);

  return (
    <div
      className={cn(
        "min-w-0 break-words text-body text-fg-1 [overflow-wrap:anywhere]",
        className,
      )}
    >
      {blocks.map((block, index) =>
        block.type === "code" ? (
          <SessionCodeBlock
            key={index}
            code={block.code}
            language={block.language}
            searchQuery={searchQuery}
          />
        ) : (
          <p
            key={index}
            className="my-1.5 whitespace-pre-wrap first:mt-0 last:mb-0"
          >
            {renderText(block.text, searchQuery)}
          </p>
        ),
      )}
    </div>
  );
});

// Decide whether the search term would appear within one continuous rendered
// text fragment. highlightText can only highlight matches within a single text
// fragment; matches hidden in link URLs or crossing inline node boundaries
// (such as a bold boundary) are invisible after rendering, and the caller has
// to show the source snippet separately.
export const hasHighlightableMarkdownMatch = (
  content: string,
  query: string,
  projectDir?: string,
) => {
  if (!query) return false;
  const normalized = query.toLowerCase();

  if (content.length > MARKDOWN_PARSE_LIMIT) {
    return splitFencedCode(content).some((block) =>
      (block.type === "code" ? block.code : block.text)
        .toLowerCase()
        .includes(normalized),
    );
  }

  const pieces: string[] = [];
  const root = parseMarkdown(content).topNode;
  collectVisibleTextPieces(root, content, pieces, {
    linkReferences: collectLinkReferences(root, content),
    projectDir,
  });
  return pieces.some((piece) => piece.toLowerCase().includes(normalized));
};

// ---------------------------------------------------------------------------
// Interaction: link opening, path display, remote image loading. Passed down
// via Context so callback changes don't rerender the whole tree.
// ---------------------------------------------------------------------------

/** Default external link opening: the backend `open_external` only allows http/https/mailto */
export const openSessionLink = async (url: string) => {
  await invoke("open_external", { url });
};

interface MarkdownActions {
  openLink: (url: string) => void;
  revealPath?: (path: string) => void;
  autoLoadRemoteImages: boolean;
  renderLocalImage?: (path: string, alt: string) => ReactNode;
}

const defaultOpenLink = (url: string) => {
  openSessionLink(url).catch((error: unknown) => {
    toast.error(
      error instanceof Error && error.message ? error.message : String(error),
    );
  });
};

const MarkdownActionsContext = createContext<MarkdownActions>({
  openLink: defaultOpenLink,
  autoLoadRemoteImages: false,
});

const LINK_CLASS =
  "rounded-[2px] text-action-text underline-offset-[3px] hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";

interface ExternalLinkProps {
  url: string;
  children: ReactNode;
}

/**
 * External link: keep href so assistive technology recognizes it as a link, but
 * intercept the default navigation and always hand it to `open_external`
 * (system browser) to open.
 */
const ExternalLink = ({ url, children }: ExternalLinkProps) => {
  const { openLink } = useContext(MarkdownActionsContext);
  const isWeb = /^https?:/i.test(url);

  const handleClick = (event: MouseEvent<HTMLAnchorElement>) => {
    event.preventDefault();
    openLink(url);
  };

  return (
    <a
      href={url}
      title={url}
      rel="noopener noreferrer"
      onClick={handleClick}
      onAuxClick={(event) => event.preventDefault()}
      className={LINK_CLASS}
    >
      {children}
      {isWeb && (
        <ArrowUpRight
          aria-hidden
          className="ms-px inline size-3 align-[-1px] opacity-70"
        />
      )}
    </a>
  );
};

const MarkdownPathChip = (props: {
  path: string;
  projectDir?: string;
  label?: ReactNode;
  searchQuery?: string;
}) => {
  const { revealPath } = useContext(MarkdownActionsContext);
  return <PathChip {...props} onReveal={revealPath} />;
};

/** Local image: show the image when the caller provides a renderer (the reader page uses SessionImage), otherwise fall back to a path chip */
const MarkdownLocalImage = (props: {
  path: string;
  alt: string;
  projectDir?: string;
  searchQuery?: string;
}) => {
  const { renderLocalImage } = useContext(MarkdownActionsContext);
  if (renderLocalImage) return <>{renderLocalImage(props.path, props.alt)}</>;
  return (
    <MarkdownPathChip
      path={props.path}
      projectDir={props.projectDir}
      searchQuery={props.searchQuery}
    />
  );
};

interface RemoteImageProps {
  src: string;
  alt: string;
  searchQuery?: string;
}

const RemoteImage = ({ src, alt, searchQuery }: RemoteImageProps) => {
  const { t } = useTranslation();
  const { autoLoadRemoteImages } = useContext(MarkdownActionsContext);
  const [loadedSrc, setLoadedSrc] = useState<string | null>(null);
  const [failedSrc, setFailedSrc] = useState<string | null>(null);

  const label =
    alt ||
    t("sessionManager.remoteImage", {
      defaultValue: "远程图片",
    });

  // Degrade to a link when loading fails
  if (failedSrc === src) {
    return (
      <ExternalLink url={src}>{renderText(label, searchQuery)}</ExternalLink>
    );
  }

  if (autoLoadRemoteImages || loadedSrc === src) {
    return (
      <img
        src={src}
        alt={alt}
        title={src}
        loading="lazy"
        decoding="async"
        referrerPolicy="no-referrer"
        onError={() => setFailedSrc(src)}
        className="my-2 block max-h-80 max-w-full rounded-[8px] border border-border object-contain"
      />
    );
  }

  const loadLabel = t("sessionManager.reader.image.loadRemote", {
    defaultValue: "加载远程图片",
  });
  return (
    <button
      type="button"
      title={src}
      aria-label={`${loadLabel}: ${label}`}
      onClick={() => setLoadedSrc(src)}
      className="my-2 flex max-w-full flex-col items-start rounded-[8px] border border-dashed border-border-strong bg-subtle px-3 py-2 text-left text-caption text-fg-2 transition-colors hover:text-fg-1 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      <span className="max-w-full truncate font-medium">
        {renderText(label, searchQuery)}
      </span>
      <span className="text-fg-3">{loadLabel}</span>
    </button>
  );
};

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

const renderChildren = (
  node: MarkdownNode,
  source: string,
  ctx: RenderContext = EMPTY_CONTEXT,
  {
    skippedNodes = MARKER_NODES,
    literalNodes = NO_NODES,
    from = node.from,
    to = node.to,
  }: TraversalOptions = {},
): ReactNode[] => {
  const { searchQuery } = ctx;
  const result: ReactNode[] = [];
  let cursor = from;

  childNodesWithin(node, from, to).forEach((child, index) => {
    if (child.from > cursor) {
      result.push(
        <Fragment key={`text-${cursor}`}>
          {renderText(source.slice(cursor, child.from), searchQuery)}
        </Fragment>,
      );
    }

    if (literalNodes.has(child.name)) {
      result.push(
        <Fragment key={`literal-${child.from}`}>
          {renderText(source.slice(child.from, child.to), searchQuery)}
        </Fragment>,
      );
    } else if (!skippedNodes.has(child.name)) {
      result.push(
        <Fragment key={`${child.name}-${child.from}-${index}`}>
          {renderNode(child, source, ctx)}
        </Fragment>,
      );
    }
    cursor = child.to;
  });

  if (cursor < to) {
    result.push(
      <Fragment key={`text-${cursor}`}>
        {renderText(source.slice(cursor, to), searchQuery)}
      </Fragment>,
    );
  }

  return result;
};

const renderCode = (node: MarkdownNode, source: string, ctx: RenderContext) => {
  const codeNodes = childNodes(node).filter(
    (child) => child.name === "CodeText",
  );
  const languageNode = node.getChild("CodeInfo");
  const code = codeNodes
    .map((codeNode) => source.slice(codeNode.from, codeNode.to))
    .join("");
  const language = languageNode
    ? source.slice(languageNode.from, languageNode.to).trim()
    : undefined;

  return (
    <SessionCodeBlock
      code={code}
      language={language}
      searchQuery={ctx.searchQuery}
    />
  );
};

const renderInlineCode = (
  node: MarkdownNode,
  source: string,
  ctx: RenderContext,
) => (
  <code className={SESSION_INLINE_CODE_CLASS}>
    {renderText(getInlineCodeText(node, source), ctx.searchQuery)}
  </code>
);

const renderLink = (node: MarkdownNode, source: string, ctx: RenderContext) => {
  const target = resolveLinkTarget(node, source, ctx.linkReferences);
  const range = getLinkLabelRange(node);

  // When a target can't be resolved (undefined reference, relative path,
  // protocol not allowlisted), output verbatim per CommonMark, keeping the
  // brackets together with the target; lezer produces a Link node for any
  // `[...]`, and without this, ordinary text like `[0]` or `[Tool: shell]`
  // would lose its brackets.
  if (!target || !range) {
    return <>{renderChildren(node, source, ctx, LITERAL_LINK_OPTIONS)}</>;
  }

  if (target.kind === "path") {
    return (
      <MarkdownPathChip
        path={target.path}
        projectDir={ctx.projectDir}
        searchQuery={ctx.searchQuery}
        label={
          node.name === "Autolink"
            ? undefined
            : renderChildren(node, source, ctx, range)
        }
      />
    );
  }

  const label =
    node.name === "Autolink"
      ? renderText(source.slice(range.from, range.to), ctx.searchQuery)
      : renderChildren(node, source, ctx, range);

  return <ExternalLink url={target.url}>{label}</ExternalLink>;
};

const renderImage = (
  node: MarkdownNode,
  source: string,
  ctx: RenderContext,
) => {
  const target = resolveImageTarget(node, source, ctx.linkReferences);

  if (!target) {
    return <>{renderChildren(node, source, ctx, LITERAL_LINK_OPTIONS)}</>;
  }

  if (target.kind === "path") {
    return (
      <MarkdownLocalImage
        path={target.path}
        alt={getLinkLabelSource(node, source)}
        projectDir={ctx.projectDir}
        searchQuery={ctx.searchQuery}
      />
    );
  }

  return (
    <RemoteImage
      src={target.src}
      alt={getLinkLabelSource(node, source)}
      searchQuery={ctx.searchQuery}
    />
  );
};

const renderTable = (
  node: MarkdownNode,
  source: string,
  ctx: RenderContext,
) => {
  const header = node.getChild("TableHeader");
  const rows = childNodes(node).filter((child) => child.name === "TableRow");

  return (
    <div className="my-2 max-w-full overflow-x-auto">
      <table className="w-full border-collapse text-left text-caption">
        {header && <thead>{renderNode(header, source, ctx)}</thead>}
        {rows.length > 0 && (
          <tbody>
            {rows.map((row) => (
              <Fragment key={row.from}>{renderNode(row, source, ctx)}</Fragment>
            ))}
          </tbody>
        )}
      </table>
    </div>
  );
};

const renderTableRow = (
  node: MarkdownNode,
  source: string,
  ctx: RenderContext,
) => (
  <tr>
    {childNodes(node)
      .filter((child) => child.name === "TableCell")
      .map((cell) => (
        <Fragment key={cell.from}>{renderNode(cell, source, ctx)}</Fragment>
      ))}
  </tr>
);

// Heading levels map to the reader page font sizes: h1 → title, h2 → section,
// h3 and below → body
const HEADING_CLASS: Record<number, string> = {
  1: "mt-4 text-title",
  2: "mt-3 text-section",
  3: "mt-3 text-body font-semibold",
};

const renderNode = (
  node: MarkdownNode,
  source: string,
  ctx: RenderContext = EMPTY_CONTEXT,
): ReactNode => {
  const { searchQuery } = ctx;
  const children = () => renderChildren(node, source, ctx);

  if (/^(ATX|Setext)Heading[1-6]$/.test(node.name)) {
    const level = Number(node.name.at(-1));
    const className = cn(
      "mb-1.5 tracking-normal text-fg-1 first:mt-0",
      HEADING_CLASS[level] ?? "mt-2 text-body font-semibold text-fg-2",
    );
    if (level === 1) return <h1 className={className}>{children()}</h1>;
    if (level === 2) return <h2 className={className}>{children()}</h2>;
    if (level === 3) return <h3 className={className}>{children()}</h3>;
    if (level === 4) return <h4 className={className}>{children()}</h4>;
    if (level === 5) return <h5 className={className}>{children()}</h5>;
    return <h6 className={className}>{children()}</h6>;
  }

  switch (node.name) {
    case "Document":
      return <>{children()}</>;
    case "Paragraph":
      return <p className="my-1.5 first:mt-0 last:mb-0">{children()}</p>;
    case "StrongEmphasis":
      return <strong className="font-semibold">{children()}</strong>;
    case "Emphasis":
      return <em>{children()}</em>;
    case "Strikethrough":
      return <del className="text-fg-2">{children()}</del>;
    case "Subscript":
      return <sub>{children()}</sub>;
    case "Superscript":
      return <sup>{children()}</sup>;
    case "InlineCode":
      return renderInlineCode(node, source, ctx);
    case "FencedCode":
    case "CodeBlock":
      return renderCode(node, source, ctx);
    case "BulletList":
      return (
        <ul className="my-1.5 list-disc space-y-1 pl-5 marker:text-fg-3">
          {children()}
        </ul>
      );
    case "OrderedList": {
      const firstMark = node.getChild("ListItem")?.getChild("ListMark");
      const start = firstMark
        ? Number.parseInt(source.slice(firstMark.from, firstMark.to), 10)
        : 1;
      return (
        <ol
          className="my-1.5 list-decimal space-y-1 pl-5 marker:text-fg-3"
          start={Number.isNaN(start) ? 1 : start}
        >
          {children()}
        </ol>
      );
    }
    case "ListItem":
      return <li className="pl-0.5">{children()}</li>;
    case "Task": {
      const marker = node.getChild("TaskMarker");
      const checked = marker
        ? /x/i.test(source.slice(marker.from, marker.to))
        : false;
      return (
        <span className="inline-flex items-start gap-1.5">
          <input
            type="checkbox"
            checked={checked}
            readOnly
            disabled
            className="mt-[3px] size-3.5 accent-action"
          />
          <span>{children()}</span>
        </span>
      );
    }
    case "Blockquote":
      return (
        <blockquote className="my-2 border-l-2 border-border-strong pl-3 text-fg-2">
          {children()}
        </blockquote>
      );
    case "HorizontalRule":
      return <hr className="my-3 border-border" />;
    case "Table":
      return renderTable(node, source, ctx);
    case "TableHeader":
    case "TableRow":
      return renderTableRow(node, source, ctx);
    case "TableCell": {
      const isHeader = node.parent?.name === "TableHeader";
      const Cell = isHeader ? "th" : "td";
      return (
        <Cell
          className={cn(
            "border border-border px-2 py-1.5 align-top",
            isHeader && "bg-subtle font-semibold",
          )}
        >
          {children()}
        </Cell>
      );
    }
    case "TableDelimiter":
    case "LinkReference":
      return null;
    case "Link":
    case "Autolink":
      return renderLink(node, source, ctx);
    case "URL": {
      const label = source.slice(node.from, node.to);
      const href = safeExternalUrl(label);
      return href ? (
        <ExternalLink url={href}>{renderText(label, searchQuery)}</ExternalLink>
      ) : (
        renderText(label, searchQuery)
      );
    }
    case "Image":
      return renderImage(node, source, ctx);
    case "HardBreak":
      return <br />;
    case "Escape":
      return renderText(source.slice(node.from + 1, node.to), searchQuery);
    case "Entity":
      return renderText(
        decodeEntityText(source.slice(node.from, node.to)),
        searchQuery,
      );
    default:
      if (MARKER_NODES.has(node.name)) return null;
      return <>{children()}</>;
  }
};

const VARIANT_CLASS = {
  body: "text-body text-fg-1",
  note: "text-caption text-fg-2",
} as const;

/** Full Markdown rendering (falls back to SessionPlainText beyond MARKDOWN_PARSE_LIMIT) */
const MarkdownTree = memo(function MarkdownTree({
  content,
  searchQuery,
  projectDir,
}: Pick<SessionMarkdownProps, "content" | "searchQuery" | "projectDir">) {
  const tree = useMemo(() => parseMarkdown(content), [content]);
  const linkReferences = useMemo(
    () => collectLinkReferences(tree.topNode, content),
    [content, tree],
  );
  const rendered = useMemo(
    () =>
      renderNode(tree.topNode, content, {
        searchQuery,
        linkReferences,
        projectDir,
      }),
    [content, linkReferences, projectDir, searchQuery, tree],
  );
  return <>{rendered}</>;
});

export const SessionMarkdown = memo(function SessionMarkdown({
  content,
  searchQuery,
  projectDir,
  variant = "body",
  onOpenLink,
  onRevealPath,
  autoLoadRemoteImages = false,
  renderLocalImage,
  className,
}: SessionMarkdownProps) {
  const actions = useMemo<MarkdownActions>(
    () => ({
      openLink: onOpenLink ?? defaultOpenLink,
      revealPath: onRevealPath,
      autoLoadRemoteImages,
      renderLocalImage,
    }),
    [autoLoadRemoteImages, onOpenLink, onRevealPath, renderLocalImage],
  );

  if (content.length > MARKDOWN_PARSE_LIMIT) {
    return (
      <SessionPlainText
        content={content}
        searchQuery={searchQuery}
        className={cn(VARIANT_CLASS[variant], className)}
      />
    );
  }

  return (
    <MarkdownActionsContext.Provider value={actions}>
      <div
        data-session-markdown=""
        className={cn(
          "min-w-0 break-words [overflow-wrap:anywhere]",
          VARIANT_CLASS[variant],
          className,
        )}
      >
        <MarkdownTree
          content={content}
          searchQuery={searchQuery}
          projectDir={projectDir}
        />
      </div>
    </MarkdownActionsContext.Provider>
  );
});

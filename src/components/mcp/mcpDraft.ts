import { parse as parseToml } from "smol-toml";
import type { McpServerSpec } from "@/types";
import { normalizeTomlText } from "@/utils/textNormalization";

/**
 * Draft of the MCP drawer: one piece of data shared by the form and JSON
 * (draftOf / specOf of artboard Mcp.dc.html). Pure functions, no UI or i18n; on
 * error return an error code translated by the component.
 */

export type McpTransport = "stdio" | "http" | "sse";

export interface KeyValueRow {
  key: string;
  value: string;
}

export interface McpDraftConnection {
  transport: McpTransport;
  command: string;
  args: string[];
  env: KeyValueRow[];
  cwd: string;
  url: string;
  headers: KeyValueRow[];
  /** Fields the form does not know are preserved as is on save */
  extra: Record<string, unknown>;
}

/** JSON does not show real env / headers values; use this placeholder */
export const SECRET_MASK = "••••••••";

const KNOWN_FIELDS = new Set([
  "type",
  "command",
  "args",
  "env",
  "cwd",
  "url",
  "headers",
]);

function isObject(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

function rowsOf(value: unknown): KeyValueRow[] {
  if (!isObject(value)) return [];
  return Object.entries(value).map(([key, v]) => ({
    key,
    value: v == null ? "" : String(v),
  }));
}

function objectOf(rows: KeyValueRow[]): Record<string, string> {
  const out: Record<string, string> = {};
  for (const row of rows) {
    const key = row.key.trim();
    if (key) out[key] = row.value;
  }
  return out;
}

export function transportOf(spec: McpServerSpec | undefined): McpTransport {
  if (spec?.type === "http" || spec?.type === "sse") return spec.type;
  if (!spec?.type && typeof spec?.url === "string" && !spec?.command) {
    return "http";
  }
  return "stdio";
}

/** Second line of the list: stdio shows command + arguments, http/sse shows the URL without the protocol. Never contains env / headers. */
export function summaryOf(spec: McpServerSpec | undefined): string {
  if (!spec) return "";
  if (transportOf(spec) !== "stdio") {
    return String(spec.url ?? "").replace(/^https?:\/\//i, "");
  }
  const args = Array.isArray(spec.args) ? spec.args.map(String) : [];
  return [spec.command ?? "", ...args].join(" ").trim();
}

export function connectionOf(
  spec: McpServerSpec | undefined,
): McpDraftConnection {
  const source = spec ?? {};
  const extra: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(source)) {
    if (!KNOWN_FIELDS.has(key)) extra[key] = value;
  }
  return {
    transport: transportOf(source),
    command: typeof source.command === "string" ? source.command : "",
    args: Array.isArray(source.args) ? source.args.map(String) : [],
    env: rowsOf(source.env),
    cwd: typeof source.cwd === "string" ? source.cwd : "",
    url: typeof source.url === "string" ? source.url : "",
    headers: rowsOf(source.headers),
    extra,
  };
}

/** Draft → McpServerSpec. With mask=true, replace env / headers values with placeholders (only for JSON display). */
export function specOf(conn: McpDraftConnection, mask = false): McpServerSpec {
  const spec: McpServerSpec = {};
  if (conn.transport === "stdio") {
    spec.type = "stdio";
    spec.command = conn.command.trim();
    const args = conn.args.filter((arg) => arg !== "");
    if (args.length) spec.args = args;
    const env = objectOf(conn.env);
    if (Object.keys(env).length) spec.env = env;
    if (conn.cwd.trim()) spec.cwd = conn.cwd.trim();
  } else {
    spec.type = conn.transport;
    spec.url = conn.url.trim();
    const headers = objectOf(conn.headers);
    if (Object.keys(headers).length) spec.headers = headers;
  }
  for (const [key, value] of Object.entries(conn.extra)) {
    spec[key] = value;
  }
  if (mask) {
    for (const field of ["env", "headers"] as const) {
      const map = spec[field];
      if (isObject(map)) {
        spec[field] = Object.fromEntries(
          Object.keys(map).map((key) => [key, SECRET_MASK]),
        );
      }
    }
  }
  return spec;
}

export function jsonTextOf(conn: McpDraftConnection, reveal: boolean): string {
  return JSON.stringify(specOf(conn, !reveal), null, 2);
}

export function secretCountOf(conn: McpDraftConnection): number {
  const rows = conn.transport === "stdio" ? conn.env : conn.headers;
  return rows.filter((row) => row.key.trim()).length;
}

// ─── Format normalization (OpenCode local/remote, streamable-http,
// http_headers) ─────────
function fromOpenCode(value: Record<string, unknown>): McpServerSpec {
  if (
    value.type === "remote" ||
    (typeof value.url === "string" && !value.command)
  ) {
    const spec: McpServerSpec = {
      type: "http",
      url: typeof value.url === "string" ? value.url : "",
    };
    if (isObject(value.headers)) {
      spec.headers = value.headers as Record<string, string>;
    }
    return spec;
  }
  const command = Array.isArray(value.command)
    ? value.command.map(String)
    : [String(value.command ?? "")];
  const spec: McpServerSpec = { type: "stdio", command: command[0] ?? "" };
  if (command.length > 1) spec.args = command.slice(1);
  if (isObject(value.environment)) {
    spec.env = value.environment as Record<string, string>;
  }
  if (isObject(value.env)) spec.env = value.env as Record<string, string>;
  return spec;
}

export function normalizeSpec(value: Record<string, unknown>): McpServerSpec {
  if (
    Array.isArray(value.command) ||
    value.type === "local" ||
    value.type === "remote"
  ) {
    return fromOpenCode(value);
  }
  const spec = JSON.parse(JSON.stringify(value)) as McpServerSpec;
  const rawType = String(spec.type ?? "");
  if (rawType === "streamable-http" || rawType === "streamableHttp") {
    spec.type = "http";
  }
  if (!spec.type) {
    spec.type =
      typeof spec.url === "string" && !spec.command ? "http" : "stdio";
  }
  if (isObject(spec.http_headers) && !spec.headers) {
    spec.headers = spec.http_headers as Record<string, string>;
    delete spec.http_headers;
  }
  return spec;
}

function looksLikeSpec(value: unknown): value is Record<string, unknown> {
  return (
    isObject(value) &&
    (typeof value.command === "string" ||
      Array.isArray(value.command) ||
      typeof value.url === "string")
  );
}

function entriesOf(map: Record<string, unknown>) {
  return Object.entries(map)
    .filter(([, value]) => isObject(value))
    .map(([name, value]) => ({
      name,
      spec: normalizeSpec(value as Record<string, unknown>),
    }));
}

// ─── Paste recognition
// ────────────────────────────────────────────────────────────
export type PasteFormat =
  | "mcpServers"
  | "opencode"
  | "codex"
  | "codexToml"
  | "single"
  | "named";

export interface PastedServer {
  /** Empty when a single server object has no name */
  name: string;
  spec: McpServerSpec;
}

export type PasteResult =
  | { ok: true; format: PasteFormat; items: PastedServer[] }
  | { ok: false };

function recognizeObject(obj: Record<string, unknown>): PasteResult {
  let items: PastedServer[] | null = null;
  let format: PasteFormat = "single";
  if (isObject(obj.mcpServers)) {
    items = entriesOf(obj.mcpServers);
    format = "mcpServers";
  } else if (isObject(obj.mcp)) {
    items = Object.entries(obj.mcp)
      .filter(([, value]) => isObject(value))
      .map(([name, value]) => ({
        name,
        spec: fromOpenCode(value as Record<string, unknown>),
      }));
    format = "opencode";
  } else if (isObject(obj.mcp_servers)) {
    items = entriesOf(obj.mcp_servers);
    format = "codex";
  } else if (looksLikeSpec(obj)) {
    items = [{ name: "", spec: normalizeSpec(obj) }];
    format = "single";
  } else {
    const keys = Object.keys(obj);
    if (keys.length && keys.every((key) => looksLikeSpec(obj[key]))) {
      items = entriesOf(obj);
      format = "named";
    }
  }
  if (!items || items.length === 0) return { ok: false };
  return { ok: true, format, items };
}

/**
 * Recognize a pasted MCP config: a single server object, "名称": {…} ("name":
 * {…}), {"mcpServers": {…}}, Codex's [mcp_servers.名称] (name) (TOML) or
 * mcp_servers (JSON), OpenCode's mcp.local / remote. Returns null for empty
 * text.
 */
export function recognizePaste(text: string): PasteResult | null {
  const trimmed = text.trim();
  if (!trimmed) return null;

  if (/^\s*\[mcp_servers\./m.test(trimmed)) {
    try {
      const parsed = parseToml(normalizeTomlText(trimmed));
      const servers = (parsed as Record<string, unknown>).mcp_servers;
      if (!isObject(servers)) return { ok: false };
      const items = entriesOf(servers);
      return items.length
        ? { ok: true, format: "codexToml", items }
        : { ok: false };
    } catch {
      return { ok: false };
    }
  }

  let parsed: unknown = null;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    try {
      parsed = JSON.parse(`{${trimmed.replace(/,\s*$/, "")}}`);
    } catch {
      parsed = null;
    }
  }
  if (!isObject(parsed)) return { ok: false };
  return recognizeObject(parsed);
}

// ─── Text of the JSON tab → spec ─────────────────────────────────────────────
export type JsonParseError =
  | { kind: "syntax"; line: number | null }
  | { kind: "notObject" }
  /** The value is still the placeholder, but the draft has no original value of this key to swap back (the key was renamed, or newly added) */
  | { kind: "maskedUnknown"; field: "env" | "headers"; key: string };

export type JsonParseResult =
  | { ok: true; spec: McpServerSpec }
  | { ok: false; error: JsonParseError };

function lineOfError(error: unknown, text: string): number | null {
  const message = String((error as Error)?.message ?? "");
  const lineMatch = /line (\d+)/.exec(message);
  if (lineMatch) return Number(lineMatch[1]);
  const posMatch = /position (\d+)/.exec(message);
  if (posMatch) return text.slice(0, Number(posMatch[1])).split("\n").length;
  return null;
}

/**
 * Parse the JSON tab; swap placeholder values back to the originals in the
 * draft. Originals are looked up by key name: if a renamed or newly added key
 * still has the placeholder, there is no original to swap, and it must not be
 * silently saved as an empty string (the credential would be lost), so report
 * an error asking the user to fill in the real value.
 */
export function parseJsonText(
  text: string,
  previous: McpDraftConnection,
): JsonParseResult {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (error) {
    return {
      ok: false,
      error: { kind: "syntax", line: lineOfError(error, text) },
    };
  }
  if (!isObject(parsed)) return { ok: false, error: { kind: "notObject" } };
  const before = {
    env: objectOf(previous.env),
    headers: objectOf(previous.headers),
  };
  for (const field of ["env", "headers"] as const) {
    const map = parsed[field];
    if (!isObject(map)) continue;
    for (const key of Object.keys(map)) {
      if (map[key] !== SECRET_MASK) continue;
      const original = before[field][key];
      if (original === undefined) {
        return { ok: false, error: { kind: "maskedUnknown", field, key } };
      }
      map[key] = original;
    }
  }
  return { ok: true, spec: normalizeSpec(parsed) };
}

// ─── Validation ──────────────────────────────────────────────────────────────
export type McpFieldError =
  | "nameRequired"
  | "nameSpaces"
  | "nameExists"
  | "commandRequired"
  | "urlRequired"
  | "urlScheme";

export interface McpDraftErrors {
  name?: McpFieldError;
  command?: McpFieldError;
  url?: McpFieldError;
}

export function validateDraft(
  name: string,
  conn: McpDraftConnection,
  options: { checkName: boolean; existingIds: readonly string[] },
): McpDraftErrors {
  const errors: McpDraftErrors = {};
  if (options.checkName) {
    const trimmed = name.trim();
    if (!trimmed) errors.name = "nameRequired";
    else if (/\s/.test(trimmed)) errors.name = "nameSpaces";
    else if (options.existingIds.includes(trimmed)) errors.name = "nameExists";
  }
  if (conn.transport === "stdio") {
    if (!conn.command.trim()) errors.command = "commandRequired";
  } else if (!conn.url.trim()) {
    errors.url = "urlRequired";
  } else if (!/^https?:\/\//i.test(conn.url.trim())) {
    errors.url = "urlScheme";
  }
  return errors;
}

export function uniqueId(base: string, existingIds: readonly string[]): string {
  const candidate = base.trim() || "mcp-server";
  if (!existingIds.includes(candidate)) return candidate;
  let index = 1;
  while (existingIds.includes(`${candidate}-${index}`)) index += 1;
  return `${candidate}-${index}`;
}

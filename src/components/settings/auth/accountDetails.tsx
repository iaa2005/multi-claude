import { Fragment, type ReactNode } from "react";

/**
 * Login date on the account's second line ("9月12日" (Sep 12); with the year if
 * not this year). authenticated_at is in seconds; omitted when 0 / missing.
 */
export function signedInDate(
  authenticatedAt: number | null | undefined,
  locale: string,
): string | null {
  if (!authenticatedAt || authenticatedAt <= 0) return null;
  const date = new Date(authenticatedAt * 1000);
  if (Number.isNaN(date.getTime())) return null;
  const sameYear = date.getFullYear() === new Date().getFullYear();
  try {
    return new Intl.DateTimeFormat(
      locale,
      sameYear
        ? { month: "short", day: "numeric" }
        : { year: "numeric", month: "short", day: "numeric" },
    ).format(date);
  } catch {
    return date.toLocaleDateString();
  }
}

/** Identifiers in copy (id_token) use a monospace font */
export function withMonoToken(text: string, token: string): ReactNode {
  const parts = text.split(token);
  if (parts.length === 1) return text;
  return parts.map((part, index) => (
    <Fragment key={index}>
      {index > 0 && <code className="font-mono text-caption">{token}</code>}
      {part}
    </Fragment>
  ));
}

import { createContext, useContext } from "react";
import { AGENT_READER_STYLES, type AgentReaderStyle } from "./agentStyles";

/**
 * Session-level info shared by the reader page row components. Passed down via
 * Context to avoid threading a long list of props through every row; the value
 * is useMemo'd in SessionReader and only updates when the session or search
 * term changes.
 */
export interface ReaderContextValue {
  providerId?: string;
  sourcePath?: string;
  /** Session project directory: paths are shown as relative paths */
  projectDir?: string;
  style: AgentReaderStyle;
  /** Assistant name (Claude Code / Codex …) */
  appName: string;
  /** Current highlight term: the find term when the find box is open, otherwise the list search term */
  searchQuery?: string;
  onCopy: (text: string, message: string) => void;
}

export const ReaderContext = createContext<ReaderContextValue>({
  style: AGENT_READER_STYLES.generic,
  appName: "",
  onCopy: () => undefined,
});

export const useReaderContext = () => useContext(ReaderContext);

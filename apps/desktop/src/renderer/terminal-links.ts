// Ctrl+click links in terminal output: web addresses and absolute
// `path:line[:column]` locations. A session terminal opens paths through the
// dock that shows it.
//
// A relative path is never linked: the shell integration reports no working
// folder (only its prompt / start / done markers), and the folder a tab opened
// in is not where a `cd` left its shell, so a relative hit could open another
// file of the same name.
import { sessionTerminalId } from './session-terminal-tabs';

export type TerminalLink =
  | { kind: 'url'; start: number; end: number; text: string; url: string }
  | { kind: 'path'; start: number; end: number; text: string; path: string; line: number; column?: number };

const URL_PATTERN = /\bhttps?:\/\/[^\s'"`<>()[\]{}]+/gi;
// A drive (C:\ or C:/), UNC (\\) or root (/) start, folders, a name with an
// extension, then :line and an optional :column. It never starts inside a
// larger token: `//host:443` and `user@host:22` name hosts, not files.
const PATH_PATTERN =
  /(?<![\w.@:/\\-])(?:[A-Za-z]:[\\/]|\\\\|\/)(?:[\w.@-]+[\\/])*[\w.@-]*\.[A-Za-z]\w*:(\d+)(?::(\d+))?/g;
const URL_TRAILING = /[.,;:!?]+$/;

/** The links in one line of terminal text, by string offsets (`end` exclusive). */
export function terminalLinksIn(text: string): TerminalLink[] {
  const links: TerminalLink[] = [];
  for (const match of text.matchAll(URL_PATTERN)) {
    const url = match[0].replace(URL_TRAILING, '');
    const start = match.index ?? 0;
    links.push({ kind: 'url', start, end: start + url.length, text: url, url });
  }
  const insideUrl = (at: number) => links.some((link) => at >= link.start && at < link.end);
  for (const match of text.matchAll(PATH_PATTERN)) {
    const start = match.index ?? 0;
    if (insideUrl(start)) continue;
    const line = Number(match[1]);
    if (!line) continue;
    const column = match[2] ? Number(match[2]) : 0;
    const path = match[0].slice(0, match[0].length - match[1].length - 1 - (match[2] ? match[2].length + 1 : 0));
    links.push({
      kind: 'path',
      start,
      end: start + match[0].length,
      text: match[0],
      path,
      line,
      ...(column ? { column } : {}),
    });
  }
  return links.sort((a, b) => a.start - b.start);
}

export interface TerminalPathRequest {
  /** Absolute. */
  path: string;
  line: number;
  column?: number;
}

type PathOpener = (request: TerminalPathRequest) => void;
const pathOpeners = new Map<string, PathOpener>();

/** The dock showing `sessionId`'s terminal opens the paths it links. */
export function registerTerminalPathOpener(sessionId: string, opener: PathOpener): () => void {
  pathOpeners.set(sessionId, opener);
  return () => {
    if (pathOpeners.get(sessionId) === opener) pathOpeners.delete(sessionId);
  };
}

/** The session a session terminal (`session-terminal:<id>[:n]`) belongs to, else ''. */
export function terminalSessionId(terminalId: string): string {
  const prefix = sessionTerminalId('');
  if (!terminalId.startsWith(prefix)) return '';
  const rest = terminalId.slice(prefix.length);
  const tab = /:\d+$/.exec(rest);
  return tab ? rest.slice(0, tab.index) : rest;
}

/** Opens a linked path at its line and column; false when no dock can. */
export function openTerminalPath(terminalId: string, request: TerminalPathRequest): boolean {
  const opener = pathOpeners.get(terminalSessionId(terminalId));
  if (!opener) return false;
  opener(request);
  return true;
}

export function terminalPathsOpenable(terminalId: string): boolean {
  return pathOpeners.has(terminalSessionId(terminalId));
}

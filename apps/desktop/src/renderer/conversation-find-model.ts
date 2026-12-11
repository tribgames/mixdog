// Find in a conversation: which rows of the loaded window hold the query, by what each row shows and what it holds
// folded in memory (a long paste's hidden lines, a folded tool round's calls).
import { historyPositionOf } from '../../../../packages/protocol-client/src/rows.ts';
import { foldCase, toolItemsFindText } from './conversation-find-hint';
import type { TranscriptItem } from './desktop-types';
import { readCachedStreamingMarkdownAst, syncMarkdownParser } from './markdown-worker-client';
import { extractPastedTextMarkers, sentPastedTexts, storedPastesVersion } from './transcript-attachments';
import { isVisibleTranscriptItem, SENT_PASTE_PREVIEW_LINES, userTranscriptDisplayText } from './transcript-row';
import type { TranscriptRowModel } from './transcript-rows';

/** A row that holds the query. `index` is the row's place in the rows it was found in, read at once and never kept. */
export interface FindMatch {
  readonly key: string;
  /** The stored record the row shows: the reader is opened there. None for a row at the live end not stored yet (the
   *  streaming reply, a prompt still sending): the reader is taken to the end. */
  readonly position: string | undefined;
  /** The query is only in what the row holds folded. */
  readonly folded: boolean;
  readonly index: number;
}

interface RowText {
  readonly shown: string;
  readonly folded: string;
}

/** What the rows are read with beyond themselves, as the transcript draws them. */
export interface FindSources {
  /** The stored session the rows are of ('' for a draft): its pastes read back after a restart. */
  readonly session: string;
  /** The item a live reply's row shows when it is not the row's own (the lane's streaming tail). */
  readonly live?: (id: unknown) => TranscriptItem | undefined;
}

const NO_TEXT: RowText = { shown: '', folded: '' };
/** Each row's text by what it was read from (a live reply's item, else the row), with the stored pastes read back by
 *  then: a paste read back since is read again. */
const rowTexts = new WeakMap<object, { text: RowText; pastes: number }>();

function userText(item: TranscriptItem, session: string): RowText {
  const pastes = sentPastedTexts(item, session);
  const { text, chips } = extractPastedTextMarkers(userTranscriptDisplayText(item));
  const shown = [text];
  const folded: string[] = [];
  for (const index of chips.keys()) {
    const pasted = pastes[index] ?? '';
    if (!pasted) continue;
    const lines = pasted.split('\n');
    shown.push(lines.slice(0, SENT_PASTE_PREVIEW_LINES).join('\n'));
    folded.push(lines.slice(SENT_PASTE_PREVIEW_LINES).join('\n'));
  }
  return { shown: foldCase(shown.join('\n')), folded: foldCase(folded.join('\n')) };
}

interface HastNode {
  type: string;
  value?: string;
  children?: HastNode[];
}

function collectText(node: HastNode, out: string[]): void {
  if (node.type === 'text') out.push(node.value ?? '');
  for (const child of node.children ?? []) collectText(child, out);
}

/** A reply as its row shows it: the text of the tree its markdown renders (the tree the row draws when it is held, else
 *  the resident parser's); null until that parser is loaded. */
function replyText(markdown: string): string | null {
  const root = readCachedStreamingMarkdownAst(markdown) ?? syncMarkdownParser()?.(markdown) ?? null;
  if (!root) return null;
  const out: string[] = [];
  collectText(root as HastNode, out);
  return out.join('');
}

/** What a row shows and holds folded, as the find bar reads it (the highlighter marks the same text in the rows mounted:
 *  conversation-find-highlight.ts). Null while a reply's text cannot be read yet. */
function rowText(row: TranscriptRowModel, sources: FindSources): RowText | null {
  const reply = row._tag === 'AssistantPart' ? ((row.live && sources.live?.(row.item.id)) || row.item) : null;
  const source = reply ?? row;
  const pastes = storedPastesVersion();
  const held = rowTexts.get(source);
  if (held && (row._tag !== 'UserMessage' || held.pastes === pastes)) return held.text;
  let text: RowText | null = NO_TEXT;
  if (row._tag === 'UserMessage' && row.item.kind === 'user' && isVisibleTranscriptItem(row.item)) {
    text = userText(row.item, sources.session);
  } else if (reply && reply.kind === 'assistant' && isVisibleTranscriptItem(reply)) {
    const shown = replyText(String(reply.text || ''));
    text = shown === null ? null : { shown: foldCase(shown), folded: '' };
  } else if (row._tag === 'ToolActivity') {
    text = { shown: '', folded: toolItemsFindText(row.items) };
  }
  if (text) rowTexts.set(source, { text, pastes });
  return text;
}

function rowPosition(row: TranscriptRowModel): string | undefined {
  const items = row._tag === 'ToolActivity' ? row.items : 'item' in row && row.item ? [row.item] : [];
  for (const item of items) {
    const position = historyPositionOf(item);
    if (position !== undefined) return position;
  }
  return undefined;
}

/** The rows that hold `query`, a literal matched whatever its case, in row order: one pass over the rows, each row's
 *  text read once and kept with the row. */
export function findMatches(
  rows: readonly TranscriptRowModel[],
  query: string,
  sources: FindSources = { session: '' }
): FindMatch[] {
  const needle = foldCase(query);
  if (!needle) return [];
  const matches: FindMatch[] = [];
  for (let index = 0; index < rows.length; index += 1) {
    const row = rows[index] as TranscriptRowModel;
    const text = rowText(row, sources);
    if (!text) continue;
    const shown = text.shown.includes(needle);
    if (!shown && !text.folded.includes(needle)) continue;
    matches.push({ key: String(row.key), position: rowPosition(row), folded: !shown, index });
  }
  return matches;
}

/** The match a step lands on: from the current one, wrapping at either end; with none current, the first at or below
 *  the reader's view going down and the last at or above it going up. */
export function stepMatch(
  matches: readonly FindMatch[],
  currentKey: string | null,
  step: 1 | -1,
  view: { from: number; to: number } | null
): FindMatch | null {
  const count = matches.length;
  if (count === 0) return null;
  const at = currentKey === null ? -1 : matches.findIndex((match) => match.key === currentKey);
  if (at >= 0) return matches[(at + step + count) % count] ?? null;
  if (step > 0) return matches.find((match) => match.index >= (view?.from ?? 0)) ?? matches[0] ?? null;
  const to = view?.to ?? Number.POSITIVE_INFINITY;
  for (let index = count - 1; index >= 0; index -= 1) {
    const match = matches[index] as FindMatch;
    if (match.index <= to) return match;
  }
  return matches[count - 1] ?? null;
}

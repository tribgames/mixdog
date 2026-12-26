// Find in a conversation: which rows of the loaded window hold the query, by what each row shows and what it holds
// folded in memory (a long paste's hidden lines, a folded tool round's calls).
import { historyPositionOf } from '../../../../packages/protocol-client/src/rows.ts';
import { isLegacyRoutineResult } from './agent-chat-place';
import { clearToolFindText, foldCase, toolItemsFindText } from './conversation-find-hint';
import type { TranscriptItem } from './desktop-types';
import { isMarkdownPage, type MarkdownPageItem, type MarkdownUnit, publishedPages } from './markdown-document';
import { renderedFallbackCode } from './MarkdownSourceFallback';
import { readCachedStreamingMarkdownAst, syncMarkdownParser } from './markdown-worker-client';
import { extractPastedTextMarkers, sentPastes, storedPasteRead } from './transcript-attachments';
import { isVisibleTranscriptItem, sentPastePreview, userTranscriptDisplayText } from './transcript-row';
import { groupSteps, isThought, type TranscriptRowModel } from './transcript-rows';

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
  /** The item a live reply's row, or a thought under way in its group, shows when it is not the row's own (the lane's
   *  streaming tail and thought). */
  readonly live?: (id: unknown) => TranscriptItem | undefined;
  /** What the open find has read; with it, the live replies are read as their rows rendered them. */
  readonly reading?: FindReading;
}

/** What one open find reads and keeps while it is open, all let go with the find: the settled text by row or reply,
 *  prompts with their pastes, live units' folded text and the last query's hits by live page. A live reply is
 *  read from the pages its own row published (publishedPages): the find keeps no document of its own, and a live row
 *  not mounted shows nothing to find. */
export class FindReading {
  prompts = new WeakMap<object, PromptText>();
  rowTexts = new WeakMap<object, RowText>();
  units = new WeakMap<MarkdownUnit, string>();
  hits = new WeakMap<MarkdownPageItem, { needle: string; hit: boolean }>();

  /** The pages the live row `key` last rendered; null when it is not mounted. */
  pages(key: string): MarkdownPageItem | null {
    return publishedPages(key);
  }

  /** Lets go of everything read. */
  clear(): void {
    this.prompts = new WeakMap();
    this.rowTexts = new WeakMap();
    clearToolFindText();
    this.units = new WeakMap();
    this.hits = new WeakMap();
  }
}

const NO_TEXT: RowText = { shown: '', folded: '' };

/** A prompt's text, and the stored pastes it names that were not read back when it was made: it is made again only
 *  when one of those arrives. */
interface PromptText {
  readonly text: RowText;
  readonly waiting: readonly string[];
}

function userText(item: TranscriptItem, session: string): PromptText {
  const pastes = sentPastes(item, session);
  const { text, chips } = extractPastedTextMarkers(userTranscriptDisplayText(item));
  const shown = [text];
  const folded: string[] = [];
  for (const index of chips.keys()) {
    const pasted = pastes[index]?.text ?? '';
    if (!pasted) continue;
    const { head, rest } = sentPastePreview(pasted);
    shown.push(head);
    folded.push(rest ?? '');
  }
  const waiting = pastes.filter((paste) => paste.text === undefined && paste.id).map((paste) => paste.id);
  return { text: { shown: foldCase(shown.join('\n')), folded: foldCase(folded.join('\n')) }, waiting };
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

/** The text a live reply's tree shows, without what it shows as written until a parse places it (markdown-document.ts's
 *  source runs): their markup is not yet what the reply renders. */
function collectRenderedText(
  node: HastNode & { tagName?: string; properties?: { className?: unknown } },
  out: string[]
) {
  if (node.type === 'text') out.push(node.value ?? '');
  const className = node.properties?.className;
  if (node.tagName === 'span' && Array.isArray(className) && className.includes('markdown-source')) return;
  for (const child of node.children ?? []) collectRenderedText(child, out);
}

/** What a live unit shows, folded: its tree's text; waiting for its parse, the code its fallback rendered (its prose
 *  shows as written, not yet rendered). Null while that fallback has not rendered. */
function unitText(unit: MarkdownUnit, reading: FindReading): string | null {
  let text = reading.units.get(unit);
  if (text !== undefined) return text;
  if (unit.node) {
    const out: string[] = [];
    collectRenderedText(unit.node as HastNode, out);
    text = foldCase(out.join(''));
  } else {
    const code = renderedFallbackCode(unit);
    if (!code) return null;
    text = foldCase(code.join('\n'));
  }
  reading.units.set(unit, text);
  return text;
}

/** Whether a live reply's page holds `needle`, unit by unit (the query holds no line break, so none spans the line
 *  breaks between top-level blocks); null when a unit's text cannot be read yet. The pages a delivery leaves as they
 *  were answer from what they answered before. */
function pageHolds(item: MarkdownPageItem, needle: string, reading: FindReading): boolean | null {
  const held = reading.hits.get(item);
  if (held?.needle === needle) return held.hit;
  let hit: boolean | null = false;
  if (!isMarkdownPage(item)) hit = unitText(item, reading)?.includes(needle) ?? null;
  else {
    for (const child of item.items) {
      const holds = pageHolds(child, needle, reading);
      if (holds) {
        hit = true;
        break;
      }
      if (holds === null) hit = null;
    }
  }
  if (hit !== null) reading.hits.set(item, { needle, hit });
  return hit;
}

function isReply(reply: TranscriptItem): boolean {
  return (
    (reply.kind === 'assistant' && isVisibleTranscriptItem(reply)) ||
    (reply.kind === 'notice' && reply.room?.kind === 'speech') ||
    isLegacyRoutineResult(reply)
  );
}

/** Whether the thought under way stands in the row: the rows hold it from its first words, and what they are read with
 *  has the rest. */
export const holdsLiveThought = (row: TranscriptRowModel): boolean => {
  const last = row._tag === 'ToolActivity' ? groupSteps(row).at(-1) : undefined;
  return last !== undefined && isThought(last) && last.streaming === true;
};

const isLiveRow = (row: TranscriptRowModel): boolean =>
  (row._tag === 'AssistantPart' && Boolean(row.live)) || holdsLiveThought(row);

/** What a row shows and holds folded, as the find bar reads it (the highlighter marks the same text in the rows mounted:
 *  conversation-find-highlight.ts). Null while a reply's text cannot be read yet. A prompt's text, its pastes in it, is
 *  kept only by the find reading it. */
function rowText(row: TranscriptRowModel, sources: FindSources): RowText | null {
  if (row._tag === 'UserMessage') {
    const prompts = sources.reading?.prompts;
    const held = prompts?.get(row);
    if (held && !held.waiting.some((id) => storedPasteRead(sources.session, id))) return held.text;
    if (row.item.kind !== 'user' || !isVisibleTranscriptItem(row.item)) return NO_TEXT;
    const made = userText(row.item, sources.session);
    prompts?.set(row, made);
    return made.text;
  }
  const reply = row._tag === 'AssistantPart' ? (row.live && sources.live?.(row.item.id)) || row.item : null;
  const source = reply ?? row;
  const held = sources.reading?.rowTexts.get(source);
  if (held) return held;
  let text: RowText | null = NO_TEXT;
  if (reply && isReply(reply)) {
    const shown = replyText(String(reply.text || ''));
    text = shown === null ? null : { shown: foldCase(shown), folded: '' };
  } else if (row._tag === 'ToolActivity') {
    text = { shown: '', folded: toolItemsFindText(groupSteps(row)) };
  }
  if (text) sources.reading?.rowTexts.set(source, text);
  return text;
}

/** Whether a live row holds `needle`: read from the pages its row rendered when the pass has a reading, else as a
 *  settled row is. */
function liveRowHolds(row: TranscriptRowModel, needle: string, sources: FindSources): boolean {
  if (row._tag === 'ToolActivity') {
    const steps = groupSteps(row).map((step) => (step.streaming === true && sources.live?.(step.id)) || step);
    return toolItemsFindText(steps).includes(needle);
  }
  if (!sources.reading || row._tag !== 'AssistantPart') return rowText(row, sources)?.shown.includes(needle) ?? false;
  const pages = sources.reading.pages(String(row.key));
  return pages !== null && pageHolds(pages, needle, sources.reading) === true;
}

function rowPosition(row: TranscriptRowModel): string | undefined {
  const items = row._tag === 'ToolActivity' ? groupSteps(row) : 'item' in row && row.item ? [row.item] : [];
  for (const item of items) {
    const position = historyPositionOf(item);
    if (position !== undefined) return position;
  }
  return undefined;
}

/** One search of the rows: its matches, and apart from them those of the settled rows and where the live rows stand,
 *  so that the next delivery to a live row searches that row alone. */
export interface FindPass {
  readonly matches: readonly FindMatch[];
  readonly settled: readonly FindMatch[];
  readonly live: readonly number[];
}

/** The rows that hold `query`, a literal matched whatever its case, in row order. `previous`: a pass of the same rows,
 *  query and settled sources, whose settled matches are kept; only the live rows are searched again. Without it, one
 *  pass over the rows, each settled row's text read once per open find. */
export function findPass(
  rows: readonly TranscriptRowModel[],
  query: string,
  sources: FindSources = { session: '' },
  previous: FindPass | null = null
): FindPass {
  const needle = foldCase(query);
  if (!needle) return { matches: [], settled: [], live: [] };
  let settled = previous?.settled;
  let live = previous?.live;
  if (!settled || !live) {
    const found: FindMatch[] = [];
    const at: number[] = [];
    for (let index = 0; index < rows.length; index += 1) {
      const row = rows[index] as TranscriptRowModel;
      if (isLiveRow(row)) {
        at.push(index);
        continue;
      }
      const text = rowText(row, sources);
      if (!text) continue;
      const shown = text.shown.includes(needle);
      if (!shown && !text.folded.includes(needle)) continue;
      found.push({ key: String(row.key), position: rowPosition(row), folded: !shown, index });
    }
    settled = found;
    live = at;
  }
  const liveMatches: FindMatch[] = [];
  for (const index of live) {
    const row = rows[index] as TranscriptRowModel;
    if (liveRowHolds(row, needle, sources)) {
      const folded = row._tag === 'ToolActivity';
      liveMatches.push({ key: String(row.key), position: rowPosition(row), folded, index });
    }
  }
  if (liveMatches.length === 0) return { matches: settled, settled, live };
  const matches: FindMatch[] = [];
  let next = 0;
  for (const match of settled) {
    while (next < liveMatches.length && (liveMatches[next] as FindMatch).index < match.index) {
      matches.push(liveMatches[next] as FindMatch);
      next += 1;
    }
    matches.push(match);
  }
  matches.push(...liveMatches.slice(next));
  return { matches, settled, live };
}

/** The rows that hold `query`, a literal matched whatever its case, in row order. */
export function findMatches(
  rows: readonly TranscriptRowModel[],
  query: string,
  sources: FindSources = { session: '' }
): FindMatch[] {
  return findPass(rows, query, sources).matches as FindMatch[];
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

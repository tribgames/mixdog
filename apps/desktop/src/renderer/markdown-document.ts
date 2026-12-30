import { type LiveParseBudget, pageParseBudget } from './live-parse-budget';
import type { MarkdownAstRoot } from './markdown-ast';
import {
  canSyncParseMarkdown,
  LatestMarkdownAstQueue,
  parseLiveMarkdownAst,
  parseStreamingMarkdownAst,
  readCachedStreamingMarkdownAst,
  SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
  syncMarkdownParser,
} from './markdown-worker-client';
import {
  createHealFenceScan,
  createStreamingMarkdownCache,
  healStreamingMarkdownTail,
  resolveStreamingMarkdownChunks,
} from './streaming-markdown';
import { LOCAL_IMAGE_TAG } from './markdown-plugins';
import { maskWindowsPaths, windowsPathEnd } from './markdown-windows-path';
import { noteStreamSyncParse, noteStreamWorkerParse } from './transcript-stream-metrics';

export type MarkdownAstChild = MarkdownAstRoot['children'][number];

/** Children of a page, at every level. */
export const PAGE_FANOUT = 32;
/** Levels of pages, the root's included: room for 32^4 units, more than a
 *  reply holds (units past that join the last page). */
export const PAGE_LEVELS = 4;

/** One top-level child of a reply's parse, as the reply shows it. */
export interface MarkdownUnit {
  /** Its role and where it starts in the reply; a child without a place in
   *  the text (one a plugin made) is keyed after the last one that has one. */
  readonly key: string;
  /** Role-independent source-position key so waiting text and its replacement
   *  AST share one mounted React unit container. */
  readonly slotKey?: string;
  /** null: the parse of `text` is still to land. */
  readonly node: MarkdownAstChild | null;
  /** Where the offsets in `node` count from in the reply. */
  readonly base: number;
  /** The reply's text it shows: [from, end). */
  readonly from: number;
  readonly end: number;
  /** Stays in the DOM while the reply grows: the open block and the unit
   *  right before it. */
  readonly held: boolean;
  /** Without a node: the text waiting for its parse, and whether a parse is
   *  awaited at all. */
  readonly text?: string;
  readonly pending?: boolean;
}

/** Up to PAGE_FANOUT pages or, at the last level, units. */
export interface MarkdownPage {
  readonly key: string;
  readonly items: readonly MarkdownPageItem[];
}

export type MarkdownPageItem = MarkdownPage | MarkdownUnit;

export const isMarkdownPage = (item: MarkdownPageItem): item is MarkdownPage => 'items' in item;

const EMPTY_ROOT: MarkdownPage = { key: 'root', items: [] };

/** `root` with positions [at, at + units.length) holding `units`. Only the
 *  pages on their paths are new; the rest are `root`'s. */
function writeUnits(root: MarkdownPage, at: number, units: readonly MarkdownUnit[]): MarkdownPage {
  if (units.length === 0) return root;
  const to = at + units.length;
  const last = PAGE_FANOUT - 1;
  const write = (page: MarkdownPage | undefined, key: string, level: number, start: number, end: number) => {
    const items = page ? page.items.slice() : [];
    const from = Math.max(at, start);
    const until = Math.min(to, end);
    if (level === 1) {
      for (let position = from; position < until; position += 1) items[position - start] = units[position - at];
    } else {
      const span = PAGE_FANOUT ** (level - 1);
      const first = Math.min(last, Math.floor((from - start) / span));
      const final = Math.min(last, Math.floor((until - 1 - start) / span));
      for (let index = first; index <= final; index += 1) {
        const childStart = start + index * span;
        // The last page of a level takes what lies past the levels' room.
        const childEnd = index === last ? end : childStart + span;
        const child = items[index] as MarkdownPage | undefined;
        items[index] = write(child, child?.key ?? String(index), level - 1, childStart, childEnd);
      }
    }
    return { key, items } satisfies MarkdownPage;
  };
  return write(root, root.key, PAGE_LEVELS, 0, Number.POSITIVE_INFINITY);
}

/** `units`, in order, filling pages. */
export function markdownPagesOf(units: readonly MarkdownUnit[]): MarkdownPage {
  return writeUnits(EMPTY_ROOT, 0, units);
}

const roleOf = (node: MarkdownAstChild) => (node.type === 'element' ? String(node.tagName) : node.type);

/** The units of `root`, parsed from the reply's text [from, end), its
 *  offsets counting from `base`. */
export function unitsOf(root: MarkdownAstRoot, base: number, from: number, end: number): MarkdownUnit[] {
  const children = root.children;
  // Where the next child with a place in the text starts, from each child on.
  const next: number[] = new Array(children.length + 1);
  next[children.length] = end;
  for (let index = children.length - 1; index >= 0; index -= 1) {
    const offset = children[index].offset;
    next[index] = offset === undefined ? next[index + 1] : base + offset;
  }
  const units: MarkdownUnit[] = [];
  let anchor = `^${from}`;
  let slotAnchor = `@${from}`;
  let seen = new Map<string, number>();
  let seenSlot = 0;
  const usedSlots = new Map<string, number>();
  let start = from;
  children.forEach((node, index) => {
    const role = roleOf(node);
    let key: string;
    let slotKey: string;
    if (node.offset === undefined) {
      const occurrence = seen.get(role) ?? 0;
      seen.set(role, occurrence + 1);
      key = `${anchor}+${role}#${occurrence}`;
      slotKey = `${slotAnchor}+#${seenSlot}`;
      seenSlot += 1;
    } else {
      const pos = base + node.offset;
      anchor = `${role}@${pos}`;
      key = anchor;
      seen = new Map();
      const posKey = `@${pos}`;
      const posOcc = usedSlots.get(posKey) ?? 0;
      usedSlots.set(posKey, posOcc + 1);
      slotAnchor = posOcc === 0 ? posKey : `${posKey}#${posOcc}`;
      slotKey = slotAnchor;
      seenSlot = 0;
    }
    const stop = Math.max(start, next[index + 1]);
    units.push({ key, slotKey, node, base, from: start, end: stop, held: false });
    start = stop;
  });
  return units;
}

/** Offset within `text` where remark-parse starts the first block: blank lines
 *  are skipped, 0–3 spaces are stripped, and 4+ spaces or a tab start an
 *  indented code block at the beginning of that line. */
function waitingBlockOffset(text: string): number {
  let lineStart = 0;
  let i = 0;
  while (i < text.length) {
    const ch = text.charCodeAt(i);
    if (ch === 32 || ch === 9) {
      i += 1;
      continue;
    }
    if (ch === 10) {
      i += 1;
      lineStart = i;
      continue;
    }
    if (ch === 13) {
      i += text.charCodeAt(i + 1) === 10 ? 2 : 1;
      lineStart = i;
      continue;
    }
    let col = 0;
    for (let j = lineStart; j < i; j += 1) {
      col = text.charCodeAt(j) === 9 ? col + (4 - (col % 4)) : col + 1;
      if (col >= 4) return lineStart;
    }
    return i;
  }
  return 0;
}

function waitingUnit(from: number, text: string, pending: boolean, slotKey?: string): MarkdownUnit {
  const slotOffset = from + waitingBlockOffset(text);
  return {
    key: `wait@${from}`,
    slotKey: slotKey ?? `@${slotOffset}`,
    node: null,
    base: from,
    from,
    end: from + text.length,
    held: false,
    text,
    pending,
  };
}

const PROSE = new Set(['p', 'li', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'td', 'th']);
/** The elements a block's last line of text sits in, prose included: text running on after that line joins the
 *  innermost. */
const LINE_CONTAINERS = new Set([...PROSE, 'ul', 'ol', 'blockquote', 'pre', 'table', 'thead', 'tbody', 'tr']);
/** Containers whose every child starts on a line of its own that carries the container's markers: the lines from where
 *  their last child starts parse alone as the container holding that child and those after it. */
const LINE_WRAPPERS = new Set(['ul', 'ol', 'blockquote']);

const isBlankText = (node: MarkdownAstChild | undefined) => node?.type === 'text' && !String(node.value ?? '').trim();

/** One element on the path to a block's last line, and where it sits among its parent's children. */
interface LineLink {
  readonly node: MarkdownAstChild;
  readonly at: number;
}

/** Whether a path to a block's last line goes on from `parent` into its last child `tag`. Code is a container only as
 *  a code block's: inline code ends a line of prose. */
const LINE_STEP = (tag: string, parent: string) => LINE_CONTAINERS.has(tag) || (tag === 'code' && parent === 'pre');
/** Inline elements a line of prose can end inside. */
const INLINE_STEP = (tag: string) => ['strong', 'em', 'del', 'a', 'code'].includes(tag);

/** The elements from `node` down its last children while `step` goes on into them. */
function lastPathOf(node: MarkdownAstChild, step: (tag: string, parent: string) => boolean): LineLink[] {
  const path: LineLink[] = [{ node, at: -1 }];
  for (let current = node; ; ) {
    const children = current.children ?? [];
    let at = children.length - 1;
    // A row's cells without a place fill it up to its table's head: its text ends in the cell before them.
    while (
      at > 0 &&
      (isBlankText(children[at]) || (children[at].tagName === 'td' && children[at].offset === undefined))
    )
      at -= 1;
    const last = children[at];
    if (last?.type !== 'element' || !step(String(last.tagName), String(current.tagName))) return path;
    path.push({ node: last, at });
    current = last;
  }
}

/** What a parse ends in that its text does not close yet, healing having closed it: an inline code span, a link or
 *  emphasis (`mark`). */
interface OpenAtCover {
  readonly code: boolean;
  readonly link: boolean;
  readonly mark: boolean;
}

/** What `ahead`, the closers healing added where a parse's text ends, closes there. */
const openBefore = (ahead: string): OpenAtCover => ({
  code: ahead.startsWith('`'),
  // A link healing closed ends `]()`, or only `)` once the text reached its destination.
  link: /^`*[*_~]*\]*\(?\)/.test(ahead),
  mark: /^[*_~]/.test(ahead),
});

/** `inner`, prose whose parse, of `text` (the block's, at `start` in the reply) up to `covered`, ends in what `open`
 *  names, parsed again (by `parse`) from the outermost opener still open there to the end of that line; its offsets
 *  count from `base`. When that parse cannot be had or does not give the same span or link there, the text from the
 *  opener on shows as written: none of it hides inside a span or link healing closed. So do the lines after it (see
 *  runOn). Emphasis that parse does not open there was none. Null when no opener is found. */
function resumedOpen(
  inner: MarkdownAstChild,
  base: number,
  start: number,
  text: string,
  covered: number,
  open: OpenAtCover,
  parse: (source: string, at: number) => MarkdownAstRoot | null
): MarkdownAstChild | null {
  const path = lastPathOf(inner, INLINE_STEP);
  const span =
    (open.link && path.some((link) => link.node.tagName === 'a')) ||
    (open.code && path[path.length - 1].node.tagName === 'code');
  // Whatever holds what is open is open too.
  const opener = path[1]?.node;
  if ((!span && !open.mark) || opener?.offset === undefined) return null;
  const from = base + opener.offset - start;
  if (from < 0) return null;
  const before = (inner.children ?? []).slice(0, path[1].at);
  let lineEnd = text.indexOf('\n', Math.max(from, covered));
  if (lineEnd < 0) lineEnd = text.length;
  const after = text.slice(lineEnd).trim() ? [sourceRun(text.slice(lineEnd), start + lineEnd - base)] : [];
  // The space lets any emphasis open after the letter.
  const at = start + from - 2;
  const paragraph = soleElement(parse(`x ${text.slice(from, lineEnd)}`, at));
  const [lead, first, ...others] = paragraph?.tagName === 'p' ? (paragraph.children ?? []) : [];
  const prose = lead?.type === 'text' && String(lead.value).startsWith('x ');
  const kept = prose ? withoutFirst(lead, 2) : null;
  const added =
    prose && (!span || (!kept && first?.tagName === opener.tagName))
      ? [kept, first, ...others].filter((part) => part != null).map((part) => shifted(part, at - base))
      : [sourceRun(text.slice(from, lineEnd), opener.offset)];
  return { ...inner, children: [...before, ...added, ...after] };
}

/** The text `node` shows. */
function textOf(node: MarkdownAstChild): string {
  if (node.type === 'text') return String(node.value ?? '');
  return (node.children ?? []).map(textOf).join('');
}

/** A read, off its block's text, of the lines a fenced code block shows as the parser shows them: its lines after the
 *  opening one up to its closing fence or the end, each without up to the opening fence's indentation, a last line that
 *  may still become the closing fence left out (as healing leaves it out), joined by line breaks. A read goes on from
 *  where it stopped while the reply's text only grows, so the work goes with the text added: a last line that can no
 *  longer close the fence is read on as it grows, however long it gets. */
export interface FenceRead {
  /** The code element a parse shows, and its text: the lines read go on from it. */
  readonly base: MarkdownAstChild;
  readonly shown: string;
  /** Where in the reply the opening fence starts, its character, length and indentation. */
  readonly fence: number;
  readonly marker: string;
  readonly size: number;
  readonly indent: number;
  /** Where in the reply the first line not wholly read starts (-1: the opening line is not complete yet), how far the
   *  search for its end got, and how far into it the read took it (-1: none of it; it may still become the closing
   *  fence). */
  readonly line: number;
  readonly scanned: number;
  readonly taken: number;
  /** How many lines were wholly read, how long all that was read is joined, and what of it `shown` does not hold (in
   *  `kept`, pieces of about FENCE_PIECE characters that stay as they are, then `added`): as far as `shown` goes, it
   *  agrees with it unless `failed`. */
  readonly lines: number;
  readonly length: number;
  readonly kept: readonly MarkdownAstChild[];
  readonly added: string;
  readonly closed: boolean;
  readonly failed: boolean;
  /** The code element last made of the read, and the length it shows. */
  readonly code: MarkdownAstChild | null;
  readonly showing: number;
}

/** The reads one live reply's text gave while it only grew, by code element: a parse's (its last read) or one made of a
 *  read. */
type FenceReads = WeakMap<MarkdownAstChild, FenceRead>;

const SPACE = 32;
const TAB = 9;
const CARRIAGE_RETURN = 13;

/** A read of the code block whose code element is `base` and whose fence starts at `fence` in the reply, nothing after
 *  the fence read yet; null when no fence opens there on a line of its own in `text` (at `start` in the reply). */
function fenceRead(base: MarkdownAstChild, fence: number, start: number, text: string): FenceRead | null {
  const at = fence - start;
  if (at < 0) return null;
  const lineStart = lineStartIn(text, at);
  const opening = /`{3,}|~{3,}/y;
  opening.lastIndex = at;
  const run = opening.exec(text)?.[0];
  const indent = at - lineStart;
  if (!run || indent > 3 || text.slice(lineStart, at).trim()) return null;
  return {
    base,
    shown: textOf(base),
    fence,
    marker: run[0],
    size: run.length,
    indent,
    line: -1,
    scanned: fence,
    taken: -1,
    lines: 0,
    length: 0,
    kept: [],
    added: '',
    closed: false,
    failed: false,
    code: null,
    showing: -1,
  };
}

/** Whether the line of `text` in [from, to) is a closing fence of `read`'s block or, `partial`, could still become one. */
function closes(read: FenceRead, text: string, from: number, to: number, partial: boolean): boolean {
  const marker = read.marker.charCodeAt(0);
  let at = from;
  while (at < from + 3 && at < to && text.charCodeAt(at) === SPACE) at += 1;
  let end = at;
  while (end < to && text.charCodeAt(end) === marker) end += 1;
  const run = end - at;
  while (end < to && (text.charCodeAt(end) === SPACE || text.charCodeAt(end) === TAB)) end += 1;
  return end === to && (partial || run >= read.size);
}

/** Where the line of `text` at `from` starts once up to the opening fence's indentation is left out. */
function unindentedFrom(read: FenceRead, text: string, from: number, to: number): number {
  let at = from;
  while (at < from + read.indent && at < to && text.charCodeAt(at) === SPACE) at += 1;
  return at;
}

/** How long a piece of the lines a code block's parse has not reached grows before it is kept as it is: a view that
 *  compares a rendering with the one before goes on from the last piece it already showed. */
const FENCE_PIECE = 2048;

/** `read` gone on through `text`, the block's text at `start` in the reply, which holds all `read` read: the lines
 *  completed since, and as much of the last line as can no longer close the fence (a carriage return ending the text
 *  waits: a line break after it leaves it out). */
function readOn(read: FenceRead, start: number, text: string): FenceRead {
  let { line, scanned, taken, lines, length, kept, added, closed, failed } = read;
  if (line < 0) {
    const opened = text.indexOf('\n', scanned - start);
    if (opened < 0) return { ...read, scanned: start + text.length };
    line = start + opened + 1;
    scanned = line;
  }
  // `piece` joins what was read: what `shown` holds of it is compared, the rest added.
  const take = (piece: string) => {
    const owed = Math.min(piece.length, Math.max(0, read.shown.length - length));
    if (owed > 0 && piece.slice(0, owed) !== read.shown.slice(length, length + owed)) failed = true;
    if (owed < piece.length) added += owed > 0 ? piece.slice(owed) : piece;
    if (added.length >= FENCE_PIECE) {
      kept = [...kept, { type: 'text', value: added }];
      added = '';
    }
    length += piece.length;
  };
  const lineText = (from: number, to: number) => {
    const sep = lines > 0 ? '\n' : '';
    const head = unindentedFrom(read, text, from, to);
    return `${sep}${text.slice(head, to)}`;
  };
  while (!closed && !failed) {
    const lineEnd = text.indexOf('\n', scanned - start);
    if (lineEnd < 0) break;
    const from = line - start;
    const to = lineEnd > from && text.charCodeAt(lineEnd - 1) === CARRIAGE_RETURN ? lineEnd - 1 : lineEnd;
    if (taken >= 0) take(text.slice(taken - start, Math.max(taken - start, to)));
    else if (closes(read, text, from, to, false)) closed = true;
    else take(lineText(from, to));
    if (!closed) lines += 1;
    line = start + lineEnd + 1;
    scanned = line;
    taken = -1;
  }
  if (!closed && !failed) {
    const from = line - start;
    const to =
      text.length > from && text.charCodeAt(text.length - 1) === CARRIAGE_RETURN ? text.length - 1 : text.length;
    if (taken >= 0) {
      if (to > taken - start) take(text.slice(taken - start, to));
      taken = Math.max(taken, start + to);
    } else if (to > from && !closes(read, text, from, to, true)) {
      take(lineText(from, to));
      taken = start + to;
    }
    scanned = start + text.length;
  }
  return { ...read, line, scanned, taken, lines, length, kept, added, closed, failed };
}

const NO_CODE_ELEMENT: MarkdownAstChild = { type: 'element', tagName: 'code', properties: {}, children: [] };

/** A read of the fenced code block whose opening fence starts at `fence` in `text`, with no parse to go on from (the
 *  source fallback's); null when no fence opens there on a line of its own. */
export function codeBlockRead(text: string, fence: number): FenceRead | null {
  return fenceRead(NO_CODE_ELEMENT, fence, 0, text);
}

/** `read` gone on through `text`, which holds all it read: the work goes with the text added. */
export function readCodeOn(read: FenceRead, text: string): FenceRead {
  return readOn(read, 0, text);
}

/** The lines `read` read, in pieces: while the text grows, all but the last stay as they are. */
export function readPieces(read: FenceRead): string[] {
  return [...read.kept.map((piece) => String(piece.value ?? '')), read.added];
}

/** Code lines a parse has not reached, in an element of their own: finding the block's last line (lastPathOf) reads
 *  none of their text. */
const codeRun = (kept: readonly MarkdownAstChild[], value: string): MarkdownAstChild => ({
  type: 'element',
  tagName: 'span',
  properties: {},
  children: value ? [...kept, { type: 'text', value }] : kept.slice(),
});

/** `path`'s code block (its code or pre element at `level`, offsets counting from `base`) showing all the lines the
 *  block's `text` (at `start` in the reply) gives it, after the ones it shows; null when they cannot be read off that
 *  text or do not continue what it shows. `reads` holds where reading that code element stopped: a call reads the text
 *  added since. */
function grownCode(
  path: readonly LineLink[],
  level: number,
  base: number,
  start: number,
  text: string,
  reads: FenceReads
): MarkdownAstChild | null {
  const inner = path[level].node;
  const pre = inner.tagName === 'pre' ? inner : path[level - 1]?.node;
  if (pre?.tagName !== 'pre' || pre.offset === undefined) return null;
  const fence = base + pre.offset;
  const known = reads.get(inner);
  // A read goes on only through text holding all it read.
  const going = known && known.fence === fence && start <= fence && start + text.length >= known.scanned;
  const from = going ? known : fenceRead(known?.base ?? inner, fence, start, text);
  if (!from) return null;
  const read = readOn(from, start, text);
  if (read.failed || read.length < read.shown.length) {
    reads.set(inner, read);
    return null;
  }
  let code = read.base;
  if (read.length === read.showing && read.code) code = read.code;
  else if (read.length > read.shown.length) {
    code = { ...read.base, children: [...(read.base.children ?? []), codeRun(read.kept, read.added)] };
  }
  const next = { ...read, code, showing: read.length };
  reads.set(read.base, next);
  reads.set(code, next);
  return code === inner ? path[0].node : replacedOnPath(path, level, code);
}

/** Whether the code element `is` was made of a read of the code block `was` shows (its parse's code element, or one made
 *  of an earlier read): it shows all `was` shows. */
function grownOn(reads: FenceReads, was: MarkdownAstChild, is: MarkdownAstChild): boolean {
  const next = reads.get(is);
  if (next?.code !== is || next.base === is) return false;
  if (was === next.base) return true;
  const prev = reads.get(was);
  return prev?.code === was && prev.base === next.base && prev.scanned <= next.scanned;
}

/** A part of the reply's text, [from, to). */
type Range = readonly [number, number];

/** What part of a rendering shows, as I2 compares it: where in the reply its characters outside code blocks sit (white
 *  space with them: whether Markdown keeps that is not compared), each code block, by where it starts, and its
 *  pictures, rules and task boxes, by kind and where they (or the element they sit in) start. `formats`:
 *  each element but a paragraph, by its tag and where it starts, with where its text sits and the character it starts
 *  on. `written`: the characters shown as written, apart from `prose`: no parse placed them, so the elements they
 *  stand in are not theirs. */
interface Shown {
  readonly prose: Range[];
  readonly written: Range[];
  readonly formats: Map<string, Range[]>;
  readonly code: Map<number, MarkdownAstChild>;
  readonly objects: Map<string, number>;
}

const OBJECTS = new Set(['img', 'hr', 'input', LOCAL_IMAGE_TAG]);

const showsNothing = (): Shown => ({
  prose: [],
  written: [],
  formats: new Map(),
  code: new Map(),
  objects: new Map(),
});

function addFormat(into: Shown, format: string, range: Range): void {
  const ranges = into.formats.get(format);
  if (ranges) ranges.push(range);
  else into.formats.set(format, [range]);
}

/** `within`, the formats `node` sits in (at `place`), and `node` itself when a reader sees it as one. */
const formatsIn = (
  within: readonly string[],
  node: MarkdownAstChild,
  base: number,
  place: number
): readonly string[] =>
  node.tagName === 'p' || node.tagName === 'span'
    ? within
    : [...within, `${node.tagName}${node.offset === undefined ? `>${place}` : `@${base + node.offset}`}`];

/** Adds what `node` shows to `into`: its offsets count from `base`, `place` is where the element it sits in starts, and
 *  `within` the formats it sits in (null: it shows as written). Text no parse placed (a plugin's) is not compared, nor a
 *  code block without a place. */
function collect(
  into: Shown,
  node: MarkdownAstChild,
  base: number,
  place: number,
  within: readonly string[] | null = []
): void {
  const show = (range: Range) => {
    if (!within) {
      into.written.push(range);
      return;
    }
    into.prose.push(range);
    for (const format of within) addFormat(into, format, range);
  };
  if (node.type === 'text') {
    if (node.offset === undefined) return;
    const length = String(node.value ?? '').length;
    const jumps = node.jumps ?? [];
    let index = 0;
    let at = base + node.offset;
    for (let jump = 0; index < length; jump += 2) {
      const until = jump < jumps.length ? jumps[jump] : length;
      if (until > index) show([at, at + until - index]);
      if (jump >= jumps.length) break;
      index = until;
      at = base + jumps[jump + 1];
    }
    return;
  }
  const own = node.offset === undefined ? place : base + node.offset;
  if (OBJECTS.has(String(node.tagName))) {
    const key = `${node.tagName}@${own}`;
    into.objects.set(key, (into.objects.get(key) ?? 0) + 1);
    return;
  }
  if (node.tagName === 'pre') {
    if (node.offset !== undefined) into.code.set(own, node);
    return;
  }
  const inner = within && !isSourceRun(node) ? formatsIn(within, node, base, place) : null;
  if (inner && inner !== within && node.offset !== undefined) {
    addFormat(into, inner[inner.length - 1], [own, own + 1]);
  }
  for (const child of node.children ?? []) collect(into, child, base, own, inner);
}

/** Whether `node` shows any text. */
function showsText(node: MarkdownAstChild): boolean {
  if (node.type === 'text') return String(node.value ?? '').length > 0;
  return (node.children ?? []).some(showsText);
}

/** A code block's code element, and its pieces (that element's children, or the pre's own). */
const codeOf = (pre: MarkdownAstChild) => (pre.children ?? []).find((child) => child.tagName === 'code');
const codePieces = (pre: MarkdownAstChild) => codeOf(pre)?.children ?? pre.children ?? [];

/** What `before` and `after`, two renderings of a block, show apart from what they share. A node both hold at the same
 *  place shows the same in both and is passed over, so the work goes with what changed; a code block both show is
 *  compared from its first changed piece on (not at all when `after`'s grew from a read going on from `before`'s:
 *  grownOn), and `codeKept` turns false when `after` does not show all `before` showed of it there. */
function changed(before: readonly MarkdownUnit[], after: readonly MarkdownUnit[], reads: FenceReads) {
  const gone = showsNothing();
  const come = showsNothing();
  let codeKept = true;
  const pair = (
    was: MarkdownAstChild,
    is: MarkdownAstChild,
    base: number,
    place: number,
    within: readonly string[] = []
  ): void => {
    if (was === is) return;
    const same = was.type === is.type && was.tagName === is.tagName && was.offset === is.offset;
    if (same && was.type === 'text' && was.value === is.value && String(was.jumps) === String(is.jumps)) return;
    const written = isSourceRun(was) || isSourceRun(is);
    if (!same || written || was.type !== 'element' || OBJECTS.has(String(was.tagName))) {
      if (same && !written && was.type === 'element') return;
      collect(gone, was, base, place, within);
      collect(come, is, base, place, within);
      return;
    }
    const own = was.offset === undefined ? place : base + was.offset;
    if (was.tagName === 'pre') {
      if (was.offset === undefined || grownOn(reads, codeOf(was) ?? was, codeOf(is) ?? is)) return;
      const pieces = codePieces(was);
      const next = codePieces(is);
      let first = 0;
      while (first < pieces.length && pieces[first] === next[first]) first += 1;
      const shown = pieces.slice(first).map(textOf).join('');
      if (!next.slice(first).map(textOf).join('').startsWith(shown)) codeKept = false;
      return;
    }
    const children = was.children ?? [];
    const nextChildren = is.children ?? [];
    const inner = formatsIn(within, is, base, place);
    for (let index = 0; index < Math.max(children.length, nextChildren.length); index += 1) {
      if (index >= nextChildren.length) collect(gone, children[index], base, own, inner);
      else if (index >= children.length) collect(come, nextChildren[index], base, own, inner);
      else pair(children[index], nextChildren[index], base, own, inner);
    }
  };
  for (let index = 0; index < Math.max(before.length, after.length); index += 1) {
    const was = before[index];
    const is = after[index];
    if (was?.node && is?.node && was.base === is.base) pair(was.node, is.node, was.base, was.from);
    else {
      if (was) collectUnit(gone, was);
      if (is) collectUnit(come, is);
    }
  }
  return { gone, come, codeKept };
}

/** Adds what `unit` shows to `into`: text waiting for its parse shows where it stands. */
function collectUnit(into: Shown, unit: MarkdownUnit): void {
  if (unit.node) collect(into, unit.node, unit.base, unit.from);
  else into.written.push([unit.from, unit.from + (unit.text ?? '').length]);
}

/** `ranges` in order, those that touch or overlap joined. */
function merged(ranges: Range[]): Range[] {
  const sorted = ranges.slice().sort((a, b) => a[0] - b[0]);
  const out: [number, number][] = [];
  for (const [from, to] of sorted) {
    const last = out[out.length - 1];
    if (last && from <= last[1]) last[1] = Math.max(last[1], to);
    else out.push([from, to]);
  }
  return out;
}

/** Whether some part of `ranges` outside `cover`, each merged, `counts`. */
function uncovered(
  ranges: readonly Range[],
  cover: readonly Range[],
  counts: (from: number, to: number) => boolean
): boolean {
  let next = 0;
  for (const [from, to] of ranges) {
    for (let at = from; at < to; ) {
      while (next < cover.length && cover[next][1] <= at) next += 1;
      const until = Math.min(to, cover[next]?.[0] ?? to);
      if (counts(at, until)) return true;
      at = Math.max(until, Math.min(to, cover[next]?.[1] ?? to));
    }
  }
  return false;
}

/** I2, the one rule for replacing what shows of a block with another rendering of it. `after` replaces `before` only
 *  if it shows again every character `before` showed (outside code at its place in the reply, in a code block as the
 *  start of that block's text), and every picture, rule and task box. Characters may leave the screen only where
 *  `whole` lies: the part of the block's text, at `textStart` in the reply, that a parse of the block's own text as it
 *  is now, read as one piece from the block's start, agrees with; what that parse does not show there is syntax of the
 *  reply's own Markdown (or white space it lays out). A parse of a piece of the block, or of older text, never stands
 *  for that: what it leaves out may be the reply's text. `reads`: the reply's code block reads (grownOn). `extra`: more
 *  of the reply's text that showed, apart from `before`'s rows. White space may go anywhere. Without
 *  `whole`, what `before` showed formatted shows with the same formats in `after`: only a parse of the block's own text
 *  can say it is not, but for emphasis healing closed (`open`: marksOpenIn): it was a guess, and goes when `after`'s
 *  parses place its text as prose. What `before` showed as written no parse had placed: `after`, whose parses read the text up to
 *  `read`, may leave out there what those parses do. */
function keeps(
  before: readonly MarkdownUnit[],
  after: readonly MarkdownUnit[],
  whole: Range | null,
  text: string,
  textStart: number,
  reads: FenceReads,
  extra: readonly Range[] = [],
  read: ReadUpTo | null = null,
  open: ReadonlySet<string> = NO_FORMATS
): boolean {
  const { gone, come, codeKept } = changed(before, after, reads);
  if (!codeKept) return false;
  for (const [at, pre] of gone.code) {
    if (!showsText(pre)) continue;
    const next = come.code.get(at);
    if (!next || !textOf(next).startsWith(textOf(pre))) return false;
  }
  for (const [key, count] of gone.objects) if ((come.objects.get(key) ?? 0) < count) return false;
  const placed = (at: number, until: number) =>
    at < until && Boolean(text.slice(Math.max(0, at - textStart), until - textStart).trim());
  if (!whole) {
    for (const [format, ranges] of gone.formats) {
      const still = come.formats.get(format) ?? [];
      const guess = open.has(format);
      // The first is its opener.
      const shown = guess ? ranges.slice(1) : ranges;
      if (uncovered(merged(shown), merged(guess ? [...still, ...come.prose] : still), placed)) return false;
    }
  }
  const textEnd = textStart + text.length;
  const stays = (from: number, to: number) =>
    from < to && (from < textStart || to > textEnd || Boolean(text.slice(from - textStart, to - textStart).trim()));
  const showing = [...come.prose, ...come.written];
  const owed = (from: number, to: number) =>
    whole ? stays(from, Math.min(to, whole[0])) || stays(Math.max(from, whole[1]), to) : stays(from, to);
  if (uncovered(merged([...gone.prose, ...extra]), merged(showing), owed)) return false;
  // The lines a code block goes on with after its parse show in it.
  for (const [at, pre] of come.code) {
    const lines = reads.get(codeOf(pre) ?? pre);
    if (lines) showing.push([at, lines.scanned]);
  }
  const owedWritten = (from: number, to: number) => {
    if (whole || !read) return owed(from, to);
    const last = text.slice(Math.max(from, read.lines) - textStart, Math.min(to, read.end) - textStart);
    return /[\p{L}\p{N}[\]()]/u.test(last) || stays(Math.max(from, read.end), to);
  };
  if (uncovered(merged(gone.written), merged(showing), owedWritten)) return false;
  return true;
}

const NO_FORMATS: ReadonlySet<string> = new Set();

/** The emphasis `rows` end in, as formatsIn names it, that healing closed with some of `ahead`. */
function marksOpenIn(rows: readonly MarkdownUnit[], ahead: string): ReadonlySet<string> {
  const last = rows[rows.length - 1];
  if (!last?.node || !/[*_~]/.test(ahead)) return NO_FORMATS;
  const lines = lastPathOf(last.node, LINE_STEP);
  const inline = lastPathOf(lines[lines.length - 1].node, INLINE_STEP).slice(1);
  return new Set(
    inline
      .filter(({ node }) => ['strong', 'em', 'del'].includes(String(node.tagName)) && node.offset !== undefined)
      .map(({ node }) => `${node.tagName}@${last.base + (node.offset ?? 0)}`)
  );
}

/** Where in the reply `rows` and `extra` show text outside code blocks from `from` on. */
function shownFrom(rows: readonly MarkdownUnit[], extra: readonly Range[], from: number): Range[] {
  const shown = showsNothing();
  for (const unit of rows) collectUnit(shown, unit);
  return merged([...shown.prose, ...shown.written, ...extra])
    .filter(([, to]) => to > from)
    .map(([start, to]) => [Math.max(start, from), to] as const);
}

/** How long `a` and `b` agree from their start, known to agree up to `from`. */
function sharedLength(a: string, b: string, from = 0): number {
  let at = from;
  while (at < a.length && at < b.length && a[at] === b[at]) at += 1;
  return at;
}

/** Text at `offset` no parse has placed yet, shown as written until its block's parse does. The white space it ends on
 *  is left out, as the parse leaves it out: kept under `pre-wrap` (`.message-body p`), the line breaks closing a block
 *  drew it a line taller than its parse. */
function sourceRun(value: string, offset: number | undefined): MarkdownAstChild {
  const at = offset === undefined ? {} : { offset };
  return {
    type: 'element',
    tagName: 'span',
    ...at,
    properties: { className: ['markdown-source'] },
    children: [{ type: 'text', value: value.trimEnd(), ...at }],
  };
}

const isSourceRun = (node: MarkdownAstChild | undefined) =>
  node?.tagName === 'span' && (node.properties?.className as string[] | undefined)?.includes('markdown-source');

/** A paragraph of its own showing `value`, the reply's text from `at`, as written. */
function restRow(at: number, value: string, end: number): MarkdownUnit {
  const node: MarkdownAstChild = { type: 'element', tagName: 'p', offset: 0, children: [sourceRun(value, 0)] };
  return { key: `rest@${at}`, slotKey: `@${at}`, node, base: at, from: at, end, held: false };
}

/** Where the rest of a table row, shown as written after its last cell (`cell`: where in `text` that cell starts, its
 *  rest of `text` from `from`), starts: at the first `|`, not escaped, that ends the cell before `from`, so what a parse
 *  of the row so far put past the head's cells shows again with its separator; else at `from`. */
function rowRestFrom(text: string, cell: number | null, from: number): number {
  if (cell === null) return from;
  for (let at = cell + 1; at < from; at += 1) if (text[at] === '|' && text[at - 1] !== '\\') return at;
  return from;
}

/** `rows`, showing the text of the block at `start` in the reply up to `through`, with the rest of the block's `text`
 *  run on after them as written, and a code block's lines as the block gives them (read on as `reads` holds): everything
 *  they show stays as it is. */
function extended(
  rows: readonly MarkdownUnit[],
  start: number,
  text: string,
  through: number,
  reads: FenceReads
): MarkdownUnit[] {
  const end = start + text.length;
  const last = rows[rows.length - 1];
  if (last && !last.node) {
    return [
      ...rows.slice(0, -1),
      waitingUnit(last.from, text.slice(last.from - start), last.pending ?? false, last.slotKey),
    ];
  }
  // A parse drops the white space its text ended on: the rest takes it back.
  let from = Math.max(0, through - start);
  while (from > 0 && /\s/.test(text[from - 1])) from -= 1;
  const blank = !text.slice(from).trim();
  if (last?.node?.type === 'element') {
    const path = lastPathOf(last.node, LINE_STEP);
    const level = path.length - 1;
    const inner = path[level].node;
    const tag = String(inner.tagName);
    const code = tag === 'code' || tag === 'pre' ? grownCode(path, level, last.base, start, text, reads) : null;
    if (code) return [...rows.slice(0, -1), { ...last, node: code, end }];
    if (blank) return rows.slice();
    if (PROSE.has(tag)) {
      const children = inner.children ?? [];
      // Text run on before goes on in the same run.
      const previous = children[children.length - 1];
      const runAt = isSourceRun(previous) ? previous.offset : undefined;
      const cell =
        (tag === 'td' || tag === 'th') && inner.offset !== undefined ? last.base + inner.offset - start : null;
      let at = start + rowRestFrom(text, cell, from) - last.base;
      const joined = runAt !== undefined && runAt <= at && runAt + textOf(previous).length >= at;
      if (joined) at = runAt;
      const run = sourceRun(text.slice(at + last.base - start), at);
      const node = replacedOnPath(path, level, {
        ...inner,
        children: [...children.slice(0, joined ? -1 : undefined), run],
      });
      return [...rows.slice(0, -1), { ...last, node, end }];
    }
  }
  return blank ? rows.slice() : [...rows, restRow(start + from, text.slice(from), end)];
}

/** `path`'s outermost element with its element at `level` replaced by `node`. */
function replacedOnPath(path: readonly LineLink[], level: number, node: MarkdownAstChild): MarkdownAstChild {
  let current = node;
  for (let index = level; index > 0; index -= 1) {
    const children = (path[index - 1].node.children ?? []).slice();
    children[path[index].at] = current;
    current = { ...path[index - 1].node, children };
  }
  return current;
}

/** `node` with its offsets, and those of everything in it, moved by `by`. */
function shifted(node: MarkdownAstChild, by: number): MarkdownAstChild {
  return {
    ...node,
    ...(node.offset === undefined ? {} : { offset: node.offset + by }),
    ...(node.jumps ? { jumps: node.jumps.map((value, index) => (index % 2 ? value + by : value)) } : {}),
    ...(node.children ? { children: node.children.map((child) => shifted(child, by)) } : {}),
  };
}

/** Text node `node` without its first `count` characters; null when nothing is left. */
function withoutFirst(node: MarkdownAstChild, count: number): MarkdownAstChild | null {
  const value = String(node.value ?? '').slice(count);
  if (!value) return null;
  let offset = node.offset === undefined ? undefined : node.offset + count;
  const jumps: number[] = [];
  const from = node.jumps ?? [];
  for (let index = 0; index < from.length; index += 2) {
    if (from[index] <= count) offset = from[index + 1] + count - from[index];
    else jumps.push(from[index] - count, from[index + 1]);
  }
  return { type: 'text', value, ...(offset === undefined ? {} : { offset }), ...(jumps.length > 0 ? { jumps } : {}) };
}

/** The only element `root` holds, line breaks aside. */
function soleElement(root: Pick<MarkdownAstChild, 'children'> | null): MarkdownAstChild | null {
  const children = (root?.children ?? []).filter((child) => !isBlankText(child));
  return children.length === 1 && children[0].type === 'element' ? children[0] : null;
}

const LIST_MARKER = /(?:[-+*]|\d{1,9}[.)])([ \t]*)/y;

/** The marker of the list item at `at` in `text`, with the white space its text starts after. */
function markerAt(text: string, at: number): string {
  LIST_MARKER.lastIndex = at;
  const found = LIST_MARKER.exec(text);
  if (!found) return '';
  const [whole, space] = found;
  const next = text[LIST_MARKER.lastIndex];
  // Five columns or more start an indented code block one column after the marker.
  const own = space && space.length < 5 && next !== undefined && next !== '\n' && next !== '\r';
  return own ? whole : `${whole.slice(0, whole.length - space.length)} `;
}

/** Whether a line of `text` after the one at `from` starts left of `margin` columns, quote markers counted. */
function leavesMargin(text: string, from: number, margin: number): boolean {
  for (let line = text.indexOf('\n', from) + 1; line > 0; line = text.indexOf('\n', line) + 1) {
    let at = line;
    let columns = 0;
    for (; text[at] === ' ' || text[at] === '\t' || text[at] === '>'; at += 1) columns += text[at] === '\t' ? 4 : 1;
    if (columns < margin && /\S/.test(text[at] ?? '')) return true;
  }
  return false;
}

/** Lines that open the list items the container at `level` of `path` sits in, a letter for the text of each: before
 *  the container's own lines from `from` in `text` on, which keep their indentation, they make those lines parse as
 *  they stand. `at`: the levels whose items hold that letter. An item on the line at `from` opens there. */
function openersOf(path: readonly LineLink[], level: number, by: number, text: string, from: number) {
  let lines = '';
  let previous = { line: -1, level: -1, length: 0 };
  const at = new Set<number>();
  for (let index = 0; index < level; index += 1) {
    const { tagName, offset } = path[index].node;
    if (tagName !== 'li' || offset === undefined) continue;
    const line = lineStartIn(text, offset + by);
    if (line >= from) break;
    if (line === previous.line) {
      lines = lines.slice(0, previous.length);
      at.delete(previous.level);
    }
    previous = { line, level: index, length: lines.length };
    at.add(index);
    lines += `${text.slice(line, offset + by)}${markerAt(text, offset + by)}x\n`;
  }
  return { lines, at };
}

/** The container at `level` of `path` in `root`, the parse of its last lines behind the openers holding a letter at the
 *  levels `openers` (openersOf); null when anything else stands in what it sits in: those lines are not all its own. */
function containerIn(
  root: MarkdownAstRoot | null,
  path: readonly LineLink[],
  level: number,
  openers: ReadonlySet<number>
): MarkdownAstChild | null {
  let block = soleElement(root);
  for (let index = 0; block && block.tagName === path[index].node.tagName; index += 1) {
    if (index === level) return block;
    const children: MarkdownAstChild[] = (block.children ?? []).filter((child) => !isBlankText(child));
    if (openers.has(index) && textOf(children[0]).trim() === 'x') children.shift();
    block = children.length === 1 && children[0].type === 'element' ? children[0] : null;
  }
  return null;
}

/** Where the line holding `index` starts in `text`. */
const lineStartIn = (text: string, index: number) => (index <= 0 ? 0 : text.lastIndexOf('\n', index - 1) + 1);

/** Whether `left` (offsets counting from `leftBase` in the reply) and `right` (from `rightBase`) show the same: the same
 *  tree, each node at the same place in the reply. A node run on with text its parse had not read (`jumps`) is no
 *  parse's. */
function sameNode(left: MarkdownAstChild, leftBase: number, right: MarkdownAstChild, rightBase: number): boolean {
  if (left === right && leftBase === rightBase) return true;
  const a = left as unknown as Record<string, unknown>;
  const b = right as unknown as Record<string, unknown>;
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  for (const key of keys) {
    const x = a[key];
    const y = b[key];
    if (key === 'offset') {
      if ((x === undefined) !== (y === undefined)) return false;
      if (x !== undefined && (x as number) + leftBase !== (y as number) + rightBase) return false;
    } else if (key === 'children') {
      const xs = (x ?? []) as MarkdownAstChild[];
      const ys = (y ?? []) as MarkdownAstChild[];
      if (xs.length !== ys.length) return false;
      for (let at = 0; at < xs.length; at += 1) if (!sameNode(xs[at], leftBase, ys[at], rightBase)) return false;
    } else if (key === 'jumps') {
      if (x !== undefined || y !== undefined) return false;
    } else if (x !== y && JSON.stringify(x) !== JSON.stringify(y)) {
      return false;
    }
  }
  return true;
}

/** Whether two parses' nodes at one place are alike apart from their children. */
function alike(left: MarkdownAstChild, right: MarkdownAstChild): boolean {
  if (left.type !== right.type || left.tagName !== right.tagName) return false;
  if (left.value !== right.value || left.offset !== right.offset) return false;
  if (left.jumps !== right.jumps && String(left.jumps) !== String(right.jumps)) return false;
  const a = left.properties;
  const b = right.properties;
  if (a === b) return true;
  const names = Object.keys(a ?? {});
  return (
    names.length === Object.keys(b ?? {}).length &&
    names.every((name) => a?.[name] === b?.[name] || JSON.stringify(a?.[name]) === JSON.stringify(b?.[name]))
  );
}

/** `next`, a node of a block's new parse, with every node in it that is as `shown`, what the block's parse before had
 *  there, held (or `shown` itself): what a parse leaves as it was stays the same object, so nothing of it renders again. */
function holding(shown: MarkdownAstChild | undefined, next: MarkdownAstChild): MarkdownAstChild {
  if (!shown) return next;
  const before = shown.children ?? [];
  const after = next.children ?? [];
  const children = after.map((child, at) => holding(before[at], child));
  if (before.length === after.length && children.every((child, at) => child === before[at]) && alike(shown, next))
    return shown;
  return children.some((child, at) => child !== after[at]) ? { ...next, children } : next;
}

/** `units`, a new parse of the block `shown` shows, holding what it leaves as it was. A row's own node is new at each
 *  parse all the same: its body reads its fades again by it, and its box is measured again (MarkdownDocumentView). */
function holdingUnits(shown: readonly MarkdownUnit[], units: MarkdownUnit[]): MarkdownUnit[] {
  return units.map((unit, at) => {
    const before = shown[at];
    if (!unit.node || !before?.node || before.base !== unit.base) return unit;
    const node = holding(before.node, unit.node);
    return { ...unit, node: node === before.node ? { ...node } : node };
  });
}

/** The pages of a finished reply, parsed whole as `root` from text of
 *  `length`. Each child the pages `shown` held (by key: role and place in the
 *  text) stays in its page under its key and takes its final node; the others
 *  join the page of the child before them. Pages left empty go. Without
 *  `shown`, the children fill pages in order. */
export function finishDocument(shown: MarkdownPage | null, root: MarkdownAstRoot, length: number): MarkdownPage {
  const units = unitsOf(root, 0, 0, length);
  if (!shown || shown.items.length === 0) return markdownPagesOf(units);
  const leafOf = new Map<string, number>();
  const leafOfSlot = new Map<string, number>();
  const shownBySlot = new Map<string, MarkdownUnit>();
  let leaves = 0;
  const index = (page: MarkdownPage, level: number) => {
    if (level === 1) {
      for (const item of page.items) {
        leafOf.set(item.key, leaves);
        if (isMarkdownPage(item)) continue;
        if (item.slotKey) leafOfSlot.set(item.slotKey, leaves);
        shownBySlot.set(item.slotKey ?? item.key, item);
      }
      leaves += 1;
      return;
    }
    for (const item of page.items) index(item as MarkdownPage, level - 1);
  };
  index(shown, PAGE_LEVELS);
  const placed: MarkdownUnit[][] = Array.from({ length: leaves }, () => []);
  let leaf = 0;
  for (const final of units) {
    // A block whose final parse shows it as it showed keeps its node: its elements and fades stay as they are.
    const before = shownBySlot.get(final.slotKey ?? final.key);
    const unit =
      before?.node && final.node && sameNode(before.node, before.base, final.node, final.base)
        ? { ...final, node: before.node, base: before.base }
        : final;
    const at = leafOf.get(unit.key) ?? (unit.slotKey ? leafOfSlot.get(unit.slotKey) : undefined);
    if (at !== undefined && at >= leaf) leaf = at;
    placed[leaf].push(unit);
  }
  let built = 0;
  const rebuild = (page: MarkdownPage, level: number): MarkdownPage | null => {
    if (level === 1) {
      const items = placed[built++];
      return items.length > 0 ? { key: page.key, items } : null;
    }
    const items: MarkdownPage[] = [];
    for (const item of page.items) {
      const child = rebuild(item as MarkdownPage, level - 1);
      if (child) items.push(child);
    }
    return items.length > 0 ? { key: page.key, items } : null;
  };
  return rebuild(shown, PAGE_LEVELS) ?? { key: shown.key, items: [] };
}

/** A completed block of the live reply, waiting for its parse, or parsed and
 *  waiting for those before it: blocks enter the frozen pages in order. */
interface WaitingBlock {
  readonly start: number;
  readonly text: string;
  units: MarkdownUnit[];
  parsed: boolean;
  requested: boolean;
  /** It shows less than its text: nothing after it shows until its parse lands. */
  readonly behind: boolean;
}

/** What shows of the open block: its rows, more of its text that showed apart from them (`extra`: what a block it
 *  started in showed of it), how far into the reply the rows account for its text, and the closers healing added after
 *  that for their last parse (`ahead`): text arriving as those closers is theirs too, the structure it closes already
 *  showing. */
interface Floor {
  readonly rows: readonly MarkdownUnit[];
  readonly extra: readonly Range[];
  readonly through: number;
  readonly ahead: string;
}

const NO_FLOOR: Floor = { rows: [], extra: [], through: 0, ahead: '' };

/** How far into the reply the parses of a rendering read, and up to where what they leave out is syntax whatever comes
 *  after: a last line that may turn out no definition, or no link, still shows its letters and brackets. */
interface ReadUpTo {
  readonly end: number;
  readonly lines: number;
}

/** What parses of `text` (at `start` in the reply) up to `end` read, healing having added `ahead` to it there. */
function readUpTo(text: string, start: number, end: number, ahead: string): ReadUpTo {
  const line = lineStartIn(text, end - start);
  const open = ahead.includes(')') || /\[[^\]]*\]:/.test(text.slice(line, end - start));
  return { end, lines: open ? start + line : end };
}

/** A rendering of the open block (as Floor tells), with the part of the reply's text a parse of the block's text as it
 *  is now, from its start, read (`whole`; null: no such parse shows), else how far its parses read (`read`). */
interface TailRendering {
  readonly rows: readonly MarkdownUnit[];
  readonly through: number;
  readonly ahead: string;
  readonly whole: Range | null;
  readonly read?: ReadUpTo;
}

interface RestParse {
  readonly end: number;
  readonly through: number;
  readonly ahead: string;
}

/** What a link has after its `(`: a destination, a title and the `)` closing it. Read off text its Windows paths are
 *  masked in. */
const LINK_REST =
  /\s*(?:<(?:[^<>\n\\]|\\.)*>|(?:[^\s()<\\]|\\.|\((?:[^\s()\\]|\\.)*\))(?:[^\s()\\]|\\.|\((?:[^\s()\\]|\\.)*\))*)?(?:\s+(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|\((?:[^()\\]|\\.)*\)))?\s*\)/y;

/** Whether the parenthesis opened before `from` of `text` closes in it. */
function parenthesisCloses(text: string, from: number): boolean {
  let depth = 1;
  for (let at = from; at < text.length; at += 1) {
    if (text[at] === '\\') at += 1;
    else if (text[at] === '(') depth += 1;
    else if (text[at] === ')' && --depth === 0) return true;
  }
  return false;
}

/** Where in the reply `floor` accounts for the text of the block at `start`, `text`, up to, and the closers healing
 *  added that are still to come. The destination of a link healing closed is the link's: it shows with the parse that
 *  reads it, not as written after the link. Parentheses no link closes with are the reply's text. */
function accountedFor(floor: Floor, start: number, text: string): { through: number; ahead: string } {
  let { through, ahead } = floor;
  for (;;) {
    let matched = 0;
    while (matched < ahead.length && text[through - start + matched] === ahead[matched]) matched += 1;
    through += matched;
    ahead = ahead.slice(matched);
    if (!ahead.startsWith(')') || through >= start + text.length) return { through, ahead };
    const open = text.lastIndexOf('](', through - start);
    if (open < 0) return { through, ahead };
    const masked = maskWindowsPaths(text);
    LINK_REST.lastIndex = open + 2;
    if (!LINK_REST.test(masked)) {
      return parenthesisCloses(masked, open + 2) ? { through: start + open + 1, ahead: '' } : { through, ahead };
    }
    if (LINK_REST.lastIndex <= through - start) return { through, ahead };
    through = start + LINK_REST.lastIndex;
    ahead = ahead.slice(1);
  }
}

/** The last time a live reply's text was replaced rather than grown: `count` replacements so far, the last from `from`
 *  in the reply on. A parse shown before it of text from there on stands for text that is gone. */
export interface MarkdownReplacement {
  readonly count: number;
  readonly from: number;
}

export const NO_REPLACEMENT: MarkdownReplacement = { count: 0, from: 0 };

/** An open block past this many characters parses whole again only now and then (tailParseWaits). */
const OPEN_BLOCK_REPARSE_FROM = 1024;
/** And then once this many characters came since its last parse, if no line ended before. */
const OPEN_BLOCK_REPARSE_AFTER = 256;

/** Where a live reply's parses run: off the render for completed blocks and for the open block, and the main-thread
 *  parser once it is loaded. */
interface LiveMarkdownParsers {
  readonly block: (text: string) => Promise<MarkdownAstRoot>;
  readonly open: (text: string) => Promise<MarkdownAstRoot>;
  readonly sync: () => ((text: string) => MarkdownAstRoot | null) | null;
  /** What the main-thread parser may take of a frame, shared by the replies given the same one. */
  readonly budget: LiveParseBudget;
}

const WORKER_PARSERS: LiveMarkdownParsers = {
  block: (text) => parseStreamingMarkdownAst(text),
  open: parseLiveMarkdownAst,
  sync: syncMarkdownParser,
  budget: pageParseBudget,
};

/** The live replies' pages as their rows last rendered them, by the key each row gave its document; and those who
 *  follow them. A document leaves when it is retired (its row ended or unmounted). */
const publishedDocuments = new Map<string, { document: LiveMarkdownDocument; pages: MarkdownPage }>();
const publishedListeners = new Set<() => void>();
let publishedVersion = 0;

function announcePublished(): void {
  publishedVersion += 1;
  for (const listener of [...publishedListeners]) listener();
}

/** The pages the live reply whose row gave its document `key` last rendered; null when no such row is live and
 *  mounted. */
export function publishedPages(key: string): MarkdownPage | null {
  return publishedDocuments.get(key)?.pages ?? null;
}

/** Calls `listener` when a live reply's row renders new pages or its document leaves. */
export function subscribePublishedPages(listener: () => void): () => void {
  publishedListeners.add(listener);
  return () => publishedListeners.delete(listener);
}

/** Changes whenever subscribePublishedPages' listeners are called. */
export const publishedPagesVersion = (): number => publishedVersion;

/** A live reply's pages. Completed blocks are parsed once, from their own
 *  text, and enter fixed pages that never change again; the open block is
 *  healed and parsed anew as it grows, at the positions it will keep once
 *  complete. Parses that cannot run now go to the worker, and `changed` is
 *  called when one lands. With a `key`, the pages its row rendered are
 *  published under it after each render (flush), until it is retired. */
export class LiveMarkdownDocument {
  private cache = createStreamingMarkdownCache();
  /** Counts the times the reply's text was replaced rather than grown: a parse asked for before does not show. */
  private generation = 0;
  /** The chunker's generation of the text, and the rewrites it last came with (update). */
  private source = 0;
  private rewrites = 0;
  private replaced = NO_REPLACEMENT;
  /** Counts the times the open block started over: a parse of it asked for before does not show. */
  private tailEpoch = 0;
  /** How far healing read the open block's fence lines (it starts over with the block). */
  private healScan = createHealFenceScan();
  private frozen: MarkdownPage = EMPTY_ROOT;
  private count = 0;
  private last: MarkdownUnit | null = null;
  private waiting: WaitingBlock[] = [];
  private tailStart = 0;
  private tailText = '';
  private tailParseText = '';
  private tailParse = true;
  /** What shows of the open block: the latest parse that landed for it, or
   *  until one lands for it where it starts now, what showed of it before. */
  private tailUnits: MarkdownUnit[] = [];
  /** What shows of the open block (I2: tailRows). */
  private floor: Floor = NO_FLOOR;
  /** The rendering last made of `units` and `text`, the open block's text then. */
  private tailRest: { units: readonly MarkdownUnit[]; text: string; rendering: TailRendering } | null = null;
  /** How far the open block's text at `start`, `length` long then, and `parsed`, the text its parse shown is of, agreed:
   *  while the reply's text only grows, they agree that far again, or from there on. */
  private agreed: { parsed: string; start: number; length: number; at: number } | null = null;
  /** The reads of code blocks the reply's text gave since it last changed other than by growing. */
  private reads: FenceReads = new WeakMap();
  /** The last parse the rendering being made shows, of the reply's text up to `end`: how far into the reply it shows
   *  that text (healing may hold its end back), and the closers healing added there. */
  private restAhead: RestParse | null = null;
  /** The last parse run for that rendering. */
  private restParsed: RestParse | null = null;
  /** The rendering being made could not run a parse it asked for: this frame has no time for it. */
  private restRefused = false;
  /** The last rendering of the block at `start` that placed its text, up to `through`, and the closers healing added
   *  there. */
  private placed: { rows: readonly MarkdownUnit[]; start: number; through: number; ahead: string } | null = null;
  /** The open block's parse waits for a frame or the worker (parseNow). */
  private tailRefused = false;
  private tailShown = false;
  /** Whether a nonempty tail AST was previously shown before the 64 KiB cap
   *  disabled live parsing for the current open block. */
  private tailCapped = false;
  /** The healed text `tailUnits` were parsed from (null: an earlier open block). */
  private tailShownText: string | null = null;
  private tailShownLength = 0;
  private tailRequested: string | null = null;
  private readonly tailQueue: LatestMarkdownAstQueue;
  private text: string | null = null;
  private view: MarkdownPage = EMPTY_ROOT;
  private dirty = true;
  private retired = false;
  private readonly heldCopies = new WeakMap<MarkdownUnit, MarkdownUnit>();

  constructor(
    private readonly changed: () => void,
    private readonly parsers: LiveMarkdownParsers = WORKER_PARSERS,
    private readonly key: string | null = null
  ) {
    this.tailQueue = new LatestMarkdownAstQueue(parsers.open);
  }

  /** The pages showing the live reply `text`. `rewrites` counts the times the text's source rewrote it rather than grew
   *  it: a new count starts the reply over. While it stays, a text the chunker finds does not continue the one before
   *  still starts its open block over. In a frame with no time for this reply (LiveParseBudget), the pages last shown:
   *  `changed` is called for the next. */
  update(text: string, rewrites = 0): MarkdownPage {
    if (text !== this.text || rewrites !== this.rewrites) {
      if (!this.hasTurn()) return this.view;
      if (this.advance(text, rewrites)) this.dirty = true;
      this.text = text;
      this.render();
    }
    return this.current();
  }

  private readonly again = () => {
    if (this.retired) return;
    this.dirty = true;
    this.changed();
  };

  /** What this frame had no time for shows in the next one, if other replies took that time; else as the worker's parse
   *  lands. */
  private waitForFrame(): void {
    const { budget } = this.parsers;
    if (budget.shared(this)) budget.turnNext(this, this.again);
  }

  /** A reply that shows nothing yet waits for no frame. */
  private hasTurn(): boolean {
    return this.parsers.budget.turn(this, this.again) || this.view.items.length === 0;
  }

  /** The last replacement of the reply's text (MarkdownDocumentView: what a waiting unit may still show). */
  replacement(): MarkdownReplacement {
    return this.replaced;
  }

  /** Only work flush will actually send: a capped open block intentionally stays as source. */
  pendingParse(): boolean {
    return this.waiting.length > 0 || this.wantsTailParse();
  }

  /** The pages last shown, with the parses landed since. */
  current(): MarkdownPage {
    if (this.dirty && this.hasTurn()) this.render();
    return this.view;
  }

  private render(): void {
    if (this.dirty) this.view = this.publish();
    this.dirty = false;
    this.parsers.budget.done(this);
  }

  /** Publishes the pages its row rendered (with a key), and sends the parses that could not run in the render to the
   *  worker. */
  flush(): void {
    if (this.retired) return;
    if (this.key !== null && publishedDocuments.get(this.key)?.pages !== this.view) {
      publishedDocuments.set(this.key, { document: this, pages: this.view });
      announcePublished();
    }
    const generation = this.generation;
    const epoch = this.tailEpoch;
    for (const block of this.waiting) {
      if (block.parsed || block.requested) continue;
      block.requested = true;
      const requestedAt = performance.now();
      void this.parsers.block(block.text).then(
        (root) => {
          if (this.retired || this.generation !== generation) return;
          noteStreamWorkerParse(requestedAt);
          const end = block.start + block.text.length;
          const parsed = holdingUnits(block.units, unitsOf(root, block.start, block.start, end));
          // I2: the parse replaces what shows of the block only when it keeps all of that.
          if (keeps(block.units, parsed, [block.start, end], block.text, block.start, this.reads)) block.units = parsed;
          block.parsed = true;
          this.admit();
          this.dirty = true;
          this.changed();
        },
        () => undefined
      );
    }
    const parseText = this.tailParseText;
    if (!this.wantsTailParse() || parseText === this.tailRequested) return;
    this.tailRequested = parseText;
    const sourceLength = this.tailText.length;
    const requestedAt = performance.now();
    this.tailQueue.request(parseText, (root, parsedText) => {
      if (this.retired || this.generation !== generation || this.tailEpoch !== epoch || !this.tailParse) return;
      noteStreamWorkerParse(requestedAt);
      // An older parse than the one showing is dropped.
      if (sourceLength < this.tailShownLength) return;
      this.showTail(root, parsedText, sourceLength);
      this.dirty = true;
      this.changed();
    });
  }

  /** Nothing more is shown from this reply's live parses. */
  retire(): void {
    this.retired = true;
    this.parsers.budget.leave(this);
    if (this.key !== null && publishedDocuments.get(this.key)?.document === this) {
      publishedDocuments.delete(this.key);
      announcePublished();
    }
    this.tailQueue.dispose();
    this.waiting = [];
    this.tailUnits = [];
    this.floor = NO_FLOOR;
    this.placed = null;
    this.frozen = EMPTY_ROOT;
    this.last = null;
  }

  private advance(text: string, rewrites: number): boolean {
    if (rewrites !== this.rewrites) {
      // Its source rewrote the text: nothing frozen, shown or read of it holds.
      this.rewrites = rewrites;
      this.cache = createStreamingMarkdownCache();
      this.source = -1;
    }
    const parts = resolveStreamingMarkdownChunks(text, this.cache);
    let changed = false;
    if (!parts.continued || parts.generation !== this.source) {
      // The text was replaced, not grown: what showed of its open block, and what was read of it, are another text's.
      const from = parts.generation === this.source ? parts.unstableStart : 0;
      this.replaced = { count: this.replaced.count + 1, from };
      this.reads = new WeakMap();
      this.agreed = null;
      this.tailStart = -1;
      this.tailUnits = [];
      this.floor = NO_FLOOR;
      this.placed = null;
      changed = true;
    }
    if (parts.generation !== this.source) {
      // Nor do the blocks frozen before.
      this.source = parts.generation;
      this.generation += 1;
      this.frozen = EMPTY_ROOT;
      this.count = 0;
      this.last = null;
      this.waiting = [];
      this.tailCapped = false;
    }
    if (parts.added.length > 0) changed = true;
    const floor = this.floor;
    let next = 0;
    for (const { start, text: blockText } of parts.added) {
      const end = start + blockText.length;
      // Until its parse keeps it (I2), a block shows what showed of it as the open block, the rest of its text after.
      while (next < floor.rows.length && floor.rows[next].from < start) next += 1;
      const first = next;
      while (next < floor.rows.length && floor.rows[next].from < end) next += 1;
      const rows = floor.rows.slice(first, next);
      this.restRefused = false;
      const root = this.parseNow(blockText, rows.length > 0);
      const through = Math.min(accountedFor(floor, start, blockText).through, end);
      let units: MarkdownUnit[] | null = null;
      // As written it would stand taller than its parse, and shrink as that lands.
      let behind = !root && this.restRefused && rows.length === 0 && this.view.items.length > 0;
      if (behind) units = [];
      if (rows.length > 0) {
        const waits = !root && blockText.slice(through - start).trim() !== '';
        const placed = waits ? this.goneOn(start, blockText) : null;
        // Nothing comes to close what healing closed or held back: that text is the reply's.
        const read = placed && this.restAhead;
        const whole = read && !read.ahead && !blockText.slice(read.through - start).trim();
        const reads = whole ? readUpTo(blockText, start, read.through, '') : null;
        const open = marksOpenIn(rows, floor.ahead);
        const holds = reads && placed && keeps(rows, placed, null, blockText, start, this.reads, [], reads, open);
        behind = waits && !placed && this.restRefused;
        if (behind) units = rows;
        else units = holds ? placed : extended(rows, start, blockText, through, this.reads);
      }
      if (root) {
        const parsed = holdingUnits(rows, unitsOf(root, start, start, end));
        if (keeps(rows, parsed, [start, end], blockText, start, this.reads)) units = parsed;
      }
      this.waiting.push({
        start,
        text: blockText,
        units: units ?? [waitingUnit(start, blockText, !root)],
        parsed: Boolean(root),
        requested: false,
        behind,
      });
    }
    this.admit();
    if (parts.unstableStart !== this.tailStart) {
      this.tailStart = parts.unstableStart;
      this.tailEpoch += 1;
      this.healScan = createHealFenceScan();
      this.tailUnits = this.tailUnits.filter((unit) => unit.node && unit.from >= this.tailStart);
      this.tailShown = this.tailUnits.length > 0;
      this.tailCapped = false;
      this.tailShownText = null;
      this.tailShownLength = 0;
      this.tailRequested = null;
      // What showed of the text the open block now starts with stays with it.
      const rows = floor.rows.filter((unit) => unit.from >= this.tailStart);
      const spill = floor.rows.filter((unit) => unit.from < this.tailStart && unit.end > this.tailStart);
      const extra = shownFrom(spill, floor.extra, this.tailStart);
      this.floor = rows.length > 0 ? { ...floor, rows, extra } : { rows, extra, through: this.tailStart, ahead: '' };
      changed = true;
    }
    const prevTailText = this.tailText;
    const prevTailParse = this.tailParse;
    const prevTailCapped = this.tailCapped;
    const prevTailUnits = this.tailUnits;
    const prevTailFromUnits = prevTailText !== '' && this.usesTailUnits();
    this.tailText = parts.unstableText;
    this.tailParse = parts.parseUnstable;
    this.heal();
    if (!this.tailParse) {
      if (this.tailShown && this.tailUnits.length > 0) this.tailCapped = true;
      this.tailUnits = [];
      this.tailShown = false;
      this.tailShownText = null;
      this.tailShownLength = 0;
      this.tailRequested = null;
    }
    this.parseTail();
    if (changed) return true;
    const nextTailFromUnits = this.tailText !== '' && this.usesTailUnits();
    if (prevTailFromUnits && nextTailFromUnits)
      return this.tailUnits !== prevTailUnits || this.tailText !== prevTailText;
    if (prevTailFromUnits !== nextTailFromUnits) return true;
    return this.tailText !== prevTailText || this.tailParse !== prevTailParse || this.tailCapped !== prevTailCapped;
  }

  private parseTail(): void {
    this.tailRefused = false;
    if (!this.wantsTailParse() || this.tailParseWaits()) return;
    this.restRefused = false;
    const root = this.parseNow(this.tailParseText, this.tailUnits.length > 0);
    if (root) this.showTail(root, this.tailParseText, this.tailText.length);
    this.tailRefused = !root && this.restRefused;
  }

  private usesTailUnits(): boolean {
    return this.tailParse && this.tailShown && (this.tailUnits.length > 0 || this.tailParseText === this.tailShownText);
  }

  private wantsTailParse(): boolean {
    return this.tailParse && this.tailText !== '' && this.tailParseText !== this.tailShownText;
  }

  /** A long open block parses whole in the render again only once a line of it ends or OPEN_BLOCK_REPARSE_AFTER
   *  characters came since its last parse (the worker is asked meanwhile): until then that parse runs on with what came
   *  after it (withUnparsedRest), which parses about what was added, so a frame's parse stays small however long the
   *  block grew. */
  private tailParseWaits(): boolean {
    if (this.tailShownText === null || this.tailUnits.length === 0) return false;
    if (this.tailParseText.length <= OPEN_BLOCK_REPARSE_FROM) return false;
    const added = this.tailText.slice(this.tailShownLength);
    return added.length < OPEN_BLOCK_REPARSE_AFTER && !added.includes('\n');
  }

  /** `text`'s parse, if it can be had in this render (`restRefused`: the page could parse it, given time). `whole`: what
   *  shows can go on without it, parsing less. */
  private parseNow(text: string, whole: boolean): MarkdownAstRoot | null {
    // Neither the cache nor the parser is asked for text past the bound: it parses on the worker.
    if (text.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS) {
      this.restRefused = this.parsers.sync() !== null;
      return null;
    }
    const cached = readCachedStreamingMarkdownAst(text);
    if (cached) return cached;
    const parser = canSyncParseMarkdown(text) ? this.parsers.sync() : null;
    if (!parser) return null;
    if (!this.parsers.budget.allows(this, text.length, whole)) {
      this.restRefused = true;
      return null;
    }
    const startedAt = performance.now();
    const root = parser(text);
    const duration = performance.now() - startedAt;
    noteStreamSyncParse(duration, text.length);
    this.parsers.budget.spend(this, text.length, duration);
    return root;
  }

  private showTail(root: MarkdownAstRoot, parsedText: string, sourceLength: number): void {
    const units = unitsOf(root, this.tailStart, this.tailStart, this.tailStart + sourceLength);
    this.tailUnits = holdingUnits(this.tailUnits, units);
    this.tailShown = true;
    this.tailCapped = false;
    this.tailShownText = parsedText;
    this.tailShownLength = sourceLength;
  }

  /** Parsed blocks at the head of the waiting ones enter the frozen pages. */
  private admit(): void {
    let ready = 0;
    while (ready < this.waiting.length && this.waiting[ready].parsed) ready += 1;
    if (ready === 0) return;
    const units = this.waiting.slice(0, ready).flatMap((block) => block.units);
    this.waiting = this.waiting.slice(ready);
    this.frozen = writeUnits(this.frozen, this.count, units);
    this.count += units.length;
    if (units.length > 0) this.last = units[units.length - 1];
  }

  private held(unit: MarkdownUnit): MarkdownUnit {
    if (unit.held) return unit;
    let copy = this.heldCopies.get(unit);
    if (!copy) {
      copy = { ...unit, held: true };
      this.heldCopies.set(unit, copy);
    }
    return copy;
  }

  /** I2, the one place the open block's rows change: a new rendering of it replaces what shows only when it keeps all
   *  of that (keeps: what may leave the screen, and on whose word). Otherwise what shows stays, the rest of the block
   *  running on after it as written, until a later rendering keeps it: no healing, trim, parse of a piece of the block or
   *  parse landing late or out of order takes back what a reader saw. */
  private tailRows(): readonly MarkdownUnit[] {
    if (!this.tailText) return [];
    const next = this.tailRendering();
    const floor = this.floor;
    if (!next || next.rows === floor.rows) return floor.rows;
    // A row with no parse shows, under its slot, the last parse that slot showed (MarkdownDocumentView): it takes no
    // parsed row's slot.
    const parsedSlots = new Set(floor.rows.filter((unit) => unit.node).map((unit) => unit.slotKey ?? unit.key));
    const waits = next.rows.some((unit) => !unit.node && parsedSlots.has(unit.slotKey ?? unit.key));
    const { tailText: text, tailStart: start, reads } = this;
    const open = marksOpenIn(floor.rows, floor.ahead);
    if (!waits && keeps(floor.rows, next.rows, next.whole, text, start, reads, floor.extra, next.read, open)) {
      this.floor = { rows: next.rows, extra: [], through: next.through, ahead: next.ahead };
      return next.rows;
    }
    const end = this.tailStart + this.tailText.length;
    const { through, ahead } = accountedFor(floor, this.tailStart, this.tailText);
    // A link's destination still arriving waits, as in a parse.
    if (through < end && ahead.startsWith(')')) return floor.rows;
    const rows = extended(floor.rows, this.tailStart, this.tailText, through, this.reads);
    this.floor = { rows, extra: floor.extra, through: end, ahead: through === end ? ahead : '' };
    return rows;
  }

  /** The open block as its latest parse and the text it has not reached show it; null when this frame has no time for
   *  that text: what shows stays, and that text shows with the next frame or the worker's parse. */
  private tailRendering(): TailRendering | null {
    const end = this.tailStart + this.tailText.length;
    if (!this.tailParse) {
      // The 64 KiB cap stops live parse work (`tailParse === false`), never
      // visible presentation: show the current tail text instead of freezing
      // on a stale partial AST until final parse.
      const slotKey = this.tailCapped ? `cap@${this.tailStart}` : undefined;
      return {
        rows: [waitingUnit(this.tailStart, this.tailText, false, slotKey)],
        through: end,
        ahead: '',
        whole: null,
      };
    }
    if (this.tailRefused && !this.usesTailUnits()) this.parseTail();
    if (!this.usesTailUnits()) {
      // As written it would stand taller than its parse, and shrink as that lands.
      if (this.tailRefused && this.floor.rows.length === 0 && this.view.items.length > 0) {
        this.waitForFrame();
        return null;
      }
      return { rows: [waitingUnit(this.tailStart, this.tailText, true)], through: end, ahead: '', whole: null };
    }
    // Healing ends the parsed text unlike the reply's (a marker held back, a closer added): the parse shows the reply's
    // text as far as they agree, and a code span or link healing closed is still open there.
    const parsedText = this.tailShownText ?? '';
    const memo = this.agreed;
    const going = memo?.parsed === parsedText && memo.start === this.tailStart && memo.length <= this.tailText.length;
    // Text added after where they parted changes nothing; text added where the open block's text ended compares on.
    const agreed =
      going && memo.at < memo.length ? memo.at : sharedLength(parsedText, this.tailText, going ? memo.at : 0);
    this.agreed = { parsed: parsedText, start: this.tailStart, length: this.tailText.length, at: agreed };
    const covered = this.tailStart + agreed;
    const ahead = parsedText.slice(agreed);
    // The parse of the open block as it is now shows all of it healing keeps.
    if (parsedText === this.tailParseText) {
      this.placed = { rows: this.tailUnits, start: this.tailStart, through: covered, ahead };
      return { rows: this.tailUnits, through: covered, ahead, whole: [this.tailStart, covered] };
    }
    const made = this.tailRest;
    if (made?.units === this.tailUnits && made.text === this.tailText) return made.rendering;
    let rows = this.withUnparsedRest(this.tailUnits, this.tailStart, this.tailText, covered, ahead);
    // Too much came since that parse to place in this render: it goes on from a rendering that placed most of it.
    if (this.restRefused) {
      const placed = this.goneOn(this.tailStart, this.tailText);
      if (!placed && this.floor.rows.length > 0) {
        this.waitForFrame();
        return null;
      }
      rows = placed ?? rows;
    }
    // The last parse shown accounts for the text when only white space comes after what it read.
    const read = this.restAhead;
    const last = read && !this.tailText.slice(read.end - this.tailStart).trim() ? read : null;
    // A parse of older text, run on by parses of pieces of the block: none of them can say what is syntax.
    const reached = read && read.through > covered ? read : { through: covered, ahead };
    const rendering = {
      rows,
      through: last?.through ?? end,
      ahead: last?.ahead ?? '',
      whole: null,
      read: readUpTo(this.tailText, this.tailStart, reached.through, reached.ahead),
    };
    this.tailRest = { units: this.tailUnits, text: this.tailText, rendering };
    if (last && !this.restRefused)
      this.placed = { rows, start: this.tailStart, through: last.through, ahead: last.ahead };
    return rendering;
  }

  /** The open block's text healed for its parse. */
  private heal(): void {
    this.tailParseText = this.tailParse ? healStreamingMarkdownTail(this.tailText, this.healScan) : '';
  }

  /** `units`, a parse of the text of the block at `start` up to `covered` (`ahead`: the closers healing added there),
   *  showing all of `text`, the block's text now. What their parse has not reached shows at once, as near as can be to how the block's parse will show it: a list's last items, a quote's last block
   *  and a table's last rows parse again from the line they start on, the table's head with them; an open code span, link
   *  or emphasis parses again from its opener; other prose parses after the line it continues; code shows the lines its block
   *  gives it. Those parses take at most SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS characters and what the frame has time for
   *  (LiveParseBudget; past either, `restRefused`); text they cannot place runs on as its source. */
  private withUnparsedRest(
    units: readonly MarkdownUnit[],
    start: number,
    text: string,
    covered: number,
    ahead: string
  ): MarkdownUnit[] {
    this.restAhead = null;
    this.restParsed = null;
    this.restRefused = false;
    const last = units[units.length - 1];
    const end = start + text.length;
    const from = Math.max(0, covered - start);
    if (!last?.node || from >= text.length || !text.slice(from).trim()) return units.slice();
    const node = this.runOn(last.node, last.base, start, text, from, openBefore(ahead));
    if (node) return [...units.slice(0, -1), { ...last, node, end }];
    // Nothing in the last unit holds text: the rest shows as a paragraph of its own.
    return [...units, restRow(start + from, text.slice(from), end)];
  }

  /** The block at `start` as the last rendering that placed all its text showed it (`placed`), going on to `text`, its
   *  text now: about what one update added parses. Null when there is none, or more came since than this render may
   *  parse; shown as written, its markers, link destinations and blank lines would stand taller than their parse, the
   *  reply shrinking as that lands. */
  private goneOn(start: number, text: string): MarkdownUnit[] | null {
    const placed = this.placed;
    this.restRefused = false;
    if (placed?.start !== start || placed.through > start + text.length) return null;
    const rows = this.withUnparsedRest(placed.rows, start, text, placed.through, placed.ahead);
    return this.restRefused ? null : rows;
  }

  /** Parses pieces of a block for one rendering of it, within what one render may take (withUnparsedRest). */
  private withinBudget() {
    let budget = SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS;
    return (source: string, position: number) => {
      if (source.length > budget) {
        this.restRefused = true;
        return null;
      }
      budget -= source.length;
      return this.parseRest(source, position);
    };
  }

  /** `node`, a block's parse whose offsets count from `base`, with the block's `text` (at `start` in the reply) from
   *  `covered` on run on after its last line; null when nothing in it holds text. */
  private runOn(
    node: MarkdownAstChild,
    base: number,
    start: number,
    text: string,
    covered: number,
    context: OpenAtCover
  ): MarkdownAstChild | null {
    // The parse drops white space its text ended on: prose takes it back.
    let from = covered;
    while (from > 0 && /\s/.test(text[from - 1])) from -= 1;
    const rest = text.slice(from);
    const at = start + from - base;
    if (node.type === 'text') {
      // Raw HTML shows as its source.
      const value = String(node.value ?? '');
      return { ...node, value: value + rest, jumps: [...(node.jumps ?? []), value.length, at] };
    }
    if (node.type !== 'element') return null;
    const path = lastPathOf(node, LINE_STEP);
    const parsedWithin = this.withinBudget();
    // What the rendering shows of the text the last parse read. `whole`: it leaves none of the rest as written.
    const used = (shown: MarkdownAstChild, whole = true) => {
      this.restAhead = this.restParsed;
      if (whole) this.restRefused = false;
      return shown;
    };
    const placed = this.lastBlocksParsed(path, base, start, text, parsedWithin);
    if (placed) return used(placed);
    const level = path.length - 1;
    const inner = path[level].node;
    const children = inner.children ?? [];
    const tag = String(inner.tagName);
    const asSource = () => replacedOnPath(path, level, { ...inner, children: [...children, sourceRun(rest, at)] });
    if (tag === 'code' || tag === 'pre') return grownCode(path, level, base, start, text, this.reads);
    if (!PROSE.has(tag)) return null;
    // Nothing shorter places the lines after this one.
    if (this.restRefused && rest.trimEnd().includes('\n')) return asSource();
    if (tag === 'td' || tag === 'th') {
      // A row's rest continues its last cell or starts cells past the head's: only the table's parse can say.
      const rowFrom = rowRestFrom(text, inner.offset === undefined ? null : base + inner.offset - start, from);
      return replacedOnPath(path, level, {
        ...inner,
        children: [...children, sourceRun(text.slice(rowFrom), start + rowFrom - base)],
      });
    }
    if (context.code || context.link || context.mark) {
      let whole = false;
      const resumed = resumedOpen(inner, base, start, text, covered, context, (source, position) => {
        const root = parsedWithin(source, position);
        whole = root !== null && position + source.length >= start + text.trimEnd().length;
        return root;
      });
      if (resumed) return used(replacedOnPath(path, level, resumed), whole);
      if (!context.mark) return asSource();
    }
    // Prose: the rest of its line parsed as continuing it, a letter standing for that line (and the backslash escaping
    // the rest's first character). A Windows path the line ends in goes on as written: a letter does not stand for its
    // drive. The lines after it show as written: whether one starts a block of its own (a list's
    // next item, a table) or runs on the paragraph only the block's parse can say.
    const lineEnd = rest.indexOf('\n');
    const line = lineEnd < 0 ? rest : rest.slice(0, lineEnd);
    const after = lineEnd < 0 || !rest.slice(lineEnd).trim() ? [] : [sourceRun(rest.slice(lineEnd), at + lineEnd)];
    if (!line.trim()) return replacedOnPath(path, level, { ...inner, children: [...children, ...after] });
    // An image's `!` the parse already shows as written: no letter can stand for it, and the rest shows as written too.
    if (text[from - 1] === '!' && rest[0] === '[') return asSource();
    const pathEnd = windowsPathEnd(text, from);
    const written = Math.max(0, pathEnd - from);
    const asPath = written > 0 ? [sourceRun(rest.slice(0, written), at)] : [];
    const prose = line.slice(written);
    if (!prose.trim()) return replacedOnPath(path, level, { ...inner, children: [...children, ...asPath, ...after] });
    let slashes = 0;
    while (from - slashes > 0 && text[from - slashes - 1] === '\\') slashes += 1;
    const lead = pathEnd < 0 && slashes % 2 && /\S/.test(rest[0] ?? '') ? 'x\\' : 'x';
    const proseAt = from + written;
    const paragraph = soleElement(parsedWithin(`${lead}${prose}`, start + proseAt - lead.length));
    const [first, ...others] = paragraph?.tagName === 'p' ? (paragraph.children ?? []) : [];
    if (first?.type !== 'text' || !String(first.value).startsWith('x')) return asSource();
    const kept = withoutFirst(first, 1);
    const parsed = [...(kept ? [kept] : []), ...others].map((part) => shifted(part, at + written - lead.length));
    const shown = replacedOnPath(path, level, { ...inner, children: [...children, ...asPath, ...parsed, ...after] });
    return used(shown, after.length === 0);
  }

  /** The block whose last node is reached by `path` (offsets counting from `base`), its last list item, quoted block or
   *  table rows parsed again from the line they start on in `text`: of the innermost container the lines since all
   *  belong to. Null when none of it is one that parses so. */
  private lastBlocksParsed(
    path: readonly LineLink[],
    base: number,
    start: number,
    text: string,
    parsedWithin: (source: string, position: number) => MarkdownAstRoot | null
  ): MarkdownAstChild | null {
    const by = base - start;
    for (let level = path.length - 2; level >= 0; level -= 1) {
      const container = path[level].node;
      const children = container.children ?? [];
      const tag = String(container.tagName);
      const child = path[level + 1];
      // `lead` and the lines from `from` on, as this container's; the nodes in it that `lead` does not hold.
      const parsedAs = (openers: ReadonlySet<number>, lead: string, from: number) => {
        const parsed = containerIn(
          parsedWithin(lead + text.slice(from), start + from - lead.length),
          path,
          level,
          openers
        );
        const block = tag === 'table' ? parsed?.children?.find((part) => part.tagName === 'tbody') : parsed;
        const own = (block?.children ?? []).findIndex((part) => (part.offset ?? -1) >= lead.length);
        return own < 0
          ? null
          : (block?.children ?? []).slice(own).map((part) => shifted(part, from - lead.length - by));
      };
      if (LINE_WRAPPERS.has(tag)) {
        if (child.node.offset === undefined) continue;
        const place = child.node.offset + by;
        const from = lineStartIn(text, place);
        // An item of a list around this one, or text after it: that list's parse shows it.
        if (level > 0 && tag !== 'blockquote' && leavesMargin(text, from, place - from)) continue;
        const openers = openersOf(path, level, by, text, from);
        // A list's items are loose or tight together: one that is not its first stands loose after a loose one.
        const loose =
          tag !== 'blockquote' &&
          children.slice(0, child.at).some((item) => item.children?.some((part) => part.tagName === 'p'));
        const margin = text.slice(from, place);
        const before = loose ? `${margin}${markerAt(text, place)}x\n${margin.trimEnd()}\n` : '';
        const added = parsedAs(openers.at, openers.lines + before, from);
        if (!added) continue;
        return replacedOnPath(path, level, { ...container, children: [...children.slice(0, child.at), ...added] });
      }
      if (tag !== 'table' || container.offset === undefined) continue;
      const head = lineStartIn(text, container.offset + by);
      const openers = openersOf(path, level, by, text, head);
      const body = child.node.tagName === 'tbody' ? child.node : null;
      const rows = body?.children ?? [];
      let row = rows.length - 1;
      while (row >= 0 && rows[row].type !== 'element') row -= 1;
      const lastRow = rows[row];
      if (!body || lastRow?.offset === undefined) {
        // No body row yet: the table so far parses whole.
        const position = head - openers.lines.length;
        const root = parsedWithin(openers.lines + text.slice(head), start + position);
        const table = containerIn(root, path, level, openers.at);
        if (!table) continue;
        return replacedOnPath(path, level, shifted(table, position - by));
      }
      // A row is one line, its cells counted by the head: the head's two lines and the lines from the last row on.
      const headEnd = text.indexOf('\n', text.indexOf('\n', head) + 1) + 1;
      const from = lineStartIn(text, lastRow.offset + by);
      if (headEnd <= head || headEnd > from) continue;
      const added = parsedAs(openers.at, openers.lines + text.slice(head, headEnd), from);
      if (!added) continue;
      return replacedOnPath(path, level + 1, { ...body, children: [...rows.slice(0, row), ...added] });
    }
    return null;
  }

  /** The parse of `text`, a block's last lines at `at` in the reply, healed as the open block is; null when it cannot be
   *  had in this render. */
  private parseRest(text: string, at: number): MarkdownAstRoot | null {
    const source = healStreamingMarkdownTail(text);
    if (!source) return null;
    const root = this.parseNow(source, false);
    if (!root) return null;
    const agreed = sharedLength(source, text);
    this.restParsed = { end: at + text.length, through: at + agreed, ahead: source.slice(agreed) };
    return root;
  }

  private publish(): MarkdownPage {
    const behind = this.waiting.findIndex((block) => block.behind && !block.parsed);
    const tail = behind < 0 ? this.tailRows() : [];
    const shown = this.waiting.slice(0, behind < 0 ? undefined : behind + 1).flatMap((block) => block.units);
    let at = this.count;
    if (tail.length > 0) {
      if (shown.length > 0) shown[shown.length - 1] = this.held(shown[shown.length - 1]);
      else if (this.last) {
        at -= 1;
        shown.push(this.held(this.last));
      }
      for (const unit of tail) shown.push(this.held(unit));
    }
    return writeUnits(this.frozen, at, shown);
  }
}

import { decodeString } from 'micromark-util-decode-string';

/** Windows absolute paths (`C:\…`, `\\server\share\…`) in prose. CommonMark reads `\.`, `\_` or `\-` as an escape and
 *  drops the backslash, and pairs the `_` of `\__pycache__\`: a path reads as plain text instead. It ends at white
 *  space, but for one space before a word that holds a separator itself (`C:\Users\John Doe\…`). Read as Markdown still: a path whose separators are escaped already (`C:\\Users`), and TeX with a drive's or a
 *  share's looks (`f:\(x\)`, `\\hline\end{…}`). */

const DRIVE = /(?:^|[^A-Za-z0-9])[A-Za-z]:$/;
/** What a drive's own `\` may stand before without a name after it: `C:\, D:\`, `(C:\)`. */
const ROOT_END = /\\(?=[)\]"'>]|[,;!]+(?:\s|$))/y;
const NOT_A_NAME = new Set(['(', '[', '{', '}', '^', ',', ';', '!']);
const SHARE = /\\\\(?:[?.]|[\p{L}\p{N}][\p{L}\p{N}.$@_-]+)(?=\\[\p{L}\p{N}_.$])/uy;
/** TeX's `\(` or `\[` (a path's own follows a name), and what closes one. */
const TEX_BOUNDS = /(?<![\p{L}\p{N}_\\.-])\\[([]|\\[)\]]/gu;
const ESCAPES_AND_STARS = /\\.|\*+/g;
const AFTER_SEPARATOR: Record<string, RegExp> = {
  '[': /\[(?:[^\s[\]\\/]*\])?/y,
  '<': /<(?:[^\s<>\\]*>)?/y,
  '{': /\{[^\s{}\\]*\}/y,
};
const BRACKETS_IN_NAME = /\[(?!\^)[^\s[\]\\/]*\](?=[\p{L}\p{N}_\\/-]|\.[\p{L}\p{N}])/uy;
const REFERENCE = /&(?:#\d{1,7}|#x[\da-f]{1,6}|[\da-z]{1,31});/iy;
const STARS = /\*+/y;
const SEPARATES_LIST = /[,;]+(?:[\s)\]"']|$)/y;
function matchAt(pattern: RegExp, line: string, at: number): string | null {
  pattern.lastIndex = at;
  return pattern.exec(line)?.[0] ?? null;
}

/** A line read once from its start on: what is open in it before each path. */
class LineScan {
  readonly text: string;
  /** Whether TeX's `\(` or `\[` is open. */
  tex = false;
  /** The length of the open `*` run. */
  stars = 0;
  private readonly open = { '(': false, '[': false };
  private readonly bounds: Iterator<RegExpExecArray>;
  private readonly runs: Iterator<RegExpExecArray>;
  private bound: IteratorResult<RegExpExecArray>;
  private run: IteratorResult<RegExpExecArray>;

  constructor(text: string) {
    this.text = text;
    this.bounds = text.matchAll(TEX_BOUNDS);
    this.runs = text.matchAll(ESCAPES_AND_STARS);
    this.bound = this.bounds.next();
    this.run = this.runs.next();
  }

  readTo(at: number) {
    for (; !this.bound.done && this.bound.value.index < at; this.bound = this.bounds.next()) {
      const mark = this.bound.value[0][1];
      if (mark === '(' || mark === '[') this.open[mark] = true;
      else this.open[mark === ')' ? '(' : '['] = false;
    }
    this.tex = this.open['('] || this.open['['];
    for (; !this.run.done && this.run.value.index < at; this.run = this.runs.next()) {
      const { 0: run, index } = this.run.value;
      if (run[0] !== '*') continue;
      const spaced = !this.text[index - 1]?.trim() && !this.text[index + run.length]?.trim();
      if (!spaced) this.stars = this.stars ? 0 : run.length;
    }
  }
}
/** How much of `line` from the separator at `at` on is the path's (`openStars`: the length of the `*` run open before the
 *  path), and whether the path ends there. */
function separatorLength(line: string, at: number, openStars: number): { length: number; ends: boolean } {
  const next = line[at + 1];
  if (next === undefined || /\s/.test(next)) return { length: 1, ends: true };
  if (next === '\\' || next === '|' || next === '^' || next === '}') return { length: 0, ends: true };
  if (next === '*') {
    const stars = matchAt(STARS, line, at + 1) as string;
    return stars.length === openStars ? { length: 1, ends: true } : { length: 1 + stars.length, ends: false };
  }
  if (AFTER_SEPARATOR[next]) {
    const group = matchAt(AFTER_SEPARATOR[next], line, at + 1);
    return group ? { length: 1 + group.length, ends: false } : { length: 0, ends: true };
  }
  if (next === ',' || next === ';') {
    const separates = matchAt(SEPARATES_LIST, line, at + 1) !== null;
    return { length: separates ? 1 : 0, ends: true };
  }
  if (next === '`') return { length: 2, ends: true };
  if (/[\]":?>]/.test(next)) return { length: 1, ends: true };
  return { length: next === '_' || next === '/' ? 1 : 2, ends: false };
}

function nameLength(line: string, at: number): number {
  const char = line[at];
  if (/[\s\\":<>|*?`{}^\]]/.test(char)) return 0;
  if (char === '[') return matchAt(BRACKETS_IN_NAME, line, at)?.length ?? 0;
  if ((char === '~' || char === '$') && line[at + 1] === char) return 0;
  if (char === '!' && line[at + 1] === '[') return 0;
  if (char === '&' && matchAt(REFERENCE, line, at)) return 0;
  return 1;
}

/** What a path does not go on after across a space: a sentence's mark, a closing `_`, a file name's extension (at most
 *  NAME_END_LENGTH long). */
const NAME_END_LENGTH = 13;
const NAME_ENDS = /(?:[_~.,;:!?"']|\.[A-Za-z][A-Za-z0-9]{0,11})$/;

/** The length of the space at `at` of `line` and the name after it, where that name goes on into a separator; 0: the
 *  path (from `start` on) ends at the space. */
function spacedNameLength(line: string, at: number, start: number, openStars: number): number {
  if (line[at] !== ' ' || /[_~\s]/.test(line[at + 1] ?? ' ')) return 0;
  if (NAME_ENDS.test(line.slice(Math.max(start, at - NAME_END_LENGTH), at))) return 0;
  let index = at + 1;
  for (let length = 1; length > 0 && index < line.length; index += length) length = nameLength(line, index);
  const separated = index > at + 1 && line[index] === '\\' && separatorLength(line, index, openStars).length > 0;
  return separated ? index - at : 0;
}

/** Where the path [from, to) of `line` ends without an `_` run it ends in: that run may close emphasis around it. */
function withoutTrailingUnderscores(line: string, from: number, to: number): number {
  let end = to;
  while (end > from && '.,;:!?)\'"'.includes(line[end - 1])) end -= 1;
  if (line[end - 1] !== '_') return to;
  while (line[end - 1] === '_') end -= 1;
  return end;
}

/** The length of the Windows path text from the backslash at `at` of the line on, where that backslash is the first of
 *  a path (after its drive, or a share's two); 0: it is not. The paths of one scan are read left to right. */
function windowsPathLength(scan: LineScan, at: number): number {
  const line = scan.text;
  const drive = DRIVE.test(line.slice(Math.max(0, at - 3), at));
  let index = at;
  if (drive) {
    const root = matchAt(ROOT_END, line, at);
    if (root) return root.length;
    if (NOT_A_NAME.has(line[at + 1])) return 0;
  } else {
    if (/[A-Za-z0-9\\]:?$/.test(line.slice(Math.max(0, at - 2), at))) return 0;
    const share = matchAt(SHARE, line, at);
    if (!share) return 0;
    index += share.length;
  }
  scan.readTo(at);
  if (scan.tex) return 0;
  while (index < line.length) {
    if (line[index] === '\\') {
      const { length, ends } = separatorLength(line, index, scan.stars);
      index += length;
      if (ends) break;
      continue;
    }
    const length = nameLength(line, index) || spacedNameLength(line, index, at, scan.stars);
    if (length === 0) break;
    index += length;
  }
  if (!drive && /[{}^]/.test(line[index] ?? '')) return 0;
  return withoutTrailingUnderscores(line, at, index) - at;
}

/** Each stretch of `text` a Windows path keeps as written from its first backslash on, as [from, to). */
export function* windowsPathSpans(text: string): Generator<[number, number]> {
  let scan = new LineScan('');
  let lineStart = 0;
  let lineEnd = -1;
  for (let at = text.indexOf('\\'); at >= 0; ) {
    if (at > lineEnd) {
      lineStart = text.lastIndexOf('\n', at) + 1;
      lineEnd = text.indexOf('\n', at);
      if (lineEnd < 0) lineEnd = text.length;
      scan = new LineScan(text.slice(lineStart, lineEnd));
    }
    const length = windowsPathLength(scan, at - lineStart);
    if (length > 0) yield [at, at + length];
    // An escape's own character starts nothing.
    at = text.indexOf('\\', at + (length || (text[at + 1] === '\\' ? 2 : 1)));
  }
}

/** Where the path [from, to) of `text` ends as a link's destination, `[text](C:\…)`: before the `)` closing the link. */
function destinationEnd(text: string, from: number, to: number): number {
  let before = DRIVE.test(text.slice(Math.max(0, from - 3), from)) ? from - 3 : from - 1;
  while (before > 0 && /\s/.test(text[before])) before -= 1;
  if (text[before] !== '(' || text[before - 1] !== ']') return to;
  let depth = 0;
  for (let index = from; index < to; index += 1) {
    if (text[index] === '\\') index += 1;
    else if (text[index] === '(') depth += 1;
    else if (text[index] === ')') {
      if (depth === 0) return index;
      depth -= 1;
    }
  }
  return to;
}

/** `text` with each Windows path's characters as letters, for scans of its Markdown syntax. */
export function maskWindowsPaths(text: string): string {
  if (!text.includes('\\')) return text;
  let masked = '';
  let last = 0;
  for (const [from, to] of windowsPathSpans(text)) {
    const end = destinationEnd(text, from, to);
    masked += text.slice(last, from) + 'x'.repeat(end - from);
    last = end;
  }
  return masked + text.slice(last);
}

/** Where the Windows path that `at` of `text` is in, or right after, ends; -1: no path reaches it. */
export function windowsPathEnd(text: string, at: number): number {
  const lineStart = text.lastIndexOf('\n', at - 1) + 1;
  let lineEnd = text.indexOf('\n', at);
  if (lineEnd < 0) lineEnd = text.length;
  for (const [from, to] of windowsPathSpans(text.slice(lineStart, lineEnd))) {
    if (lineStart + from > at) break;
    if (lineStart + to >= at) {
      const end = destinationEnd(text, lineStart + from, lineStart + to);
      if (end >= at) return end;
    }
  }
  return -1;
}

function pathLengths(line: string): Map<number, number> {
  return new Map(Array.from(windowsPathSpans(line), ([from, to]) => [from, to - from]));
}

/** The line windowsPathLengthAt read last: a text's backslashes are asked for one after another. */
let lastLine = { source: '', start: 0, end: -1, lengths: new Map<number, number>() };

/** The length of the Windows path text whose first backslash is at `at` of `source`; 0: none starts there. */
export function windowsPathLengthAt(source: string, at: number): number {
  if (at < lastLine.start || at > lastLine.end || source !== lastLine.source) {
    const start = source.lastIndexOf('\n', at) + 1;
    const end = source.indexOf('\n', at);
    const line = source.slice(start, end < 0 ? source.length : end);
    lastLine = { source, start, end: start + line.length, lengths: pathLengths(line) };
  }
  return lastLine.lengths.get(at - lastLine.start) ?? 0;
}
interface TokenizePoint {
  _index: number;
  _bufferIndex: number;
}

/** What a construct of ours uses of micromark's tokenizer. */
export interface TokenizeContext {
  now(): TokenizePoint;
  sliceSerialize(token: { start: TokenizePoint; end: TokenizePoint }): string;
}
export type State = (code: number | null) => State | undefined;
export interface Effects {
  enter(type: string): unknown;
  exit(type: string): unknown;
  consume(code: number | null): void;
}

/** Each tokenizer's chunks (a line's text each) read for paths: where one starts, and its length. */
const readChunks = new WeakMap<TokenizeContext, Map<number, Map<number, number>>>();

function chunkPathLengths(context: TokenizeContext, at: TokenizePoint): Map<number, number> {
  let chunks = readChunks.get(context);
  if (!chunks) {
    chunks = new Map();
    readChunks.set(context, chunks);
  }
  let lengths = chunks.get(at._index);
  if (!lengths) {
    lengths = pathLengths(
      context.sliceSerialize({
        start: { ...at, _bufferIndex: 0 },
        end: { ...at, _bufferIndex: Number.POSITIVE_INFINITY },
      })
    );
    chunks.set(at._index, lengths);
  }
  return lengths;
}

function tokenizeWindowsPath(this: TokenizeContext, effects: Effects, ok: State, nok: State): State {
  const now = this.now();
  let left = 0;
  const inside: State = (code) => {
    if (left === 0) {
      effects.exit('data');
      return ok(code);
    }
    left -= 1;
    effects.consume(code);
    return inside;
  };
  return (code) => {
    left = chunkPathLengths(this, now).get(Math.max(0, now._bufferIndex)) ?? 0;
    if (left === 0) return nok(code);
    effects.enter('data');
    return inside(code);
  };
}

const BACKSLASH = 92;

/** A link's whole destination that is a Windows path, its separators not escaped already. */
const PATH_DESTINATION = /^(?:[A-Za-z]:\\|\\\\[^\\])(?!.*\\\\)/;

/** What the destination handler uses of mdast-util-from-markdown's compiler. */
interface CompileContext {
  readonly stack: ReadonlyArray<{ url?: string }>;
  resume(): string;
  sliceSerialize(token: unknown): string;
}

function exitDestination(this: CompileContext, token: unknown) {
  const read = this.resume();
  const written = this.sliceSerialize(token);
  const node = this.stack[this.stack.length - 1];
  node.url = PATH_DESTINATION.test(written) ? decodeString(written.replaceAll('\\', '\\\\')) : read;
}

/** Remark plugin: a Windows path is text in prose, no escape or emphasis in it, and keeps its backslashes as a link's
 *  or an image's destination. Titles, code and math are other content and keep their own reading. */
export function readWindowsPathsAsText(this: { data(): object }) {
  const data = this.data() as { micromarkExtensions?: unknown[]; fromMarkdownExtensions?: unknown[] };
  data.micromarkExtensions ??= [];
  data.micromarkExtensions.push({ text: { [BACKSLASH]: { name: 'windowsPath', tokenize: tokenizeWindowsPath } } });
  data.fromMarkdownExtensions ??= [];
  data.fromMarkdownExtensions.push({
    exit: { resourceDestinationString: exitDestination, definitionDestinationString: exitDestination },
  });
}

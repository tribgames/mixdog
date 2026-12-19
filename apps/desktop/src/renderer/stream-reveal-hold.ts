/**
 * Where a streamed reply may stop painting.
 *
 * The live row paints a prefix of the received text. A prefix that ends
 * inside an unfinished markdown construct paints its raw syntax (a lone list
 * marker, a backtick, `[`, `**`, a half table row), so the cut is held back to
 * the start of that construct and the construct appears whole once the cut
 * passes its end:
 *
 * - Lines that appear whole: a heading, a table row (a line starting with a
 *   pipe, a header whose delimiter row follows, any line under a delimiter
 *   row), a fence line, and every line inside a fenced code block, so code
 *   reveals line by line and a possible closing fence never shows half typed.
 *   A table header waits for its delimiter row and both appear together.
 * - A line that is only a list marker (task box included) or a quote marker
 *   shows with the first glyph after it.
 * - Inline: an image until its `](…)` closes (it paints as one picture).
 *   Code spans, links and emphasis are not held: the streaming healer
 *   (streaming-markdown-heal) closes them in the painted tail and hides a
 *   marker with nothing after it and a link's unfinished destination, so
 *   their words stream like any other and take their style as they show.
 * - While the text still streams, a trailing `!`, `<` or `\` waits for the
 *   character after it.
 *
 * `text` is everything received; only `text.slice(0, cut)` paints, so the
 * characters after the cut serve as lookahead. Settled text (`live` false) is
 * never held at its end.
 *
 * A paced reveal (coding transcript) holds less: a line that is only a list
 * or heading marker, a closing fence still being typed, a table row until
 * its newline arrives (a half row makes the columns jitter sideways) and a
 * table header until its delimiter row is whole;
 * everything else reveals character by character (pacedRevealCeiling,
 * pacedRevealStep).
 */

/** A line longer than this is prose, not a row or heading worth holding. */
const LINE_HOLD_MAX = 400;
const HEADING = /^ {0,3}(?:>[ \t]*)*#{1,6}(?:[ \t]|$)/;
const LIST_MARKER_ONLY = /^[ \t]*(?:>[ \t]*)*(?:[-*+]|\d{1,9}[.)]?)(?:[ \t]+(?:\[(?:[ xX](?:\][ \t]*)?)?)?)?$/;
const LIST_START = /^[ \t]*(?:>[ \t]*)*(?:[-*+]|\d{1,9}[.)])[ \t]/;
const THEMATIC_BREAK = /^[ \t>]*(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$/;
const HTML_BLOCK = /^[ \t>]*<[A-Za-z/!?]/;
const QUOTE_MARKER_ONLY = /^[ \t]*(?:>[ \t]*)+$/;
const FENCE_LINE = /^[ \t>]*(?:`{3,}|~{3,})/;
const FENCE_OPEN = /^[ \t>]*(?:(`{3,})[^`]*|(~{3,}).*)$/;
const DELIMITER_BODY = /^[|:\- \t]+$/;
const CONTAINER_PREFIX = /^[ \t>]*/;
const TRAILING_WAIT = new Set(['!', '<', '\\']);
/** A cell separator (not escaped): the line can head a table. */
const HEADER_PIPE = /(?<!\\)\|/;
const CODE_SPAN = /`+[^`\n]*`+/g;
/** What a delimiter row may look like while it streams in. */
const PARTIAL_DELIMITER = /^[ \t>]*\|?[ \t:|-]*$/;
const TABLE_LOOKBACK_LINES = 64;

/** How far fencedRanges read a growing text: where the first line it has not read whole starts, the fence open there
 *  ('' none), the ranges the lines before gave (an open one's start only), and how far into the last line it settled
 *  what that line is (LastFenceLine). A caller keeps it while the text only grows. */
export interface RevealHoldScan {
  lineStart: number;
  fence: string;
  ranges: number[];
  last: LastFenceLine;
}

/** What the unfinished last line at `start` is for the fences, read up to `read`: `open` names the fence it opens,
 *  `closes` whether it closes the open one; `settled` once nothing after `read` can change that. */
interface LastFenceLine {
  start: number;
  read: number;
  open: string;
  closes: boolean;
  settled: boolean;
}

export function createRevealHoldScan(): RevealHoldScan {
  return { lineStart: 0, fence: '', ranges: [], last: { start: -1, read: 0, open: '', closes: false, settled: false } };
}

const BACKTICK = 96;
const TILDE = 126;

/** Where the line at `from` starts once its quote markers and indentation are left out. */
function afterContainer(text: string, from: number): number {
  let at = from;
  for (let code = text.charCodeAt(at); code === 32 || code === 9 || code === 62; code = text.charCodeAt(at)) at += 1;
  return at;
}

/** `scan.last` gone on through the unfinished line at `start`, read only past where it was settled so far. */
function lastFenceLine(text: string, start: number, scan: RevealHoldScan): LastFenceLine {
  let last = scan.last;
  if (last.start !== start) last = { start, read: start, open: '', closes: false, settled: false };
  if (last.settled || last.read === text.length) return last;
  const head = afterContainer(text, start);
  const marker = text.charCodeAt(head);
  let run = head;
  while (text.charCodeAt(run) === marker) run += 1;
  const isFence = (marker === BACKTICK || marker === TILDE) && run - head >= 3;
  if (!scan.fence) {
    // A backtick fence's info string holds no backtick; a tilde fence's anything.
    if (!isFence) last = { ...last, read: text.length, open: '', settled: run < text.length };
    else if (marker === TILDE || run === text.length)
      last = { ...last, read: text.length, open: text.slice(head, run) };
    else {
      const tick = text.indexOf('`', Math.max(last.read, run));
      last =
        tick >= 0
          ? { ...last, read: text.length, open: '', settled: true }
          : { ...last, read: text.length, open: text.slice(head, run) };
    }
  } else {
    // A closing fence: a run of the open fence's character at least as long, then fence characters and blanks only.
    // Only fence characters and blanks so far, so the line is read again from its run.
    const char = scan.fence.charCodeAt(0);
    let ends = marker === char && run - head >= scan.fence.length;
    for (let at = run, blank = false; ends && at < text.length; at += 1) {
      const code = text.charCodeAt(at);
      if (code === 32 || code === 9) blank = true;
      else if (blank || (code !== BACKTICK && code !== TILDE)) ends = false;
    }
    last = { ...last, read: text.length, closes: ends, settled: !ends };
  }
  scan.last = last;
  return last;
}

/** Content ranges of fenced code blocks, flat [start, end) pairs: from the
 *  line after an opening fence to the start of its closing fence line
 *  (Infinity while unclosed). With `scan` (kept while `text` only grows) the lines read before are not read again;
 *  without, the text is read from its start. */
function fencedRanges(text: string, scan: RevealHoldScan = createRevealHoldScan()): number[] {
  let at = scan.lineStart;
  for (let end = text.indexOf('\n', at); end >= 0; end = text.indexOf('\n', at)) {
    const raw = text.slice(at, end);
    if (!scan.fence) {
      const open = FENCE_OPEN.exec(raw);
      if (open) {
        scan.fence = open[1] ?? open[2];
        scan.ranges = [...scan.ranges, end + 1];
      }
    } else {
      const line = raw.replace(CONTAINER_PREFIX, '');
      if (line.startsWith(scan.fence[0].repeat(scan.fence.length)) && /^[`~]+[ \t]*$/.test(line)) {
        scan.ranges = [...scan.ranges, at];
        scan.fence = '';
      }
    }
    at = end + 1;
  }
  scan.lineStart = at;
  const last = at < text.length ? lastFenceLine(text, at, scan) : null;
  if (!scan.fence) return last?.open ? [...scan.ranges, text.length + 1, Number.POSITIVE_INFINITY] : scan.ranges;
  return last?.closes ? [...scan.ranges, at] : [...scan.ranges, Number.POSITIVE_INFINITY];
}

function insideCode(ranges: number[], at: number): boolean {
  for (let index = 0; index < ranges.length; index += 2) {
    if (at >= ranges[index] && at < ranges[index + 1]) return true;
  }
  return false;
}

function lineEndOf(text: string, from: number): number {
  const end = text.indexOf('\n', from);
  return end < 0 ? text.length : end;
}

function isDelimiterRow(line: string): boolean {
  const body = line.replace(CONTAINER_PREFIX, '').trimEnd();
  return body.includes('|') && body.includes('-') && DELIMITER_BODY.test(body);
}

/** A line that starts another block (heading, list item, fence): it ends a
 *  table instead of continuing it. */
function startsBlock(line: string): boolean {
  return (
    HEADING.test(line) ||
    LIST_START.test(line) ||
    FENCE_LINE.test(line) ||
    THEMATIC_BREAK.test(line) ||
    HTML_BLOCK.test(line)
  );
}

/** Nesting depth of the blockquote a line sits in (its leading `>` markers). */
function quoteDepth(line: string): number {
  const prefixLength = line.length - line.replace(CONTAINER_PREFIX, '').length;
  return line.slice(0, prefixLength).split('>').length - 1;
}

/** A delimiter row sits among the non-blank lines right above `lineStart`
 *  with no other block start between, and in the same quote container. */
function tableAbove(text: string, lineStart: number): boolean {
  const depth = quoteDepth(text.slice(lineStart, lineEndOf(text, lineStart)));
  let end = lineStart - 1;
  for (let count = 0; end > 0 && count < TABLE_LOOKBACK_LINES; count += 1) {
    const start = text.lastIndexOf('\n', end - 1) + 1;
    const line = text.slice(start, end);
    if (!line.trim()) return false;
    if (quoteDepth(line) !== depth) return false;
    if (isDelimiterRow(line)) return true;
    if (startsBlock(line)) return false;
    end = start - 1;
  }
  return false;
}

/** The line at `lineStart` is a table row. */
function tableRow(text: string, lineStart: number, line: string): boolean {
  const body = line.replace(CONTAINER_PREFIX, '');
  if (body.startsWith('|')) return true;
  if (!body.trim()) return false;
  if (startsBlock(line)) return false;
  if (tableAbove(text, lineStart)) return true;
  if (!body.includes('|')) return false;
  const next = lineEndOf(text, lineStart) + 1;
  return next < text.length && isDelimiterRow(text.slice(next, lineEndOf(text, next)));
}

/** Closing parenthesis of a link destination opened at `from` (after `(`),
 *  on the same line; -1 when not received yet. */
function linkClose(text: string, from: number, lineEnd: number): number {
  let depth = 0;
  for (let at = from; at < lineEnd; at += 1) {
    const char = text[at];
    if (char === '\\') at += 1;
    else if (char === '(') depth += 1;
    else if (char === ')') {
      if (depth === 0) return at;
      depth -= 1;
    }
  }
  return -1;
}

/** Start of an image opened in [lineStart, cut) and not closed by `cut`
 *  (outside code spans), or cut. */
function imageHold(text: string, lineStart: number, cut: number, live: boolean): number {
  const lineEnd = lineEndOf(text, lineStart);
  let codeRun = 0;
  let image = -1;
  let depth = 0;
  let at = lineStart;
  while (at < cut) {
    const char = text[at];
    if (char === '`') {
      let run = 1;
      while (at + run < cut && text[at + run] === '`') run += 1;
      if (!codeRun) codeRun = run;
      else if (run === codeRun) codeRun = 0;
      at += run;
      continue;
    }
    if (codeRun) {
      at += 1;
      continue;
    }
    if (char === '\\') {
      at += 2;
      continue;
    }
    if (image < 0) {
      if (char === '!' && text[at + 1] === '[') {
        image = at;
        depth = 1;
        at += 2;
        continue;
      }
    } else if (char === '[') {
      depth += 1;
    } else if (char === ']') {
      depth -= 1;
      if (depth === 0) {
        const next = text[at + 1];
        if (next === undefined && live) break;
        if (next === '(') {
          const close = linkClose(text, at + 2, lineEnd);
          if (close < 0 || close >= cut) break;
          at = close;
        }
        image = -1;
      }
    }
    at += 1;
  }
  return image >= 0 ? image : cut;
}

function tableHeadHold(text: string, at: number, live: boolean, scan?: RevealHoldScan): number {
  if (at <= 0 || (!live && at >= text.length)) return at;
  // The line after the possible header: `at` starts it, or `at` is inside it
  // while it reads as a delimiter row so far.
  const below = text.lastIndexOf('\n', at - 1) + 1;
  if (below === 0) return at;
  const next = text.slice(below, lineEndOf(text, below));
  if (below < at && !(next.includes('-') && PARTIAL_DELIMITER.test(next))) return at;
  const start = text.lastIndexOf('\n', below - 2) + 1;
  const line = text.slice(start, below - 1);
  if (!HEADER_PIPE.test(line.replace(CODE_SPAN, '')) || isDelimiterRow(line)) return at;
  if (insideCode(fencedRanges(text, scan), start) || tableAbove(text, start)) return at;
  if (below >= text.length) return live ? start : at;
  return next.trim() && PARTIAL_DELIMITER.test(next) ? start : at;
}

/** A line that is only a list marker (a task box being typed included). */
const BARE_LIST_MARKER =
  /^[ \t]*(?:>[ \t]*)*(?:(?:[-*+]|\d{1,9}[.)]?)$|(?:[-*+]|\d{1,9}[.)])[ \t]+(?:\[(?:[ xX](?:\][ \t]*)?)?)?$)/;
/** A line that is only heading hashes. */
const BARE_HEADING_MARKER = /^ {0,3}(?:>[ \t]*)*#{1,6}[ \t]*$/;
/** What a closing fence looks like while it is typed. */
const FENCE_BEING_TYPED = /^[ \t>]*(?:`+|~+)$/;

/** Where the line `at` is in starts, looked for at most LINE_HOLD_MAX characters back (-1: further back: a line that
 *  long is no marker, row or fence line). */
function nearLineStart(text: string, at: number): number {
  const floor = Math.max(0, at - LINE_HOLD_MAX - 1);
  for (let back = at - 1; back >= floor; back -= 1) if (text.charCodeAt(back) === 10) return back + 1;
  return floor === 0 ? 0 : -1;
}

/** Where the line at `start` ends, looked for at most LINE_HOLD_MAX characters on (-1: further on). */
function nearLineEnd(text: string, start: number): number {
  const stop = Math.min(text.length, start + LINE_HOLD_MAX + 1);
  for (let at = start; at < stop; at += 1) if (text.charCodeAt(at) === 10) return at;
  return text.length - start <= LINE_HOLD_MAX ? text.length : -1;
}

function pacedHoldStart(text: string, at: number, scan?: RevealHoldScan): number {
  if (at <= 0) return -1;
  const start = nearLineStart(text, at);
  if (start < 0 || start === at) return -1;
  const line = text.slice(start, at);
  if (BARE_LIST_MARKER.test(line) || BARE_HEADING_MARKER.test(line)) return start;
  const lineEnd = nearLineEnd(text, start);
  // A fence line cut short paints its backticks as text: it shows whole (its start tells it).
  const head = text.slice(start, lineEnd < 0 ? start + LINE_HOLD_MAX : lineEnd);
  if ((lineEnd < 0 || at < lineEnd) && FENCE_LINE.test(head)) return start;
  const code = insideCode(fencedRanges(text, scan), start);
  if (code) return FENCE_BEING_TYPED.test(line) ? start : -1;
  if (lineEnd >= 0 && (at < lineEnd || lineEnd >= text.length) && tableRow(text, start, head)) return start;
  return -1;
}

/** Never end inside a surrogate pair. */
function wholeChar(text: string, at: number): number {
  return at > 0 && at < text.length && (text.charCodeAt(at) & 0xfc00) === 0xdc00 ? at - 1 : at;
}

/** How far the paced reveal of live `text` may go: everything but a last
 *  line that is only a marker, a closing fence being typed, a table row
 *  without its newline, or a table header until its delimiter row is whole (it would paint as a pipe paragraph,
 *  then turn into a table). Code lines and heading text stream within their
 *  line; the streaming healer closes their inline syntax. `scan`: a fence scan (createRevealHoldScan) kept while
 *  `text` only grows. */
export function pacedRevealCeiling(text: string, scan?: RevealHoldScan): number {
  const held = pacedHoldStart(text, text.length, scan);
  return wholeChar(text, tableHeadHold(text, held === -1 ? text.length : held, true, scan));
}

/** `size` characters on from `from`, never past `ceiling` nor ending inside
 *  a surrogate pair (on past it when stopping before it would take nothing). */
function charStep(text: string, from: number, ceiling: number, size: number): number {
  const cut = Math.min(from + size, ceiling);
  const end = wholeChar(text, cut);
  return end > from ? end : Math.min(ceiling, cut + 1);
}

/** End of one paced reveal step of `size` characters from `from`: it never
 *  stops on a line that is only a marker or a fence being typed (it stops
 *  before that line, or steps on past it). */
export function pacedRevealStep(
  text: string,
  from: number,
  ceiling: number,
  size: number,
  scan?: RevealHoldScan
): number {
  let end = charStep(text, from, ceiling, size);
  for (let held = pacedHoldStart(text, end, scan); held !== -1; held = pacedHoldStart(text, end, scan)) {
    if (held > from) return held;
    if (end >= ceiling) return ceiling;
    end = charStep(text, end, ceiling, size);
  }
  return end;
}

/** A word longer than this is cut inside it: a URL or a run of code. */
const WORD_MAX = 24;
/** Scripts written without spaces between words: any character starts or ends one. */
const UNSPACED_SCRIPT = /[\u2e80-\u2fff\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff\uff00-\uffef]/;
const SPACE = /\s/;

function wordBoundary(text: string, at: number): boolean {
  const before = text[at - 1] ?? ' ';
  const after = text[at] ?? ' ';
  return SPACE.test(before) || SPACE.test(after) || UNSPACED_SCRIPT.test(before) || UNSPACED_SCRIPT.test(after);
}

/** Where a paced step from `from` that would end at `end` ends on a word boundary, so a word never grows a letter at a
 *  time and jumps to the next line once it no longer fits (prose keeps words whole when it wraps): on at the end of the
 *  word `end` is in, when that end is within WORD_MAX and before `ceiling`; else, while the text still `streams` and that
 *  word runs to the ceiling, back at its start when that is past `from`. */
export function pacedWordEnd(text: string, from: number, end: number, ceiling: number, streams: boolean): number {
  // The end of the received text is a boundary once nothing more comes, or when what is before it ends a word.
  const boundary = (at: number) =>
    at < text.length
      ? wordBoundary(text, at)
      : !streams || SPACE.test(text[at - 1] ?? ' ') || UNSPACED_SCRIPT.test(text[at - 1] ?? '');
  if (end <= from || end >= ceiling || boundary(end)) return end;
  for (let at = end + 1; at <= Math.min(ceiling, end + WORD_MAX); at += 1) if (boundary(at)) return at;
  if (!streams) return end;
  for (let at = end - 1; at > from && at > end - WORD_MAX; at -= 1) if (boundary(at)) return at;
  return end;
}

/** The furthest cut at or before `cut` that paints no unfinished construct of
 *  `text`. */
export function revealHold(text: string, cut: number, live: boolean, scan?: RevealHoldScan): number {
  return tableHeadHold(text, lineHold(text, cut, live, scan), live, scan);
}

function lineHold(text: string, cut: number, live: boolean, scan?: RevealHoldScan): number {
  if (cut <= 0) return 0;
  if (cut >= text.length && !live) return text.length;
  const lineStart = text.lastIndexOf('\n', cut - 1) + 1;
  if (lineStart === cut) return cut;
  if (insideCode(fencedRanges(text, scan), lineStart)) return lineStart;
  const lineEnd = lineEndOf(text, lineStart);
  const line = text.slice(lineStart, lineEnd);
  const prefix = text.slice(lineStart, cut);
  if (FENCE_LINE.test(prefix)) return lineStart;
  if (LIST_MARKER_ONLY.test(prefix) || QUOTE_MARKER_ONLY.test(prefix)) return lineStart;
  if (line.length <= LINE_HOLD_MAX && (HEADING.test(prefix) || tableRow(text, lineStart, line))) return lineStart;
  let hold = imageHold(text, lineStart, cut, live);
  if (live && cut === text.length && hold === cut && TRAILING_WAIT.has(text[cut - 1])) hold = cut - 1;
  return hold;
}

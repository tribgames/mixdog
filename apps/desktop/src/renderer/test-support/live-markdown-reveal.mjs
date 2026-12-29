import assert from 'node:assert/strict';
import React, { act } from 'react';
import { LiveParseBudget } from '../live-parse-budget';
import { parseMarkdownToHast } from '../markdown-ast';
import { LiveMarkdownDocument } from '../markdown-document';
import { MarkdownDocumentView } from '../MarkdownDocumentView';
import { isPendingLocalPathMention } from '../markdown-plugins';
import { syncMarkdownParser } from '../markdown-worker-client';

/* I2's oracle. What a streamed reply shows is compared character by character from one moment to the next, by the DOM
 * alone (no healing, no parse of the reply): a character that showed must show again, in the same order (one an escape
 * showed may show again as that escape written, its backslash before it). The only changes allowed are:
 * - white space outside code blocks: Markdown collapses it, and it is not compared;
 * - in a code block (`pre`) every character counts, white space and line breaks at its end included;
 * - outside code, a Markdown syntax character may go only as the structure it writes forms: the shown character next to
 *   it gains that element (or, shown as written before, now shows parsed into it), or that element appears between its
 *   neighbours (SYNTAX). `*` `_` emphasis, a list item or a
 *   rule; `~` strikethrough or a fence; `` ` `` code; `[` `]` a link (an inert one too), an image or a task box; `(` `)`
 *   a link or an image, `)` also an item number; `<` `>` an autolink (its link next to them), `>` also a quote; `#` `=` a
 *   heading; `|` `:`
 *   a table cell; `-` a list item, a cell, a heading or a rule; `+` a list item; `!` an image; a backslash the punctuation
 *   it escapes, showing in its place. An item number (digits after a line break or a block's start, then `.` or `)`)
 *   goes with its list item; a number with a space after it is no item number and stays;
 * - a link's destination and title, shown as written after `](` to the closing parenthesis, go only when the link forms
 *   with a destination (an `a` with an href) or the image appears; an image's whole source `![…](…)` goes only when the
 *   image appears. A URL or a title without its link stays.
 * - DISCARDED CELLS: what a row showed as written past the cells its table's head declares goes when that table forms
 *   (the reply's own Markdown drops it): a character that showed as written or in no cell, on the source line of a
 *   character that now shows in its row's last cell, after it and after a cell or a `|`.
 * Nothing else may go, and no picture, rule or task box that showed. */
const SYNTAX = {
  '*': ['strong', 'em', 'li', 'hr'],
  _: ['strong', 'em', 'hr'],
  '~': ['del', 'pre'],
  '`': ['code', 'pre'],
  '[': ['a', 'img', 'input'],
  ']': ['a', 'img', 'input'],
  '(': ['a', 'img'],
  ')': ['a', 'img', 'li'],
  '<': ['autolink'],
  '>': ['autolink', 'blockquote'],
  '#': ['h'],
  '=': ['h'],
  '|': ['cell'],
  ':': ['cell'],
  '-': ['li', 'cell', 'h', 'hr'],
  '+': ['li'],
  '!': ['img'],
  '\\': ['escape'],
};
const DESTINATION = ['href', 'img'];
/** The ASCII punctuation a backslash escapes. */
const ESCAPABLE = /^[!-/:-@[-`{-~]$/;
const ELEMENTS = {
  STRONG: 'strong',
  B: 'strong',
  EM: 'em',
  I: 'em',
  DEL: 'del',
  S: 'del',
  CODE: 'code',
  PRE: 'pre',
  LI: 'li',
  BLOCKQUOTE: 'blockquote',
  H1: 'h',
  H2: 'h',
  H3: 'h',
  H4: 'h',
  H5: 'h',
  H6: 'h',
  TH: 'cell',
  TD: 'cell',
};
const OBJECTS = { IMG: 'img', HR: 'hr', INPUT: 'input' };
const EMPTY_SHOWS = new Set(['li', 'blockquote', 'cell', 'h']);
/** Text shown as written, before a parse placed it. */
const RAW = ['markdown-source', 'markdown-plain', 'markdown-code-fallback'];
const BLOCKS = new Set(['P', 'LI', 'DIV', 'TD', 'TH', 'TR', 'PRE', 'UL', 'OL', 'BLOCKQUOTE', 'TABLE', 'HEADER']);
for (let level = 1; level <= 6; level += 1) BLOCKS.add(`H${level}`);

/** What `element` shows, in order: each character (white space only in code blocks) with the elements it sits in, the
 *  source line it shows on (`line`: a line break or block starts the next) and the table cell it shows in (`cell`: its
 *  row, and whether it is that row's last), and each image, rule and task box as an object. */
export function shownOf(element) {
  const shown = [];
  let gap = true;
  let blocks = 0;
  let line = 0;
  let rows = 0;
  const walk = (node, kinds, block, cell) => {
    if (node.nodeType === 3) {
      const pre = kinds.includes('pre');
      const code = pre || kinds.includes('code');
      const raw = kinds.includes('raw');
      for (const ch of node.data) {
        if (ch === '\r') continue;
        if (ch === '\n') line += 1;
        if (!pre && /\s/.test(ch)) {
          gap = true;
          continue;
        }
        shown.push({ ch, pre, code, raw, kinds, block, gap, line, cell });
        gap = false;
      }
      return;
    }
    if (node.tagName === 'BR') line += 1;
    if (node.tagName === 'TR') rows += 1;
    if (node.tagName === 'TD' || node.tagName === 'TH')
      cell = { row: rows, last: node === node.parentElement?.lastElementChild };
    if (node.nodeType !== 1 || node.hasAttribute('hidden')) return;
    const object = OBJECTS[node.tagName];
    if (object) {
      shown.push({ ch: '', object, kinds, block, gap: true });
      gap = true;
      return;
    }
    let inner = kinds;
    if (ELEMENTS[node.tagName]) inner = [...inner, ELEMENTS[node.tagName]];
    if (RAW.some((name) => node.classList.contains(name))) inner = [...inner, 'raw'];
    // A list item, quote, cell or heading with no text yet still draws: it shows as an object.
    if (EMPTY_SHOWS.has(ELEMENTS[node.tagName]) && !node.textContent.trim() && !node.querySelector('img, hr, input')) {
      shown.push({ ch: '', object: ELEMENTS[node.tagName], kinds: inner, block, gap: true });
      gap = true;
      return;
    }
    // A link without its destination yet shows inert, as a pending link.
    if (node.tagName === 'A' || node.classList.contains('markdown-link-pending')) {
      inner = [...inner, 'a', ...(node.getAttribute('href') ? ['href'] : [])];
    }
    if (!BLOCKS.has(node.tagName)) {
      for (const child of node.childNodes) walk(child, inner, block, cell);
      return;
    }
    blocks += 1;
    line += 1;
    const own = blocks;
    gap = true;
    for (const child of node.childNodes) walk(child, inner, own, cell);
    gap = true;
  };
  walk(element, [], 0, null);
  markSyntax(shown);
  return shown;
}

/** Marks what each character outside code may go with (`writes`). */
function markSyntax(shown) {
  const prose = (entry) => entry && !entry.object && !entry.code;
  const next = (index) =>
    prose(shown[index + 1]) && !shown[index + 1].gap && shown[index + 1].block === shown[index].block ? index + 1 : -1;
  for (const entry of shown) if (prose(entry) && SYNTAX[entry.ch]) entry.writes = SYNTAX[entry.ch];
  // Item numbers.
  for (let index = 0; index < shown.length; index += 1) {
    if (!prose(shown[index]) || !shown[index].gap || !/\d/.test(shown[index].ch)) continue;
    let end = index;
    while (next(end) >= 0 && /\d/.test(shown[end + 1].ch)) end += 1;
    if (next(end) < 0 || !'.)'.includes(shown[end + 1].ch)) continue;
    for (let at = index; at <= end + 1; at += 1) shown[at].writes = ['li'];
  }
  // Destinations (and their titles), from `](` to the parenthesis closing them, as far as they came in their block.
  const destinationEnd = (open) => {
    let depth = 0;
    let at = open;
    for (; at < shown.length && prose(shown[at]) && shown[at].block === shown[open].block; at += 1) {
      if (shown[at].ch === '(') depth += 1;
      else if (shown[at].ch === ')' && --depth === 0) return at + 1;
    }
    return at;
  };
  for (let index = 0; index < shown.length; index += 1) {
    if (shown[index].ch !== ']' || !prose(shown[index]) || next(index) < 0 || shown[index + 1].ch !== '(') continue;
    const end = destinationEnd(index + 1);
    for (let at = index + 2; at < end; at += 1) shown[at].writes = DESTINATION;
  }
  // Images, whole.
  for (let index = 0; index < shown.length; index += 1) {
    if (shown[index].ch !== '!' || !prose(shown[index]) || next(index) < 0 || shown[index + 1].ch !== '[') continue;
    let end = index + 1;
    while (end < shown.length && prose(shown[end]) && shown[end].block === shown[index].block && shown[end].ch !== ']')
      end += 1;
    if (shown[end]?.ch === ']') end = next(end) >= 0 && shown[end + 1].ch === '(' ? destinationEnd(end + 1) : end + 1;
    for (let at = index; at < end; at += 1) shown[at].writes = ['img'];
  }
}

const count = (entry, kind) => (entry ? entry.kinds.filter((each) => each === kind).length : 0);

/** Whether `before[index]`, gone from `after`, went as the structure it writes formed there; `match`: where each kept
 *  character of `before` shows in `after`, `matched`: those places. */
function formed(before, after, match, matched, index) {
  let previous = index - 1;
  while (previous >= 0 && match[previous] < 0) previous -= 1;
  let following = index + 1;
  while (following < before.length && match[following] < 0) following += 1;
  const from = previous >= 0 ? match[previous] : -1;
  const to = following < before.length ? match[following] : after.length;
  // What shows right after where it stood, when it is new.
  const fresh = matched.has(from + 1) ? undefined : after[from + 1];
  return before[index].writes.some((kind) => {
    if (kind === 'escape') return ESCAPABLE.test(after[from + 1]?.ch ?? '');
    // A bare URL may link before its brackets close: they go as the autolink takes it.
    if (kind === 'autolink') return count(after[from], 'href') > 0 || count(after[to], 'href') > 0;
    const objects = (list, start, end) => list.slice(start + 1, end).filter((entry) => entry.object === kind).length;
    if (objects(after, from, to) > objects(before, previous, following)) return true;
    if (fresh && (fresh.object === kind || count(fresh, kind) > 0)) return true;
    // A quote's `>` shown as written goes once its line shows in the quote.
    if (kind === 'blockquote' && before[index].raw && [from, to].some((is) => count(after[is], kind) > 0)) return true;
    // The character next to it takes the element: one more of it around it than before, or the text it stood in as
    // written parsed into it.
    return [
      [previous, from],
      [following, to],
    ].some(([was, is]) => {
      if (was < 0 || was >= before.length || count(after[is], kind) === 0) return false;
      return before[was].raw || count(after[is], kind) > count(before[was], kind);
    });
  });
}

/** Whether `before[index]`, gone from `after`, is a DISCARDED CELL: it showed as written or in no cell, the kept
 *  character before it on its source line now shows in its row's last cell, and a column separator showed between them
 *  (`before[index]` itself, or before it): a `|`, not escaped, shown as written or in no cell. */
function discardedCell(before, after, match, index) {
  const loose = (entry) => !entry.cell || entry.raw;
  if (!loose(before[index])) return false;
  let previous = index - 1;
  while (previous >= 0 && match[previous] < 0) previous -= 1;
  if (previous < 0 || before[previous].line !== before[index].line || after[match[previous]].cell?.last !== true)
    return false;
  for (let at = previous + 1; at <= index; at += 1) {
    if (before[at].ch === '|' && loose(before[at]) && before[at - 1]?.ch !== '\\') return true;
  }
  return false;
}

/** Where in `before` (shownOf) a character goes from `after` other than as allowed; -1: none. */
function lostFrom(before, after) {
  const match = new Array(before.length).fill(-1);
  const same = (a, b) => a.ch === b.ch && a.object === b.object;
  // What stayed as it was at either end matches as it stands.
  let head = 0;
  while (head < before.length && head < after.length && same(before[head], after[head])) match[head] = head++;
  let last = before.length;
  let lastAfter = after.length;
  while (last > head && lastAfter > head && same(before[last - 1], after[lastAfter - 1])) match[--last] = --lastAfter;
  // Between those, what may not go shows again in order; then what may go shows again right where it stood, after what
  // showed before it, or right after a backslash there: shown from an escape, it shows again as that escape, written.
  let at = head;
  for (let index = head; index < last; index += 1) {
    const entry = before[index];
    if (entry.object || entry.writes) continue;
    let found = at;
    while (found < lastAfter && (after[found].object || after[found].ch !== entry.ch)) found += 1;
    if (found === lastAfter) continue;
    match[index] = found;
    at = found + 1;
  }
  const matched = new Set(match);
  at = head;
  for (let index = head; index < last; index += 1) {
    if (match[index] >= 0) {
      at = match[index] + 1;
      continue;
    }
    if (!before[index].writes) continue;
    // Only text shown as written again (no parse placing it) and on one line: the backslash, then the same punctuation.
    const slash =
      at + 1 < lastAfter &&
      !matched.has(at) &&
      !before[index].raw &&
      ESCAPABLE.test(before[index].ch) &&
      before[index - 1]?.ch !== '\\' &&
      after[at].ch === '\\' &&
      after[at].raw &&
      !after[at].code &&
      after[at + 1].ch === before[index].ch &&
      after[at + 1].raw &&
      !after[at + 1].code &&
      !after[at + 1].gap &&
      after[at + 1].line === after[at].line;
    const place = slash ? at + 1 : at;
    if (place < lastAfter && !matched.has(place) && after[place].ch === before[index].ch && !after[place].object) {
      if (slash) matched.add(at);
      matched.add(place);
      match[index] = place;
      at = place + 1;
    }
  }
  for (let index = 0; index < before.length; index += 1) {
    if (before[index].object || match[index] >= 0) continue;
    const went = before[index].writes && formed(before, after, match, matched, index);
    if (!went && !discardedCell(before, after, match, index)) return index;
  }
  // No picture, rule or task box goes.
  for (const kind of Object.values(OBJECTS)) {
    const objects = (list) => list.filter((entry) => entry.object === kind).length;
    if (objects(after) < objects(before)) return before.findLastIndex((entry) => entry.object === kind);
  }
  return -1;
}

const textOf = (shown, from = 0, to = shown.length) =>
  shown
    .slice(Math.max(0, from), to)
    .map((entry) => entry.ch)
    .join('');

/** Asserts that `after` keeps all `before` showed. */
export function assertKept(before, after, when) {
  const lost = lostFrom(before, after);
  assert.equal(
    lost,
    -1,
    `${when}: took back ${JSON.stringify(textOf(before, lost, lost + 1))} after …${JSON.stringify(textOf(before, lost - 40, lost))}, ` +
      `before …${JSON.stringify(textOf(before, lost + 1, lost + 40))}, now showing …${JSON.stringify(textOf(after, after.length - 80))}`
  );
}

export const shownTextOf = (shown) => textOf(shown);

/** The letters and digits of `text`, in order. */
export const lettersOf = (text) => (String(text).match(/[\p{L}\p{N}]/gu) ?? []).join('');

/** How many of `needle`'s characters show, in order, in `hay`. */
export function lettersShown(needle, hay) {
  let at = 0;
  for (let index = 0; index < hay.length && at < needle.length; index += 1) if (hay[index] === needle[at]) at += 1;
  return at;
}

function hastLetters(node, out) {
  if (node.type === 'text') out.push(lettersOf(node.value ?? ''));
  for (const child of node.children ?? []) hastLetters(child, out);
  return out;
}

const FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const DELIMITER_ROW = /^ {0,3}\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;
const PARTIAL_DELIMITER_ROW = /^ {0,3}\|?[\s:|-]*$/;

/** Whether `text` ends inside a fenced code block. */
function endsInFence(text) {
  let open = null;
  for (const line of text.split('\n')) {
    const fence = FENCE.exec(line);
    if (!fence) continue;
    if (!open) {
      if (fence[1][0] !== '`' || !fence[2].includes('`')) open = fence[1];
    } else if (fence[1][0] === open[0] && fence[1].length >= open.length && !fence[2].trim()) open = null;
  }
  return open !== null;
}

/** Whether `line` can head a table: it starts with a `|`, or holds one outside inline code and not escaped. */
const cellPipe = (line) => /^ {0,3}\|/.test(line) || /(?<!\\)\|/.test(line.replace(/`+[^`\n]*`+/g, ''));

/** How many cells `line` splits into at its unescaped pipes, an empty first and last aside. */
function cellCount(line) {
  const cells = line.trim().split(/(?<!\\)\|/);
  if (cells[0].trim() === '') cells.shift();
  if (cells.length && cells[cells.length - 1].trim() === '') cells.pop();
  return cells.length;
}

/** Where in `block` (the text after the reply's last blank line) a link or image still open at its end starts: the
 *  image's `!`, or the `(` its destination follows; -1: none. */
function openLinkAt(block) {
  let open = -1;
  let depth = 0;
  for (let index = 0; index < block.length; index += 1) {
    if (block[index] === '\\') index += 1;
    else if (block[index] === '[') {
      if (depth === 0) open = index;
      depth += 1;
    } else if (block[index] === ']' && depth > 0 && --depth === 0) {
      if (block[index + 1] === '(') {
        let parens = 0;
        let end = index + 1;
        for (; end < block.length; end += 1) {
          if (block[end] === '(') parens += 1;
          else if (block[end] === ')' && --parens === 0) break;
        }
        if (end === block.length) return block[open - 1] === '!' ? open - 1 : index + 1;
        index = end;
      } else if (index === block.length - 1) return block[open - 1] === '!' ? open - 1 : -1;
      open = -1;
    }
  }
  return open > 0 && block[open - 1] === '!' ? open - 1 : -1;
}

/** Where the part of `text`, a live reply as delivered, that may still wait off screen starts: nothing in a code block;
 *  outside one, the earliest of
 *  - a last line that is only an item number so far (`42`, `3.`): whether it starts a list is not known yet;
 *  - a table head that has not formed: the first of the open block's last two lines (an empty last line aside) that
 *    starts with a `|` or holds one outside inline code and not escaped, no delimiter row above it in that block and
 *    no complete delimiter row with as many cells after it;
 *  - an image open at the open block's end, from its `!`, and a link destination open there, from its `(` (the blank
 *    lines after a paragraph leave it open until the next block starts);
 *  - a last word (after an open code span's or link's opener) the path grammar reads as a path still being written
 *    (`s://e`): it may yet become a file link.
 *  Everything before it is owed: no other text waits. */
function waitingFrom(text) {
  if (endsInFence(text)) return text.length;
  let blank = 0;
  for (const gap of text.matchAll(/\n[ \t]*\n/g)) blank = gap.index + gap[0].length;
  const block = text.slice(blank);
  const cuts = [text.length];
  const lastLine = block.lastIndexOf('\n') + 1;
  if (/^[ \t]*\d{1,9}[.)]?[ \t]*$/.test(block.slice(lastLine))) cuts.push(blank + lastLine);
  const lines = block.split('\n');
  let last = lines.length - 1;
  if (last >= 1 && !lines[last].trim()) last -= 1;
  const delimited = last >= 1 && PARTIAL_DELIMITER_ROW.test(lines[last]) && cellPipe(lines[last - 1]);
  const head = delimited ? last - 1 : last;
  const formed =
    (delimited && DELIMITER_ROW.test(lines[last]) && cellCount(lines[last]) === cellCount(lines[head])) ||
    lines.slice(0, head).some((line) => DELIMITER_ROW.test(line));
  for (let index = head; index <= last && !formed; index += 1) {
    if (!cellPipe(lines[index])) continue;
    cuts.push(blank + lines.slice(0, index).reduce((sum, line) => sum + line.length + 1, 0));
    break;
  }
  // The open block keeps the blank lines after it until the next block starts.
  const body = text.trimEnd();
  let paragraph = 0;
  for (const gap of body.matchAll(/\n[ \t]*\n/g)) paragraph = gap.index + gap[0].length;
  const link = openLinkAt(body.slice(paragraph));
  if (link >= 0) cuts.push(paragraph + link);
  const token = /\S+$/.exec(text);
  if (token && isPendingLocalPathMention(token[0].replace(/^[`[]+/, ''))) cuts.push(token.index);
  return Math.min(...cuts);
}

const owedCache = new Map();
/** The letters and digits a live reply delivered as `text` owes the reader, by a parse of its text alone: all that parse
 *  shows of the text before what may still wait (waitingFrom). */
export function owedLetters(text) {
  const owed = text.slice(0, waitingFrom(text));
  if (!owedCache.has(owed)) owedCache.set(owed, hastLetters(parseMarkdownToHast(owed), []).join(''));
  return owedCache.get(owed);
}

/** A parse budget whose frames a test draws: `frame` starts the next one. */
export function drawnBudget() {
  let next = [];
  let at = 0;
  const budget = new LiveParseBudget(
    (run) => next.push(run),
    () => at
  );
  const frame = () => {
    at += 1;
    const due = next;
    next = [];
    for (const run of due) run();
  };
  return { budget, frame };
}

/** A live reply driven by hand: its parses off the render wait in `pending` until a test answers them, in any order
 *  (`kind`: of a completed `block`, or of the `open` one).
 *  Each delivery and each answer comes in a frame of its own, but for a `shared` budget (drawnBudget), its test's.
 *  `onParse` runs inside each main-thread parse; `shape`: what each parse gives, of its tree. */
export function heldLiveDocument(onParse = () => {}, shape = (root) => root, shared = null) {
  const pending = [];
  const parsedNow = [];
  const hold = (kind) => (text) => new Promise((resolve) => pending.push({ kind, text, resolve }));
  const sync = () => {
    const parse = syncMarkdownParser();
    return (
      parse &&
      ((text) => {
        parsedNow.push(text.length);
        onParse();
        return shape(parse(text));
      })
    );
  };
  const { budget, frame } = shared ?? drawnBudget();
  const doc = new LiveMarkdownDocument(() => {}, { block: hold('block'), open: hold('open'), sync, budget });
  const nextFrame = shared ? () => {} : frame;
  const update = doc.update.bind(doc);
  doc.update = (...delivered) => {
    nextFrame();
    return update(...delivered);
  };
  const answer = async (entry) => {
    pending.splice(pending.indexOf(entry), 1);
    entry.resolve(shape(parseMarkdownToHast(entry.text)));
    await act(async () => {
      await new Promise((resolve) => setImmediate(resolve));
    });
    nextFrame();
  };
  return { doc, pending, parsedNow, answer };
}

export const viewOf = (key, pages) =>
  React.createElement(MarkdownDocumentView, { key, root: pages, fadeTimeline: null, copyControl: () => null });

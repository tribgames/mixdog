const FENCE_LINE = /^ {0,3}(`{3,}|~{3,}|\${2,})(.*)$/;
// A closing fence is a run of its opener's character alone: a fence line with an info string inside the block is content.
const FENCED_BLOCK = /^ {0,3}(([`~])\2{2,})[^\n]*\n[\s\S]*?^ {0,3}\1\2*[ \t]*$/gm;
const INLINE_CODE_SPAN = /`+[^`\n]*`+/g;
// Closes only on a run of exactly its own two `$`; `\$` is TeX inside it.
// Each longer run is taken whole, so a line of `$` is read once.
const INLINE_MATH_SPAN = /(?<![\\$])\$\$(?!\$)(?:[^$\n]|\$(?!\$)|\${3,}(?!\$))+?(?<!\$)\$\$(?!\$)/g;
const EMPHASIS_MARKERS = new Set(['*', '_', '~']);
const MARKDOWN_PUNCTUATION = /[!-/:-@[-`{-~\u00a1-\u00bf\u2010-\u2027\u2030-\u205e]/;
const HEALABLE_MARKDOWN_SYNTAX = /[`*_~[]/;

// Display math opens only where nothing after its `$$` holds a `$`: a line
// like `$$a$$` is inline math. The last line still waits for that closing
// run, and paints once its span closes.
function opensMathBlock(marks, rest, last) {
  if (!rest.includes('$')) return true;
  return last && !Array.from(rest.matchAll(/\\.|\$+/g)).some(([run]) => run.length === marks.length && run[0] === '$');
}

/** A scan of a text's fence lines: how far its complete lines were read (`lineStart`, where the next line starts),
 *  the fence open there and where each closed `$$` block spans. A text that continues the one scanned is read on from
 *  there (healStreamingMarkdownTail's `fences`). */
export function createFenceScan() {
  return { lineStart: 0, marker: '', length: 0, start: 0, mathBlocks: [] };
}

/** `scan` gone on through `rawLine`, the line at `lineStart` (`last`: the text's last, maybe unfinished). */
function scanFenceLine(scan, rawLine, lineStart, last) {
  const fence = FENCE_LINE.exec(rawLine.replace(/\r$/, ''));
  if (!fence || !(scan.marker || fence[1][0] !== '$' || opensMathBlock(fence[1], fence[2], last))) return;
  const marks = fence[1];
  if (!scan.marker) {
    scan.marker = marks[0];
    scan.length = marks.length;
    scan.start = lineStart;
  } else if (marks[0] === scan.marker && marks.length >= scan.length && !fence[2].trim()) {
    if (scan.marker === '$') scan.mathBlocks = [...scan.mathBlocks, [scan.start, lineStart + rawLine.length]];
    scan.marker = '';
    scan.length = 0;
  }
}

/** The fence still open at the end of `text`, and where each closed `$$` block spans. `scan` (kept by the caller for a
 *  text that only grows) goes on through the lines completed since; a text shorter than it read is read anew. */
function scanFences(text, scan = createFenceScan()) {
  const source = String(text ?? '');
  if (source.length < scan.lineStart) Object.assign(scan, createFenceScan());
  let lineStart = scan.lineStart;
  for (let lineEnd = source.indexOf('\n', lineStart); lineEnd >= 0; lineEnd = source.indexOf('\n', lineStart)) {
    scanFenceLine(scan, source.slice(lineStart, lineEnd), lineStart, false);
    lineStart = lineEnd + 1;
  }
  scan.lineStart = lineStart;
  const end = { ...scan };
  scanFenceLine(end, source.slice(lineStart), lineStart, true);
  const open = end.marker ? { marker: end.marker, length: end.length, start: end.start } : null;
  return { open, mathBlocks: end.mathBlocks };
}

function trimPartialOpeningFence(text, fence) {
  const lineEnd = text.indexOf('\n', fence.start);
  return lineEnd >= 0 && text.slice(lineEnd + 1).trim() ? text : text.slice(0, fence.start);
}

const TEX_TOKEN = /\\(begin|end)\s*\{([^{}]*)\}|\\[a-zA-Z]+|\\[\s\S]|%[^\n]*|\S/g;

// The closers an unfinished formula still owes: an environment, group or
// `\left` that is open only because the rest has not arrived yet would
// otherwise fail to typeset.
function closeOpenTex(tex) {
  const owed = [];
  let delimiter = false;
  for (const [token, kind, name] of tex.matchAll(TEX_TOKEN)) {
    if (token[0] === '%') continue;
    if (delimiter) {
      delimiter = false;
      continue;
    }
    if (kind === 'begin') owed.push(`\\end{${name}}`);
    else if (kind === 'end') {
      const at = owed.lastIndexOf(`\\end{${name}}`);
      if (at >= 0) owed.length = at;
    } else if (token === '{') owed.push('}');
    else if (token === '}' && owed.at(-1) === '}') owed.pop();
    else if (token === '\\left') {
      owed.push('\\right.');
      delimiter = true;
    } else if (token === '\\right') {
      const at = owed.lastIndexOf('\\right.');
      if (at >= 0) owed.length = at;
      delimiter = true;
    }
  }
  return `${delimiter ? '.' : ''}${owed.reverse().join('')}`;
}

const PENDING_BLOCK_MARKER_LINE = /(?:^|\n)[ \t]*(?:[-+*=_#>~`]+|\$|\d{1,9}[.)]?)[ \t]*$/;

function trimPendingBlockMarker(text) {
  const pending = PENDING_BLOCK_MARKER_LINE.exec(text);
  if (!pending) return text;
  return text.slice(0, pending.index + (pending[0].startsWith('\n') ? 1 : 0));
}

// A last line that may still become the closing fence waits; the line break before it ends a line of the code.
function trimPartialClosingFence(text, fence) {
  const lineStart = text.lastIndexOf('\n') + 1;
  const partial = lineStart > 0 && new RegExp(`^ {0,3}\\${fence.marker}*[ \\t]*$`).test(text.slice(lineStart));
  return partial ? text.slice(0, lineStart) : text;
}

/** The backtick run of the code span still open at the end of `text`: its length (0: none is open) and where it is. */
function openInlineCode(text) {
  let open = 0;
  let openIndex = -1;
  let index = 0;
  while (index < text.length) {
    const character = text[index];
    if (character === '\\') {
      index += 2;
      continue;
    }
    if (character !== '`') {
      index += 1;
      continue;
    }
    let end = index + 1;
    while (end < text.length && text[end] === '`') end += 1;
    const run = end - index;
    if (!open) {
      open = run;
      openIndex = index;
    } else if (run === open) open = 0;
    index = end;
  }
  return { open, openIndex };
}

function closeInlineCode(text, isPendingLocalPath) {
  const { open, openIndex } = openInlineCode(text);
  // An opener with nothing after it yet closes into an empty span, which
  // parses as a literal backtick run that then vanishes into code.
  if (open && (!text.slice(openIndex + open) || isPendingLocalPath?.(text.slice(openIndex + open)))) {
    return text.slice(0, openIndex);
  }
  if (!open) return text;
  // The closing run may have arrived in part.
  const arrived = /`*$/.exec(text)[0].length;
  return text + '`'.repeat(arrived < open ? open - arrived : open);
}

// Math is literal like code: its `_`, `*` and `[` are TeX, never markdown. A span in a line keeps its own marks, the
// punctuation that emphasis around it meets.
function maskCode(text) {
  const blank = (block) => block.replace(/[^\n]/g, ' ');
  const blankWithin = (span) =>
    span.replace(/^([`$]+)(.*?)([`$]*)$/, (_, open, inner, close) => open + ' '.repeat(inner.length) + close);
  let masked = text;
  if (text.includes('$$')) {
    const parts = [];
    let cursor = 0;
    for (const [start, end] of scanFences(text).mathBlocks) {
      parts.push(text.slice(cursor, start), blank(text.slice(start, end)));
      cursor = end;
    }
    parts.push(text.slice(cursor));
    masked = parts.join('');
  }
  return masked
    .replace(FENCED_BLOCK, blank)
    .replace(INLINE_CODE_SPAN, blankWithin)
    .replace(INLINE_MATH_SPAN, blankWithin);
}

function isMarkdownSpace(character) {
  return !character || /\s/.test(character);
}

function isMarkdownPunctuation(character) {
  return Boolean(character) && MARKDOWN_PUNCTUATION.test(character);
}

function scanEmphasisRuns(masked) {
  const runs = [];
  for (let index = 0; index < masked.length; ) {
    const marker = masked[index];
    if (marker === '\\') {
      index += 2;
      continue;
    }
    if (!EMPHASIS_MARKERS.has(marker)) {
      index += 1;
      continue;
    }
    let end = index + 1;
    while (masked[end] === marker) end += 1;
    const length = end - index;
    const at = index;
    const before = index > 0 ? masked[index - 1] : '';
    const after = end < masked.length ? masked[end] : '';
    const beforeSpace = isMarkdownSpace(before);
    const afterSpace = isMarkdownSpace(after);
    const beforePunctuation = isMarkdownPunctuation(before);
    const afterPunctuation = isMarkdownPunctuation(after);
    const left = !afterSpace && (!afterPunctuation || beforeSpace || beforePunctuation);
    const right = !beforeSpace && (!beforePunctuation || afterSpace || afterPunctuation);
    let runLength = length;
    let canOpen = left;
    let canClose = right;
    if (marker === '~') {
      // A single tilde is inert, but at the end it may be half of `~~`.
      runLength = Math.min(length, 2);
      canOpen = left && length >= 2;
      canClose = right && length >= 2;
    } else if (marker === '_') {
      canOpen = left && (!right || beforePunctuation);
      canClose = right && (!left || afterPunctuation);
    }
    // The renderer closes strong text after punctuation with a letter right behind it too (`**50%**입니다`).
    if (marker !== '~' && length === 2 && beforePunctuation && /[\p{L}\p{N}]/u.test(after)) canClose = true;
    runs.push({ marker, length: runLength, canOpen, canClose, at, end });
    index = end;
  }
  return runs;
}

function closeEmphasis(text, maskPaths) {
  const open = [];
  const runs = scanEmphasisRuns(maskPaths(maskCode(text)));
  const last = runs[runs.length - 1];
  for (const run of runs) {
    let length = run.length;
    while (run.canClose && length > 0) {
      const match = open.findLastIndex((opener) => opener.marker === run.marker);
      if (match < 0) break;
      const opener = open[match];
      const used = Math.min(opener.length, length);
      opener.length -= used;
      length -= used;
      open.length = opener.length > 0 ? match + 1 : match;
    }
    // A run ending the text that closed nothing has no content after it yet:
    // it painted as literal `**` until the next token turned it into style.
    if (run === last && run.end === text.length && length === run.length) {
      return closeEmphasis(text.slice(0, run.at), maskPaths);
    }
    if (length > 0 && run.canOpen) open.push({ marker: run.marker, length });
  }
  // Closers go before trailing whitespace: `**word ` closed after the space
  // could not close (a closing run must follow non-space) and stayed literal.
  const body = text.trimEnd();
  let closers = '';
  for (let index = open.length - 1; index >= 0; index -= 1) {
    closers += open[index].marker.repeat(Math.min(open[index].length, 3));
  }
  return closers ? `${body}${closers}${text.slice(body.length)}` : text;
}

function linkDestinationEnd(text, start) {
  let depth = 1;
  let delimiter = '';
  for (let index = start + 1; index < text.length; index += 1) {
    const character = text[index];
    if (character === '\\') {
      index += 1;
      continue;
    }
    if (delimiter) {
      if (character === delimiter) delimiter = '';
      continue;
    }
    if (character === '<' && !text.slice(start + 1, index).trim()) delimiter = '>';
    else if ((character === '"' || character === "'") && /\s/.test(text[index - 1])) delimiter = character;
    else if (character === '(') depth += 1;
    else if (character === ')' && --depth === 0) return index;
  }
  return -1;
}

function healIncompleteLink(text, isPendingLocalPath, maskPaths) {
  const uncoded = maskCode(text);
  const masked = maskPaths(uncoded);
  let open = -1;
  let depth = 0;
  let label = -1;
  for (let index = 0; index < masked.length; index += 1) {
    if (masked[index] === '\\') {
      index += 1;
      continue;
    }
    if (masked[index] === '[') {
      if (depth === 0) open = index;
      depth += 1;
    } else if (masked[index] === ']' && depth > 0 && --depth === 0) {
      label = index;
      if (masked[index + 1] === '(') {
        // A `\)` escapes in a destination, a path or not.
        const end = linkDestinationEnd(uncoded, index + 1);
        if (end < 0) break;
        index = end;
      } else if (index === masked.length - 1) {
        break;
      }
      open = -1;
      label = -1;
    }
  }
  if (open < 0) return text;
  const caption = text.slice(open + 1, label < 0 ? undefined : label);
  // Footnotes and task boxes are not unfinished inline links.
  const linePrefix = text.slice(text.lastIndexOf('\n', open) + 1, open);
  if (
    caption.startsWith('^') ||
    caption.includes('\n\n') ||
    (/^ {0,3}(?:[-+*]|\d+[.)])\s+$/.test(linePrefix) && /^[ xX]?$/.test(caption))
  )
    return text;
  // An image paints as one picture: it waits whole until its destination closes.
  if (open > 0 && masked[open - 1] === '!') return text.slice(0, open - 1);
  const prefix = text.slice(0, open);
  if (label < 0 && isPendingLocalPath?.(caption)) return prefix;
  // Keep link typography from the first label token, including the `]` → `(`
  // boundary. An empty destination is inert in the renderer: a streamed URL
  // must never become clickable before its closing parenthesis arrives.
  return `${prefix}[${closeEmphasis(caption, maskPaths)}${']'.repeat(Math.max(0, depth - 1))}]()`;
}

const PIPE_ROW = /^ {0,3}\|/;
const DELIMITER_ROW = /^ {0,3}\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;
const PARTIAL_DELIMITER_ROW = /^ {0,3}\|?[\s:|-]*$/;

function tableCells(line) {
  const cells = line.trim().split(/(?<!\\)\|/);
  if (cells[0].trim() === '') cells.shift();
  if (cells.length && cells[cells.length - 1].trim() === '') cells.pop();
  return cells.length;
}

// A delimiter row with as many cells as the line it follows makes a table of the two.
function formsTable(line, delimiter) {
  return DELIMITER_ROW.test(delimiter) && hasCellPipe(line) && tableCells(delimiter) === tableCells(line);
}

function trimPendingTableHead(text) {
  let offset = 0;
  for (const blank of text.matchAll(/\n[ \t]*\r?\n/g)) offset = blank.index + blank[0].length;
  const block = text.slice(offset);
  const lines = block.split('\n').map((line) => line.replace(/\r$/, ''));
  // A row that ended with its newline is still the block's last row: the
  // empty line after it is not a (partial) delimiter row.
  let last = lines.length - 1;
  if (last >= 1 && !lines[last].trim()) last -= 1;
  let head = last;
  if (last >= 1 && PARTIAL_DELIMITER_ROW.test(lines[last]) && hasCellPipe(lines[last - 1])) {
    if (formsTable(lines[last - 1], lines[last])) return text;
    // The start of a table's first row reads as a delimiter row under its delimiter row.
    if (last >= 2 && formsTable(lines[last - 2], lines[last - 1])) return text;
    head = last - 1;
  }
  if (!(PIPE_ROW.test(lines[head]) || hasCellPipe(lines[head]))) return text;
  // Rows below a delimiter belong to a table that already formed.
  if (lines.slice(0, head).some((line) => DELIMITER_ROW.test(line))) return text;
  let start = offset;
  for (let index = 0; index < head; index += 1) start += lines[index].length + 1;
  return text.slice(0, start);
}

// A cell separator outside inline code: the line can head a table.
function hasCellPipe(line) {
  return /(?<!\\)\|/.test(line.replace(INLINE_CODE_SPAN, ''));
}

/** `text`, the open end of a streamed reply, with its unfinished syntax closed or held back. What a reader has seen of
 *  it is the renderer's to keep: it shows a parse of this text only where that parse keeps it. `fences`: a fence scan
 *  (createFenceScan) the caller keeps while `text` only grows, so each call reads the lines added since. `maskLiterals`
 *  gives a text with what the renderer reads as no Markdown (paths, `$…$` formulas) blanked to letters: its `_` and `\` are
 *  no syntax. `holdEnd` gives prose without an end that what follows may still turn into something else. */
export function healStreamingMarkdownTail(
  text,
  isPendingLocalPath,
  fences,
  maskLiterals = (source) => source,
  holdEnd = (source) => source
) {
  const source = String(text ?? '');
  let fence = null;
  if (fences) fence = scanFences(source, fences).open;
  else if (/[`~$]/.test(source)) fence = scanFences(source).open;
  if (fence?.marker === '$') {
    // TeX cut mid-command fails to typeset: open math grows by whole lines.
    const shown = trimPartialOpeningFence(source.slice(0, source.lastIndexOf('\n') + 1), fence);
    if (shown.length === fence.start) return shown;
    return `${shown}${closeOpenTex(shown.slice(shown.indexOf('\n', fence.start) + 1))}`;
  }
  if (fence) return trimPartialOpeningFence(trimPartialClosingFence(source, fence), fence);
  const held = holdEnd(source);
  const unmarked = trimPendingBlockMarker(held === source || openInlineCode(source).open ? source : held);
  // A fence the last line closed is open again once that line waits: what follows it stays code, not prose to heal.
  const reopened = unmarked !== source && /[`~]/.test(source.slice(unmarked.length)) ? scanFences(unmarked).open : null;
  if (reopened && reopened.marker !== '$') return trimPartialOpeningFence(unmarked, reopened);
  const value = unmarked.includes('|') ? trimPendingTableHead(unmarked) : unmarked;
  const hasSyntax = HEALABLE_MARKDOWN_SYNTAX.test(value);
  if (!value || (!hasSyntax && !isPendingLocalPath)) return value;
  const healed = hasSyntax
    ? closeEmphasis(
        healIncompleteLink(closeInlineCode(value, isPendingLocalPath), isPendingLocalPath, maskLiterals),
        maskLiterals
      )
    : value;
  // Only an unfinished final token can still grow into a compact file link.
  // Reuse the renderer's path grammar; code and completed links stay intact.
  const tail = isPendingLocalPath ? /\S+$/.exec(maskCode(healed)) : null;
  return tail && isPendingLocalPath(tail[0]) ? healed.slice(0, tail.index) : healed;
}

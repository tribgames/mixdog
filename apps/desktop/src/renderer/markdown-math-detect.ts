const FENCED_MATH_RE = /(?:^|\n)[ \t]*(?:(?:>[ \t]*|(?:[-*+]|\d+[.)])[ \t]+))*(?:`{3,}|~{3,})[ \t]*math(?:\s|$)/;

/** True when `text` can produce a math node under `remark-math` (`singleDollarTextMath: false`) or `rehype-katex`. */
export function containsMarkdownMath(text: string): boolean {
  if (!text) return false;
  if (text.includes('$$')) return true;
  if (!text.includes('math')) return false;
  return FENCED_MATH_RE.test(text);
}

/** What a line that is not finished yet may still grow into a math fence's opening line from: only container markers,
 *  a fence run and the start of `math` so far. */
const MATH_FENCE_SO_FAR = /^[ \t>*+\-\d.)`~]*(?:m(?:a(?:t(?:h)?)?)?)?$/;

/** How far a scan of a growing text read: its length, where its last line starts, whether the text before that line
 *  holds math, and, once the last line can no longer grow into a math fence's opening line, whether it is one (null:
 *  it still can). */
export interface MathScan {
  readonly length: number;
  readonly lineStart: number;
  readonly found: boolean;
  readonly last: boolean | null;
}

/** `containsMarkdownMath(text)` for `text` continuing the text `scan` read (null: none), reading what it adds: a line's
 *  math is told by its start alone, so the last line is read only until that start is settled. */
export function scanMarkdownMath(scan: MathScan | null, text: string): { scan: MathScan; math: boolean } {
  const read = scan ?? { length: 0, lineStart: 0, found: false, last: null };
  let found = read.found || text.slice(Math.max(0, read.length - 1)).includes('$$');
  let lastLine = read.lineStart;
  for (let at = text.indexOf('\n', read.length); at >= 0; at = text.indexOf('\n', at + 1)) lastLine = at + 1;
  let last = lastLine === read.lineStart ? read.last : null;
  if (!found && lastLine > read.lineStart) {
    // The lines completed since: the last line read before is among them.
    const lines = text.slice(read.lineStart, lastLine);
    found = lines.includes('math') && FENCED_MATH_RE.test(lines);
  }
  let math = found || last === true;
  if (!found && last === null) {
    const line = text.slice(lastLine);
    math = line.includes('math') && FENCED_MATH_RE.test(line);
    if (!MATH_FENCE_SO_FAR.test(line)) last = math;
  }
  return { scan: { length: text.length, lineStart: lastLine, found, last }, math };
}

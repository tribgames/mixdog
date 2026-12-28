const FENCED_MATH_RE = /(?:^|\n)[ \t]*(?:(?:>[ \t]*|(?:[-*+]|\d+[.)])[ \t]+))*(?:`{3,}|~{3,})[ \t]*math(?:\s|$)/;

// What may stand right before the opening and right after the closing `$`. A bracket opening after it is a call or a
// substitution (`$(…)`) unless its first letter is prose (`$v$(속도)`).
const BEFORE_FORMULA = /^$|[\s(['"*_~>|:,;-]|[^\0-\x7f]/;
const AFTER_FORMULA = /^(?:$|[\s.,;:!?)\]'"*_~<|-]|[^\0-\x7f]|\([^\0-\x7f])/;
const FORMULA_START = /^(?:[A-Za-z\d\p{Script=Greek}\\([¬±ℂ-ℴ∀-⋿-]|\|(?=.*\|))/u;
const FORMULA_END = /(?:[A-Za-z\d\p{Script=Greek}\p{No})\]}|'!°∅∞ℂ-ℴ]|[_^][*+-]|\\%)$/u;
/** Marks no formula holds, and a backslash that is no TeX: `\d` or `\.` of a regular expression, a path's. */
const NOT_TEX = /["`@#]|\\(?![A-Za-z]{2}|[,;:!{}|%&\\ ])/;
const AMOUNT = /^\d[\d.,]*[kmbt]$/i;
/** `$5, 6 US$`, and `$1 = R$ 5,40`, where the second sign belongs to the next amount. */
const CURRENCY_END = /^\d.*[^A-Za-z](?:US|CA|AU|NZ|HK|NT|SG|MX)$/;
const NEXT_CURRENCY_END = /^\d.*[^A-Za-z][A-Z]{1,3}$/;
const WORD = /[A-Za-z]{4}|(?![A-Za-z\p{Script=Greek}\p{Script=Common}])\p{L}/u;
/** Words, numbers or sentences side by side (`5, was 6`), or a name (`DB_ID`: a bare script takes one letter). */
const PROSE = /[A-Za-z]{2}\s+[\p{L}\d]|[\p{L}\d]\s+[A-Za-z]{2}|\d\s+\d|[.?]\s|_[A-Za-z]{2}/u;
const SINGLE_LETTER = /^\d*[A-Za-z\p{Script=Greek}]$/u;
const NUMBERS = /^[\d\s.,()[\]|!'°·+*/\p{Sm}\p{No}←-⇿-]+$/u;
const OPERATOR = /[-+*/(),|!'_·\p{Sm}\p{No}←-⇿]/u;
/** What makes a run of letters an expression: brackets, commas and bars stand around names too. */
const JOINING_OPERATOR = /[-+*/_·\p{No}←-⇿]|(?!\|)\p{Sm}/u;

/** `tex` outside its braces, a `+` for each group and command (with the capitals one is put before, `\triangle ABC`); null
 *  when its braces or brackets do not pair. */
function outsideBraces(tex: string): string | null {
  let depth = 0;
  const brackets: { open: string; comma: boolean }[] = [];
  let outside = '';
  for (const [token] of tex.matchAll(/\\[A-Za-z]+\s*[A-Z]*|\\.|./gsu)) {
    if (token === '{') depth += 1;
    else if (token === '}') depth -= 1;
    if (depth < 0) return null;
    if (depth > 0) continue;
    if (token === '(' || token === '[') brackets.push({ open: token, comma: false });
    else if (token === ',' && brackets.length > 0) brackets[brackets.length - 1].comma = true;
    else if (token === ')' || token === ']') {
      const bracket = brackets.pop();
      // The other kind closes only a half-open interval.
      if (!bracket || (!bracket.comma && bracket.open !== (token === ')' ? '(' : '['))) return null;
    }
    outside += token[0] === '\\' || token === '}' ? '+' : token;
  }
  return depth === 0 && brackets.length === 0 ? outside : null;
}

/** Whether the `$` at `open` and the next one, at `close`, enclose a formula: they touch it, stand apart from the words
 *  around them, and what is between is a single letter, a number or an expression without words.
 *  Amounts, shell variables and regular expressions use the same sign. Read as a formula, one of those loses its signs
 *  and its meaning; a formula left as text still reads as its source. So whatever is in doubt stays text. */
function isDollarFormula(text: string, open: number, close: number): boolean {
  const before = text.slice(Math.max(0, open - 1), open);
  if (!BEFORE_FORMULA.test(before)) return false;
  const after = text.slice(close + 1, close + 3);
  if (!AFTER_FORMULA.test(after)) return false;
  const tex = text.slice(open + 1, close);
  // Opened inside quotes that end before it closes.
  if (before === "'" && tex.includes(before)) return false;
  if (tex.includes('\n') || !FORMULA_START.test(tex) || !FORMULA_END.test(tex)) return false;
  if (NOT_TEX.test(tex) || AMOUNT.test(tex) || CURRENCY_END.test(tex)) return false;
  if (/^[^\S\t\r\n]\d/.test(after) && NEXT_CURRENCY_END.test(tex)) return false;
  const outside = outsideBraces(tex);
  if (outside === null || WORD.test(outside)) return false;
  if (tex.includes('\\')) return true;
  if (PROSE.test(outside)) return false;
  if (/[\^=<>]/.test(outside) || SINGLE_LETTER.test(tex)) return true;
  if (!/\p{L}/u.test(outside)) return NUMBERS.test(outside);
  return (/[A-Za-z]{2}/.test(outside) ? JOINING_OPERATOR : OPERATOR).test(outside);
}

/** Whether a backslash escapes the character at `at` of `text`. */
function isEscaped(text: string, at: number): boolean {
  let slashes = 0;
  while (text[at - slashes - 1] === '\\') slashes += 1;
  return slashes % 2 === 1;
}

/** The next `$` of `text` from `from` on that no backslash escapes; -1: none. */
function nextDollar(text: string, from: number): number {
  for (let at = text.indexOf('$', from); at >= 0; at = text.indexOf('$', at + 1)) {
    if (!isEscaped(text, at)) return at;
  }
  return -1;
}

/** Where the `$…$` formula whose first `$` is at `at` of `text` has its last one; -1: none starts there. */
export function dollarFormulaEnd(text: string, at: number): number {
  const close = nextDollar(text, at + 1);
  return close >= 0 && isDollarFormula(text, at, close) ? close : -1;
}

/** `text` with the characters between each `$…$` formula's signs as letters, for scans of its Markdown syntax. */
export function maskDollarFormulas(text: string): string {
  let masked = '';
  let last = 0;
  for (let at = nextDollar(text, 0); at >= 0; ) {
    const end = dollarFormulaEnd(text, at);
    if (end >= 0) {
      masked += text.slice(last, at + 1) + 'x'.repeat(end - at - 1);
      last = end;
    }
    at = nextDollar(text, Math.max(at, end) + 1);
  }
  return masked + text.slice(last);
}

/** `text`, the open end of a streamed reply, without a closing `$` it ends on: what comes next may still make the pair
 *  text (`$x$y`, `$1 = R$ 5`). */
export function holdDollarFormula(text: string): string {
  const close = /\$ ?$/.exec(text)?.index ?? 0;
  if (close < 1) return text;
  let open = -1;
  let at = nextDollar(text, text.lastIndexOf('\n', close) + 1);
  for (; at >= 0 && at < close; at = nextDollar(text, at + 1)) open = at;
  return open >= 0 && at === close && isDollarFormula(text, open, close) ? text.slice(0, close) : text;
}

/** How many characters from a `$` on settle whether it closes a formula: itself and the two after it. */
const CLOSING_READ = 3;

/** How far the `$` of a text were read: up to `at`, the last one before it (-1: none), and whether two of them hold math. */
interface DollarScan {
  readonly at: number;
  readonly opener: number;
  readonly found: boolean;
}
const NO_DOLLARS: DollarScan = { at: 0, opener: -1, found: false };

/** `scan` gone on through `text`, which continues what it read. `settled` stops before the first `$` that what comes next
 *  may still read otherwise, for the next text to go on from; `end` reads to the end. */
function scanDollars(scan: DollarScan, text: string): { settled: DollarScan; end: DollarScan } {
  let settled: DollarScan | null = null;
  let { opener, found } = scan;
  for (let at = nextDollar(text, scan.at); at >= 0 && !found; at = nextDollar(text, at + 1)) {
    if (at + CLOSING_READ > text.length) settled ??= { at, opener, found };
    found = text[at + 1] === '$' || (opener >= 0 && isDollarFormula(text, opener, at));
    opener = at;
  }
  const end = { at: text.length, opener, found };
  return { settled: settled ?? end, end };
}

/** Whether `text` may hold a math node under `remark-math` (`singleDollarTextMath: false`), `dollarFormulas` or
 *  `rehype-katex`. Never false where there is one; true also for a formula in code. */
export function containsMarkdownMath(text: string): boolean {
  if (!text) return false;
  if (scanDollars(NO_DOLLARS, text).end.found) return true;
  if (!text.includes('math')) return false;
  return FENCED_MATH_RE.test(text);
}

/** What a line that is not finished yet may still grow into a math fence's opening line from: only container markers,
 *  a fence run and the start of `math` so far. */
const MATH_FENCE_SO_FAR = /^[ \t>*+\-\d.)`~]*(?:m(?:a(?:t(?:h)?)?)?)?$/;

/** How far a scan of a growing text read: its length, where its last line starts, whether the text before that line
 *  holds math, and, once the last line can no longer grow into a math fence's opening line, whether it is one (null:
 *  it still can); and how far its `$` were read. */
export interface MathScan {
  readonly length: number;
  readonly lineStart: number;
  readonly found: boolean;
  readonly last: boolean | null;
  readonly dollars: DollarScan;
}

/** `containsMarkdownMath(text)` for `text` continuing the text `scan` read (null: none), reading what it adds: a line's
 *  math fence is told by its start alone, so the last line is read only until that start is settled. */
export function scanMarkdownMath(scan: MathScan | null, text: string): { scan: MathScan; math: boolean } {
  const read = scan ?? { length: 0, lineStart: 0, found: false, last: null, dollars: NO_DOLLARS };
  const dollars = scanDollars(read.dollars, text);
  let found = read.found || dollars.settled.found;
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
  return {
    scan: { length: text.length, lineStart: lastLine, found, last, dollars: dollars.settled },
    math: math || dollars.end.found,
  };
}

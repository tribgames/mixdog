// A Windows pseudoconsole keeps the screen only, no scrollback. Resized, it wraps its screen anew for itself, lets go of the rows that no
// longer fit at the top, and prints the whole screen again from the first row on. xterm moves its own lines by other rules: a taller or
// wider screen takes lines back out of the scrollback, and the line with the cursor is never wrapped. The printed screen then lands on lines
// the pseudoconsole no longer has, which are lost, or beside lines it still has, which stand twice. So the first row of xterm's screen is
// put on the line the pseudoconsole's first row holds.
import type { IBuffer, IBufferLine, IMarker, Terminal } from '@xterm/xterm';

/** From this Windows build on the pseudoconsole marks wrapped lines, so xterm can wrap them anew. */
const WRAPS_ANEW_BUILD = 21376;
const ALTERNATE_SCREEN_MODES = new Set<number | number[]>([47, 1047, 1049]);

/** A line of text on the screen over all rows it wraps to. */
type Paragraph = {
  /** Its first row, from the top of the screen. */
  row: number;
  /** The width of each character up to its last visible one, or to the cursor. */
  widths: number[];
  /** Characters before the cursor, when the cursor is in it. */
  cursor?: number;
  /** Characters up to its last visible one, or to the cursor: blank ones may follow. */
  shown: number;
};
type Screen = { cols: number; rows: number; paragraphs: Paragraph[] };

const isText = (chars: string) => chars !== '' && chars !== ' ';

function rowWidths(line: IBufferLine, end: number): number[] {
  const widths: number[] = [];
  for (let x = 0; x < end; x += 1) {
    const width = line.getCell(x)?.getWidth() ?? 1;
    if (width > 0) widths.push(width);
  }
  return widths;
}

function textEnd(line: IBufferLine, cols: number): number {
  for (let x = cols - 1; x >= 0; x -= 1) if (isText(line.getCell(x)?.getChars() ?? '')) return x + 1;
  return 0;
}

/** Whether the blanks at the end of a row were printed: the pseudoconsole prints them only on a row it wrapped, and clears them on any other.
 *  It prints up to eight there anyway, and all of those with a look of their own. */
function blanksPrinted(line: IBufferLine, cols: number): boolean {
  for (let x = cols - 1; x >= Math.max(0, cols - 9); x -= 1) {
    const cell = line.getCell(x);
    if (cell?.getChars() !== ' ' || !cell.isAttributeDefault()) return false;
  }
  return true;
}

/** The screen as the pseudoconsole has it: its first row starts a line there, also where xterm's scrollback has the start of it. */
function readScreen(buffer: IBuffer, cols: number, rows: number): Screen {
  const paragraphs: Paragraph[] = [];
  const line = (row: number) => buffer.getLine(buffer.baseY + row);
  // Blank rows a line was wrapped over count as text there: PSReadLine leaves them where it cleared what it had shown.
  const wrapsOn = (row: number) => {
    const at = line(row);
    return at !== undefined && ((row < rows - 1 && line(row + 1)?.isWrapped === true) || blanksPrinted(at, cols));
  };
  let last = buffer.cursorY;
  for (let row = rows - 1; row > last; row -= 1) {
    const at = line(row);
    if (at && (textEnd(at, cols) > 0 || wrapsOn(row))) last = row;
  }
  for (let row = 0; row <= last; row += 1) {
    const at = line(row);
    if (!at) break;
    const visible = textEnd(at, cols);
    let end = visible;
    if (wrapsOn(row)) {
      // A wide character that did not fit left the last column empty.
      const pushed =
        !at.getCell(cols - 1)?.getChars() &&
        line(row + 1)
          ?.getCell(0)
          ?.getWidth() === 2;
      end = pushed ? cols - 1 : cols;
    }
    let paragraph = paragraphs.at(-1);
    const above = row > 0 ? line(row - 1) : undefined;
    if (!paragraph || !(at.isWrapped || (above && blanksPrinted(above, cols)))) {
      paragraph = { row, widths: [], shown: 0 };
      paragraphs.push(paragraph);
    }
    if (row === buffer.cursorY) {
      paragraph.cursor = paragraph.widths.length + rowWidths(at, buffer.cursorX).length;
      end = Math.max(end, buffer.cursorX);
      paragraph.shown = paragraph.cursor;
    }
    if (visible > 0)
      paragraph.shown = Math.max(paragraph.shown, paragraph.widths.length + rowWidths(at, visible).length);
    paragraph.widths.push(...rowWidths(at, end));
  }
  return { cols, rows, paragraphs };
}

/** The rows `paragraph` takes at `cols` columns, and where the cursor stands in them. */
function wrap({ widths, cursor }: Paragraph, cols: number): { height: number; cursor: { x: number; y: number } } {
  const at = { x: 0, y: 0 };
  let place = { ...at };
  for (let index = 0; index < widths.length; index += 1) {
    if (at.x + widths[index] > cols) {
      at.y += 1;
      at.x = 0;
    }
    if (index === cursor) place = { ...at };
    at.x += widths[index];
  }
  if (cursor === widths.length) place = at.x < cols ? { ...at } : { x: 0, y: at.y + 1 };
  return { height: Math.max(at.y, place.y) + 1, cursor: place };
}

/** Where the pseudoconsole's first row is after the resize: `rows` further into `paragraph`. It takes a lower height
 *  after the new width: the last row of the last line, when it is empty, is gone by then. The row with the cursor stays. */
function firstRow(screen: Screen, cols: number, rows: number): { paragraph: number; rows: number } {
  const wrapped = screen.paragraphs.map((paragraph) => wrap(paragraph, cols));
  const heights = wrapped.map(({ height }) => height);
  let total = 0;
  let cursor = 0;
  screen.paragraphs.forEach((paragraph, index) => {
    if (paragraph.cursor !== undefined) cursor = total + wrapped[index].cursor.y;
    total += heights[index];
  });
  let gone = Math.min(cursor, Math.max(0, total - Math.max(rows, screen.rows)));
  if (rows < screen.rows) {
    const last = screen.paragraphs[heights.length - 1];
    const shown = wrap({ ...last, widths: last.widths.slice(0, last.shown) }, cols).height;
    if (cols !== screen.cols && shown < heights[heights.length - 1]) total -= 1;
    gone = Math.max(gone, Math.min(cursor, total - rows));
  }
  let paragraph = 0;
  while (gone >= heights[paragraph] && paragraph < heights.length - 1) {
    gone -= heights[paragraph];
    paragraph += 1;
  }
  return { paragraph, rows: gone };
}

/** What a screen's place in the buffer takes that xterm has no call for. */
type InnerBuffer = { x: number; y: number; lines: { get(index: number): { isWrapped: boolean } | undefined } };
const inner = (term: Terminal) =>
  (term as unknown as { _core: { buffers: { active: InnerBuffer; normal: InnerBuffer } } })._core.buffers;

/** The line at `y` no longer continues the one before it: the pseudoconsole wraps its first row by itself. */
function startLine(buffer: InnerBuffer, y: number): void {
  const line = buffer.lines.get(y);
  if (line) line.isWrapped = false;
}

/** Terminals whose resizes follow the pseudoconsole's. */
const following = new WeakSet<Terminal>();

/** Makes every resize of `term` from here on agree with that of its shell's pseudoconsole. `build`, as the core names it, is the Windows build
 *  that pseudoconsole is of; a shell with none names none, and `term` stays as it is. */
export function followConptyResize(term: Terminal, build: unknown): void {
  if (typeof build !== 'number' || following.has(term)) return;
  following.add(term);
  term.options.windowsPty = { backend: 'conpty', buildNumber: build };
  // An older one marks no wrapped lines, and xterm then leaves them all as they are.
  if (build < WRAPS_ANEW_BUILD) return;
  const resize = term.resize.bind(term);
  const reset = term.reset.bind(term);
  /** The normal screen as a full-screen program left it. The pseudoconsole wraps it anew only once the program has gone. */
  let covered: { screen: Screen; marks: (IMarker | undefined)[]; resized: boolean } | null = null;

  const mark = (row: number) => term.registerMarker(row - term.buffer.active.cursorY) as IMarker | undefined;
  const uncover = () => {
    for (const marker of covered?.marks ?? []) marker?.dispose();
    covered = null;
  };

  /** Resizes to `cols` x `rows` with `screen`, marked at the start of each line, where the pseudoconsole will print it. */
  const resizeScreen = (screen: Screen, marks: (IMarker | undefined)[], cols: number, rows: number) => {
    const { active } = term.buffer;
    const first = firstRow(screen, cols, rows);
    const cursorIn = screen.paragraphs.findIndex(({ cursor }) => cursor !== undefined);
    const top = marks[first.paragraph];
    const shown = active.viewportY < active.baseY ? mark(active.viewportY - active.baseY) : undefined;
    const atEnd = active.viewportY >= active.baseY;
    const conpty = term.options.windowsPty;
    const line = marks[cursorIn];
    // xterm brings the cursor of a full-screen program along to the normal screen.
    if (line && !line.isDisposed) {
      let end = line.line;
      while (active.getLine(end + 1)?.isWrapped) end += 1;
      inner(term).active.y = Math.max(0, Math.min(end - active.baseY, term.rows - 1));
    }
    // The cursor waits on an empty line after its own, which is wrapped like the others then.
    resize(term.cols, active.cursorY + 1);
    resize(term.cols, term.rows + 1);
    inner(term).active.y = active.cursorY + 1;
    resize(cols, term.rows);
    resize(cols, active.cursorY + 1);
    if (top && !top.isDisposed) {
      const last = active.baseY + active.cursorY;
      const start = Math.min(top.line + first.rows, last);
      // xterm fills a screen made higher from the scrollback, where it is not told of a pseudoconsole.
      term.options.windowsPty = {};
      resize(cols, last - start + 1);
      term.options.windowsPty = conpty;
      if (line && !line.isDisposed) {
        const { cursor } = wrap(screen.paragraphs[cursorIn], cols);
        inner(term).active.x = cursor.x;
        inner(term).active.y = Math.max(0, Math.min(line.line + cursor.y - start, rows - 1, term.rows - 1));
      }
    }
    resize(cols, rows);
    if (atEnd) term.scrollToBottom();
    else if (shown && !shown.isDisposed) term.scrollToLine(shown.line);
    shown?.dispose();
  };
  const markScreen = (screen: Screen) => screen.paragraphs.map(({ row }) => mark(row));

  term.resize = (cols, rows) => {
    const { active } = term.buffer;
    if (cols === term.cols && rows === term.rows) {
      resize(cols, rows);
      return;
    }
    if (active.type === 'alternate') {
      const top = covered?.marks[0];
      if (covered) covered.resized = true;
      if (cols !== term.cols && top && !top.isDisposed) startLine(inner(term).normal, top.line);
      resize(cols, rows);
      return;
    }
    const screen = readScreen(active, term.cols, term.rows);
    const marks = markScreen(screen);
    if (cols !== term.cols) startLine(inner(term).active, active.baseY);
    resizeScreen(screen, marks, cols, rows);
    for (const marker of marks) marker?.dispose();
  };
  term.reset = () => {
    uncover();
    reset();
  };

  term.parser.registerEscHandler({ final: 'c' }, () => {
    uncover();
    return false;
  });
  term.parser.registerCsiHandler({ prefix: '?', final: 'h' }, (params) => {
    const { active } = term.buffer;
    if (active.type !== 'normal' || !params.some((mode) => ALTERNATE_SCREEN_MODES.has(mode))) return false;
    uncover();
    const screen = readScreen(active, term.cols, term.rows);
    covered = { screen, marks: markScreen(screen), resized: false };
    return false;
  });
  term.buffer.onBufferChange((buffer) => {
    if (buffer.type !== 'normal' || !covered) return;
    const { screen, marks, resized } = covered;
    if (resized) resizeScreen(screen, marks, term.cols, term.rows);
    uncover();
  });
}

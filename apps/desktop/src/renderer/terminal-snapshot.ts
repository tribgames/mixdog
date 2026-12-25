// A terminal's screen, scrollback and modes as output that draws them again in another window's xterm. xterm's buffer names its
// cells and some modes; the rest of the state (colours in force, scroll region, cursor and mouse modes) is read as it is parsed.
import type { IBuffer, IBufferCell, IBufferLine, Terminal } from '@xterm/xterm';

type Params = readonly (number | number[])[];

const ESC = '\x1b';
const RESET = `${ESC}[0m`;

/** Private modes that switch the buffer, save the cursor or change the width: the snapshot itself stands for them. */
const BUFFER_MODES = new Set([3, 47, 1047, 1048, 1049]);
const ORIGIN_MODE = 6;
/** What a soft reset leaves on. */
const MOUSE_MODES = new Set([9, 1000, 1002, 1003, 1005, 1006, 1015, 1016]);

const STYLE_ON: Record<number, string> = {
  1: 'bold',
  2: 'dim',
  3: 'italic',
  4: 'underline',
  5: 'blink',
  6: 'blink',
  7: 'inverse',
  8: 'invisible',
  9: 'strike',
  21: 'underline',
  53: 'overline',
};
const STYLE_OFF: Record<number, readonly string[]> = {
  22: ['bold', 'dim'],
  23: ['italic'],
  24: ['underline'],
  25: ['blink'],
  27: ['inverse'],
  28: ['invisible'],
  29: ['strike'],
  39: ['foreground'],
  49: ['background'],
  55: ['overline'],
  59: ['underline-color'],
};
const EXTENDED_COLOR: Record<number, string> = { 38: 'foreground', 48: 'background', 58: 'underline-color' };

function plainColorSlot(code: number): string | undefined {
  if ((code >= 30 && code <= 37) || (code >= 90 && code <= 97)) return 'foreground';
  if ((code >= 40 && code <= 47) || (code >= 100 && code <= 107)) return 'background';
  return undefined;
}

/** Applies one SGR's parameters to `pen`: per attribute, the parameter that set it. */
export function applyPen(pen: Map<string, string>, params: Params): void {
  for (let index = 0; index < params.length; index += 1) {
    const code = params[index];
    if (typeof code !== 'number') continue;
    const sub = params[index + 1];
    const text = Array.isArray(sub)
      ? `${code}:${sub.map((value) => (value < 0 ? '' : value)).join(':')}`
      : String(code);
    if (Array.isArray(sub)) index += 1;
    if (code <= 0) {
      pen.clear();
    } else if (EXTENDED_COLOR[code]) {
      if (Array.isArray(sub)) {
        pen.set(EXTENDED_COLOR[code], text);
        continue;
      }
      const values = params.slice(index, index + (sub === 2 ? 5 : 3));
      pen.set(EXTENDED_COLOR[code], values.join(';'));
      index += values.length - 1;
    } else if (STYLE_ON[code]) {
      if (Array.isArray(sub) && sub[0] === 0) pen.delete(STYLE_ON[code]);
      else pen.set(STYLE_ON[code], text);
    } else if (STYLE_OFF[code]) {
      for (const slot of STYLE_OFF[code]) pen.delete(slot);
    } else {
      const slot = plainColorSlot(code);
      if (slot) pen.set(slot, text);
    }
  }
}

/** The start of an escape sequence, or half of a character, that `text` ends in: the output after it completes it. */
export function unfinishedOutput(text: string): string {
  const at = text.lastIndexOf(ESC);
  if (at >= 0) {
    const rest = text.slice(at);
    if (
      // biome-ignore lint/suspicious/noControlCharactersInRegex: control characters are what starts and ends a sequence.
      /^\x1b(?:\][^\x07\x18\x1a\x9c]*|[PX^_][^\x18\x1a\x9c]*|\[[^@-~\x18\x1a]*|[ -/]*)$/.test(rest)
    )
      return rest;
  }
  return /[\ud800-\udbff]$/.test(text) ? text.slice(-1) : '';
}

/** xterm's colour mode of the sixteen named colours, which bold text can brighten and the palette's first sixteen do not. */
const NAMED_COLOR = 0x1000000;

function colorOf(rgb: boolean, palette: boolean, mode: number, color: number, base: 38 | 48): string {
  if (palette && mode === NAMED_COLOR) return `;${base - 8 + (color < 8 ? color : color + 52)}`;
  if (rgb) return `;${base};2;${(color >> 16) & 255};${(color >> 8) & 255};${color & 255}`;
  return palette ? `;${base};5;${color}` : '';
}

function cellPen(cell: IBufferCell): string {
  if (cell.isAttributeDefault()) return RESET;
  let codes = '0';
  if (cell.isBold()) codes += ';1';
  if (cell.isDim()) codes += ';2';
  if (cell.isItalic()) codes += ';3';
  if (cell.isUnderline()) codes += ';4';
  if (cell.isBlink()) codes += ';5';
  if (cell.isInverse()) codes += ';7';
  if (cell.isInvisible()) codes += ';8';
  if (cell.isStrikethrough()) codes += ';9';
  if (cell.isOverline()) codes += ';53';
  codes += colorOf(cell.isFgRGB(), cell.isFgPalette(), cell.getFgColorMode(), cell.getFgColor(), 38);
  codes += colorOf(cell.isBgRGB(), cell.isBgPalette(), cell.getBgColorMode(), cell.getBgColor(), 48);
  return `${ESC}[${codes}m`;
}

/** One line's cells from its first column on, ending in the default pen. `wraps`: the next line continues this one, so its
 *  last column is written and what follows wraps by itself. */
function lineOutput(line: IBufferLine, cols: number, wraps: boolean, cell: IBufferCell): string {
  let out = '';
  let pen = RESET;
  let empty = 0;
  const closeEmpty = (atEnd: boolean) => {
    if (!empty) return;
    // An empty cell is erased, not written, so a copied line keeps its length; only a colour behind it has to be drawn.
    if (atEnd && wraps) out += ' '.repeat(empty);
    else {
      if (pen !== RESET) out += `${ESC}[${empty}X`;
      if (!atEnd) out += `${ESC}[${empty}C`;
    }
    empty = 0;
  };
  for (let x = 0; x < cols; x += 1) {
    if (!line.getCell(x, cell)) break;
    if (cell.getWidth() === 0) continue;
    const next = cellPen(cell);
    const chars = cell.getChars();
    if (next !== pen) {
      closeEmpty(false);
      out += next;
      pen = next;
    }
    if (!chars) {
      empty += 1;
      continue;
    }
    closeEmpty(false);
    out += chars;
  }
  closeEmpty(true);
  return pen === RESET ? out : out + RESET;
}

function moveTo(row: number, column: number): string {
  return `${ESC}[${row + 1};${column + 1}H`;
}

/** Puts the cursor where `buffer` has it; past the last column it stands after that column's character, about to wrap. */
function cursorOutput(buffer: IBuffer, cols: number, cell: IBufferCell, originTop = 0): string {
  const { cursorX, cursorY } = buffer;
  const row = cursorY - originTop;
  if (cursorX < cols) return moveTo(row, cursorX);
  const line = buffer.getLine(buffer.baseY + cursorY);
  let column = cols - 1;
  while (column > 0 && line?.getCell(column, cell)?.getWidth() === 0) column -= 1;
  if (!line?.getCell(column, cell)) return moveTo(row, cols - 1);
  return `${moveTo(row, column)}${cellPen(cell)}${cell.getChars() || ' '}${RESET}`;
}

function scrollbackOutput(buffer: IBuffer, cols: number, cell: IBufferCell): string {
  const lines: string[] = [];
  for (let y = 0; y < buffer.length; y += 1) {
    const line = buffer.getLine(y);
    if (!line) break;
    const wraps = buffer.getLine(y + 1)?.isWrapped === true;
    // A wrapped line starts by the write past the last column: where its first cell is empty, that write is taken back.
    const pushed = line.isWrapped && !line.getCell(0, cell)?.getChars() ? ` \b${ESC}[X` : '';
    lines.push(pushed + lineOutput(line, cols, wraps, cell) + (wraps || y === buffer.length - 1 ? '' : '\r\n'));
  }
  return lines.join('');
}

function screenOutput(buffer: IBuffer, cols: number, rows: number, cell: IBufferCell): string {
  let out = '';
  for (let y = 0; y < rows; y += 1) {
    const line = buffer.getLine(buffer.baseY + y);
    if (line) out += moveTo(y, 0) + lineOutput(line, cols, false, cell);
  }
  return out;
}

export interface TerminalScreenState {
  /** Notes output as it is handed to xterm. */
  wrote(data: string): void;
  /** What draws the terminal as it is, in an xterm of the same grid that was just made. Read once xterm has parsed all it was given. */
  read(): string;
}

/** Follows the state of `term` that its buffer does not tell. */
export function trackTerminalScreen(term: Terminal): TerminalScreenState {
  const pen = new Map<string, string>();
  const modes = new Map<number, boolean>();
  const regions = new Map<string, { top: number; bottom: number }>();
  let cursorStyle = '';
  let lineDrawing = false;
  let unfinished = '';
  const clear = () => {
    pen.clear();
    modes.clear();
    regions.clear();
    cursorStyle = '';
    lineDrawing = false;
  };
  const { parser } = term;
  const setModes = (on: boolean) => (params: Params) => {
    for (const mode of params) {
      if (typeof mode !== 'number') continue;
      if (BUFFER_MODES.has(mode)) regions.delete('alternate');
      else modes.set(mode, on);
    }
    return false;
  };
  parser.registerCsiHandler({ final: 'm' }, (params) => {
    applyPen(pen, params.length ? params : [0]);
    return false;
  });
  parser.registerCsiHandler({ prefix: '?', final: 'h' }, setModes(true));
  parser.registerCsiHandler({ prefix: '?', final: 'l' }, setModes(false));
  parser.registerCsiHandler({ final: 'r' }, (params) => {
    const top = Math.max(1, Number(params[0]) || 1);
    const bottom = Math.min(term.rows, Number(params[1]) || term.rows);
    if (bottom > top) regions.set(term.buffer.active.type, { top, bottom });
    return false;
  });
  parser.registerCsiHandler({ intermediates: ' ', final: 'q' }, (params) => {
    cursorStyle = `${ESC}[${Number(params[0]) || 0} q`;
    return false;
  });
  parser.registerCsiHandler({ intermediates: '!', final: 'p' }, () => {
    pen.clear();
    regions.delete(term.buffer.active.type);
    lineDrawing = false;
    for (const mode of [...modes.keys()]) if (!MOUSE_MODES.has(mode)) modes.delete(mode);
    return false;
  });
  parser.registerEscHandler({ final: 'c' }, () => {
    clear();
    return false;
  });
  parser.registerEscHandler({ intermediates: '(', final: '0' }, () => {
    lineDrawing = true;
    return false;
  });
  parser.registerEscHandler({ intermediates: '(', final: 'B' }, () => {
    lineDrawing = false;
    return false;
  });
  // A resize gives both buffers the whole screen to scroll in.
  term.onResize(() => regions.clear());
  const reset = term.reset.bind(term);
  term.reset = () => {
    clear();
    unfinished = '';
    reset();
  };

  return {
    wrote(data) {
      unfinished = unfinishedOutput(unfinished + data);
    },
    read() {
      const { cols, rows } = term;
      const { normal, active } = term.buffer;
      const cell = normal.getNullCell();
      let out = scrollbackOutput(normal, cols, cell) + cursorOutput(normal, cols, cell);
      if (active.type === 'alternate') out += `${ESC}[?1049h${screenOutput(active, cols, rows, cell)}`;
      const region = regions.get(active.type);
      if (region) out += `${ESC}[${region.top};${region.bottom}r`;
      for (const [mode, on] of modes) out += `${ESC}[?${mode}${on ? 'h' : 'l'}`;
      if (term.modes.applicationKeypadMode) out += `${ESC}=`;
      out += cursorOutput(active, cols, cell, modes.get(ORIGIN_MODE) && region ? region.top - 1 : 0);
      if (term.modes.insertMode) out += `${ESC}[4h`;
      if (pen.size) out += `${ESC}[${[...pen.values()].join(';')}m`;
      if (lineDrawing) out += `${ESC}(0`;
      return out + cursorStyle + unfinished;
    },
  };
}

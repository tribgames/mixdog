// A terminal on its way to another window: what the window it leaves holds of it and the core's replay does not.
import type { Terminal } from '@xterm/xterm';
import type { CarriedTerminal } from './core-direct/terminal-session';
import type { TerminalScreenState } from './terminal-snapshot';

type Cell = { x: number; y: number };

/** Lines are the buffer's own, which the drawn-again buffer has at the same places. JSON. */
export interface TerminalCarry extends CarriedTerminal {
  /** The first line shown; absent at the end of the output, which the view then follows. */
  top?: number;
  selection?: { start: Cell; end: Cell; text: string };
}

const waiting = new Map<string, TerminalCarry>();

export function setTerminalCarry(id: string, carry: TerminalCarry): void {
  waiting.set(id, carry);
}

export const waitingTerminalCarry = (id: string): TerminalCarry | undefined => waiting.get(id);

export function takeTerminalCarry(id: string): TerminalCarry | undefined {
  const carry = waiting.get(id);
  waiting.delete(id);
  return carry;
}

export function readTerminalCarry(
  term: Terminal,
  screen: TerminalScreenState,
  position: CarriedTerminal['position']
): TerminalCarry {
  const { viewportY, baseY } = term.buffer.active;
  const range = term.getSelectionPosition();
  return {
    position,
    replay: screen.read(),
    cols: term.cols,
    rows: term.rows,
    ...(viewportY < baseY ? { top: viewportY } : {}),
    ...(range ? { selection: { ...range, text: term.getSelection() } } : {}),
  };
}

function select(term: Terminal, start: Cell, end: Cell, text: string): void {
  term.select(start.x, start.y, (end.y - start.y) * term.cols + end.x - start.x);
  // Lines wrapped anew can hold the text elsewhere.
  if (term.getSelection() !== text) term.clearSelection();
}

/** Shows the drawn-again terminal where the other window did. The answer, asked before a resize moves the lines, gives what
 *  does it once more after it; null where the user has left the place since, by scrolling or typing. */
export function placeTerminalCarry(term: Terminal, carry: TerminalCarry): (() => (() => void) | null) | null {
  const { top, selection } = carry;
  if (top === undefined && !selection) return null;
  const { baseY, cursorY } = term.buffer.active;
  const mark = (line: number) => term.registerMarker(line - baseY - cursorY);
  const marks = {
    top: top === undefined ? null : mark(top),
    start: selection ? mark(selection.start.y) : null,
    end: selection ? mark(selection.end.y) : null,
  };
  const place = () => {
    if (marks.top && !marks.top.isDisposed) term.scrollToLine(marks.top.line);
    if (selection && marks.start && marks.end && !marks.start.isDisposed && !marks.end.isDisposed) {
      select(
        term,
        { ...selection.start, y: marks.start.line },
        { ...selection.end, y: marks.end.line },
        selection.text
      );
    }
  };
  const forget = () => {
    for (const marker of Object.values(marks)) marker?.dispose();
  };
  place();
  return () => {
    const now = term.buffer.active;
    const placed = marks.top ? marks.top.line : now.baseY;
    if (!marks.top?.isDisposed && now.viewportY !== placed) {
      forget();
      return null;
    }
    return () => {
      if (top === undefined) term.scrollToBottom();
      place();
      forget();
    };
  };
}

/** One part of a model's thinking: the heading its provider gave it, if any, and the paragraphs under it. */
export interface ThoughtPart {
  title: string;
  paragraphs: string[];
}

/** The heading a thought came to last; '' while it has none. */
export const lastTitle = (parts: readonly ThoughtPart[]): string => parts.findLast(({ title }) => title)?.title ?? '';

/** A line that is a heading and nothing else. */
const HEADING = /^\s{0,3}(?:\*\*(?!\s)([^*]+?)\*\*:?|#{1,6}\s+(.+?)[\s#]*)\s*$/;
/** A heading whose end has not come yet. */
const OPENING = /^\s{0,3}(?:\*|\*\*[^*]*\*?|#{1,6}(?:\s.*)?)$/;
const FENCE = /^\s*(?:```|~~~)/;

const headingOf = (line: string): string => {
  const match = HEADING.exec(line);
  return (match?.[1] ?? match?.[2] ?? '').trim();
};

/** A thought read to the end of a line: its parts, the lines of the paragraph still open, and whether a fence is. */
interface Reading {
  parts: ThoughtPart[];
  open: string[];
  fenced: boolean;
}

function close(reading: Reading): void {
  if (reading.open.length === 0) return;
  const { title, paragraphs } = reading.parts.pop() ?? { title: '', paragraphs: [] };
  reading.parts.push({ title, paragraphs: [...paragraphs, reading.open.join('\n')] });
  reading.open = [];
}

/** `at`: whether `line` is over, the thought's last, or its last so far. */
function take(reading: Reading, line: string, at: 'over' | 'last' | 'coming'): void {
  if (FENCE.test(line)) reading.fenced = !reading.fenced;
  if (at === 'coming' && !reading.fenced && OPENING.test(line)) return;
  const title = reading.fenced ? '' : headingOf(line);
  if (title) {
    close(reading);
    reading.parts.push({ title, paragraphs: [] });
  } else if (!reading.fenced && line.trim() === '') close(reading);
  else reading.open.push(at === 'over' ? line.trimEnd() : line);
}

const linesOf = (text: string): string[] => text.replace(/\r\n?/g, '\n').split('\n');

/** Reads a thought as its reader is shown it: a heading starts a part, a paragraph without one goes on with the part before
 *  it. `coming`: more of it is on its way, and a heading still being written is not shown as a paragraph first. Given more of
 *  the text it read last it reads only the lines not over then, and the parts already whole are the ones it gave. */
type ThoughtReader = (text: string, coming?: boolean) => ThoughtPart[];

export function thoughtReader(): ThoughtReader {
  let read = '';
  let over: Reading = { parts: [], open: [], fenced: false };
  return (text, coming = false) => {
    if (!text.startsWith(read)) {
      read = '';
      over = { parts: [], open: [], fenced: false };
    }
    const end = text.lastIndexOf('\n') + 1;
    if (end > read.length) {
      for (const line of linesOf(text.slice(read.length, end - 1))) take(over, line, 'over');
      read = text.slice(0, end);
    }
    const now: Reading = { parts: over.parts.slice(), open: over.open.slice(), fenced: over.fenced };
    const rest = linesOf(text.slice(read.length));
    const last = rest.pop() as string;
    for (const line of rest) take(now, line, 'over');
    take(now, last, coming ? 'coming' : 'last');
    close(now);
    return now.parts;
  };
}

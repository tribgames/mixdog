/** One part of a model's thinking: the heading its provider gave it, if any, and the paragraphs under it. */
export interface ThoughtPart {
  title: string;
  paragraphs: string[];
}

/** A line that is a heading and nothing else. */
const HEADING = /^\s{0,3}(?:\*\*(?!\s)([^*]+?)\*\*:?|#{1,6}\s+(.+?)[\s#]*)\s*$/;
/** A heading whose end has not come yet. */
const OPENING = /^\s{0,3}(?:\*|\*\*[^*]*\*?|#{1,6}(?:\s.*)?)$/;
const FENCE = /^\s*(?:```|~~~)/;

const headingOf = (line: string): string => {
  const match = HEADING.exec(line);
  return (match?.[1] ?? match?.[2] ?? '').trim();
};

/** A thought as its reader is shown it: a heading starts a part, a paragraph without one goes on with the part before it.
 *  `coming`: more of it is on its way, and a heading still being written is not shown as a paragraph first. */
export function thoughtParts(text: string, coming = false): ThoughtPart[] {
  const parts: ThoughtPart[] = [];
  let paragraph: string[] = [];
  let fenced = false;
  const close = () => {
    if (paragraph.length === 0) return;
    if (parts.length === 0) parts.push({ title: '', paragraphs: [] });
    parts.at(-1)?.paragraphs.push(paragraph.join('\n'));
    paragraph = [];
  };
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  for (const [at, line] of lines.entries()) {
    if (FENCE.test(line)) fenced = !fenced;
    if (coming && !fenced && at === lines.length - 1 && OPENING.test(line)) break;
    const title = fenced ? '' : headingOf(line);
    if (title) {
      close();
      parts.push({ title, paragraphs: [] });
    } else if (!fenced && line.trim() === '') close();
    else paragraph.push(at === lines.length - 1 ? line : line.trimEnd());
  }
  close();
  return parts;
}

const SENTENCE = /^[\s\S]*?(?:[.!?…](?=["'”’)\]]*(?:\s|$))|[。！？])/;
const LEAD = /^(?:[-*•+]\s+|\d{1,3}[.)]\s+|>\s*)+/;
const TITLE_CHARS = 160;

/** The first sentence of a paragraph, without its full stop; '' while its end has not come (`coming`). */
function firstSentence(paragraph: string, coming: boolean): string {
  if (FENCE.test(paragraph)) return '';
  const words = paragraph
    .replace(LEAD, '')
    .replace(/\*\*|`/g, '')
    .replace(/\s+/g, ' ')
    .trimStart();
  // A full stop the text ends in for now may be the middle of a name or a number.
  const whole = SENTENCE.exec(coming ? `${words}\u200b` : words)?.[0];
  if (!whole && coming) return '';
  const said = (whole ?? words).trim().replace(/[.。]+$/, '');
  const shown = Array.from(said);
  return shown.length > TITLE_CHARS ? `${shown.slice(0, TITLE_CHARS).join('').trimEnd()}…` : said;
}

/** What a thought is about where it has come to: its last heading, else the first sentence of its newest paragraph that has
 *  a whole one. '' while it says neither. */
export function thoughtTitle(text: string, coming = false): string {
  const parts = thoughtParts(text, coming);
  const headed = parts.findLast((part) => part.title);
  if (headed) return headed.title;
  const paragraphs = parts.at(-1)?.paragraphs ?? [];
  for (let at = paragraphs.length - 1; at >= 0; at -= 1) {
    const title = firstSentence(paragraphs[at] as string, coming && at === paragraphs.length - 1);
    if (title) return title;
  }
  return '';
}

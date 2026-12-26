import type { Obj } from '../obj.ts';

/** What the core says of a row whose tool output it cut for a client that announced `toolOutput` (`meta.ext`, which `rowOf` copies
 *  onto the row): how long the output was, that the whole is read on request, the whole's line counts and where each text now ends. A
 *  card that merges rows (an aggregate's members) keeps them, or its member shows the cut text as the whole. */
export const CORE_CUT_FIELDS = [
  'remoteOutputTruncated',
  'remoteOutputOnRequest',
  'remoteOutputStats',
  'remoteOutputNotes',
] as const;

/** What the core says of a thought's whole text beside the head it sent (`remoteOutputDigest`, `digest` of the core's
 *  tool_output_cut.rs): two 32-bit FNV-1a lanes over the UTF-16 units. */
export function textDigest(text: string): string {
  let first = 0x811c9dc5;
  let second = 0x9e3779b1;
  for (let at = 0; at < text.length; at += 1) {
    const unit = text.charCodeAt(at);
    first = Math.imul(first ^ unit, 0x01000193);
    second = Math.imul(second ^ unit, 0x85ebca6b);
  }
  return [first, second].map((lane) => (lane >>> 0).toString(16).padStart(8, '0')).join('');
}

export interface CutOutputStats {
  lines: number;
  nonBlankLines: number;
}

/** The whole output's line counts a core-cut row states, or null. */
export function cutOutputStatsOf(row: Obj): CutOutputStats | null {
  const stats = row.remoteOutputStats;
  if (!stats || typeof stats !== 'object') return null;
  const { lines, nonBlankLines } = stats as Obj;
  return Number.isInteger(lines) && Number.isInteger(nonBlankLines)
    ? { lines: lines as number, nonBlankLines: nonBlankLines as number }
    : null;
}

/** The text with as many lines after it as the whole output had beyond it, as many of them not blank: what the card's facts read of
 *  the whole output, which is its head, its exit lines and these counts. */
export function paddedToWholeLines(text: string, stats: CutOutputStats): string {
  const held = text.split('\n');
  const missing = stats.lines - held.length;
  const missingNonBlank = stats.nonBlankLines - held.filter((line) => line.trim()).length;
  if (missing < 0 || missingNonBlank < 0 || missingNonBlank > missing) return text;
  // Blank lines first: the output ends on a line with text (its trailing blank space is not counted).
  return (
    text + Array.from({ length: missing }, (_, index) => (index < missing - missingNonBlank ? '\n' : '\nx')).join('')
  );
}

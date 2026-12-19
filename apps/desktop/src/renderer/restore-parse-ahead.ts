import type { Snapshot, TranscriptItem } from './desktop-types';
import { parseStreamingMarkdownAst, readCachedStreamingMarkdownAst } from './markdown-worker-client';

/** Longest text the parse cache keeps (markdown-worker-client.ts AST_CACHE_MAX_ENTRY_CHARACTERS): a longer parse would not
 *  be there when its row renders, so it is not waited for. */
const CACHED_TEXT_MAX = 128 * 1024;

function settledReplies(snapshot: Snapshot | null): string[] {
  const items = snapshot?.items;
  if (!Array.isArray(items)) return [];
  const texts: string[] = [];
  for (const item of items as TranscriptItem[]) {
    if (item?.kind !== 'assistant' || item.streaming || typeof item.text !== 'string' || !item.text) continue;
    texts.push(item.text);
  }
  return texts;
}

/** The parses the rows a caught-up frame brings need before it is shown: each settled reply whose text the frame shown
 *  does not hold, parsed off the page into the cache its row reads in its first commit. Null when nothing waits. */
export function restoreParsesAhead(next: Snapshot | null, shown: Snapshot | null): Promise<unknown> | null {
  const held = new Set(settledReplies(shown));
  const parses: Promise<unknown>[] = [];
  for (const text of settledReplies(next)) {
    if (held.has(text) || text.length > CACHED_TEXT_MAX || readCachedStreamingMarkdownAst(text)) continue;
    parses.push(parseStreamingMarkdownAst(text, true, 'high'));
  }
  return parses.length ? Promise.all(parses) : null;
}

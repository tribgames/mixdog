import { useCallback, useEffect, useRef } from 'react';
import {
  type MarkdownPrefetch,
  openMarkdownPrefetch,
  SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
} from './markdown-worker-client';
import { afterStartupReads } from './startup-reads';
import type { TranscriptRowModel } from './transcript-rows';
import { TRANSCRIPT_VIRTUAL_OVERSCAN } from './transcript-virtual-cache';

/** Rows past the view, per side, whose replies are parsed ahead whatever their length. */
const PREFETCH_ROWS = TRANSCRIPT_VIRTUAL_OVERSCAN + 12;

/** The exact text a settled reply's row parses (transcript-row's
 *  MarkdownResponse renders a settled reply as the parse of `item.text`). */
export function settledReplyText(row: TranscriptRowModel | undefined): string {
  if (row?._tag !== 'AssistantPart') return '';
  const item = row.item;
  if (item.kind !== 'assistant' || item.streaming) return '';
  return String(item.text || '');
}

/** What a row shows of settled replies, those behind the closed line of a turn's work too: it may be opened any time. */
const textsOf = (row: TranscriptRowModel | undefined): string[] =>
  row?._tag === 'TurnWork' && !row.open ? row.rows.map(settledReplyText) : [settledReplyText(row)];

/** The settled replies in view, then those on either side, the nearest first: past PREFETCH_ROWS only the ones too long
 *  for the commit of a scroll that takes the reader straight to them. */
function* repliesOutward(rows: readonly TranscriptRowModel[], start: number, end: number): Generator<string> {
  for (let index = start; index <= end; index += 1) yield* textsOf(rows[index]);
  for (let step = 1; start - step >= 0 || end + step < rows.length; step += 1) {
    for (const index of [end + step, start - step]) {
      for (const text of textsOf(rows[index]))
        if (step <= PREFETCH_ROWS || text.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS) yield text;
    }
  }
}

/** Parses settled replies around the view in the parser worker, so they mount from the cache, once the function it gives
 *  is called: the conversation opened has painted, and the worker is free of what it shows. That one gives what ends the
 *  reading as the conversation is left. At start it waits until the restored conversation has been handed over
 *  (startup-reads). A window come back to asks again: what it held of parses may have been reclaimed meanwhile
 *  (idle-reclaim.ts). */
export function useMarkdownPrefetch(
  rows: readonly TranscriptRowModel[],
  startIndex: number,
  endIndex: number
): () => () => void {
  const opening = useRef<MarkdownPrefetch | null>(null);
  const askRef = useRef(() => {});
  useEffect(() => {
    if (startIndex < 0 || endIndex < startIndex) return undefined;
    const texts = { [Symbol.iterator]: () => repliesOutward(rows, startIndex, endIndex) };
    const ask = () => opening.current?.ask(texts);
    const askShown = () => {
      if (document.visibilityState === 'visible') ask();
    };
    askRef.current = ask;
    const cancel = opening.current ? afterStartupReads(ask) : undefined;
    window.addEventListener('focus', ask);
    document.addEventListener('visibilitychange', askShown);
    return () => {
      askRef.current = () => {};
      cancel?.();
      window.removeEventListener('focus', ask);
      document.removeEventListener('visibilitychange', askShown);
    };
  }, [rows, startIndex, endIndex]);
  return useCallback(() => {
    const opened = openMarkdownPrefetch();
    opening.current = opened;
    const cancel = afterStartupReads(() => askRef.current());
    return () => {
      cancel();
      opened.close();
      opening.current = null;
    };
  }, []);
}

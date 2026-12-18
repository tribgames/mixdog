import { memo, useContext, useEffect, useLayoutEffect, useReducer, useRef, useState } from 'react';

import type { MarkdownAstRoot } from './markdown-ast';
import { createBlockParking, MarkdownBlockParkingContext } from './markdown-block-parking';
import { finishDocument, LiveMarkdownDocument, type MarkdownPage, NO_REPLACEMENT } from './markdown-document';
import type { StreamFadeTimeline } from './markdown-stream-fade';
import { type MathScan, scanMarkdownMath } from './markdown-math-detect';
import { MarkdownParseOffscreenContext, type MarkdownParseOffscreenMode } from './markdown-parse-offscreen';
import {
  canSyncParseMarkdown,
  parseEntryMarkdownAstNow,
  parseSettledMarkdownAstNow,
  parseStreamingMarkdownAst,
  preloadMarkdownMath,
  preloadSyncMarkdownParser,
  readCachedStreamingMarkdownAst,
  SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
  syncMarkdownParser,
} from './markdown-worker-client';
import { MarkdownDocumentView } from './MarkdownDocumentView';
import { isMobileRemoteSurface } from './mobile-surface';
import { CopyControl } from './transcript-primitives';
import { noteStreamCommit } from './transcript-stream-metrics';

const EMPTY_AST: MarkdownAstRoot = { type: 'root', children: [] };

export { MarkdownParseOffscreenContext, type MarkdownParseOffscreenMode };

/** The parse of a finished reply's whole `text`, if it can be had now. One
 *  that `ended` here parses synchronously up to SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS
 *  so short replies finish in the same commit; longer replies keep their
 *  streamed render while resolving off-thread. A row in view at its transcript's
 *  entry parses whole, whatever its length. */
function wholeParse(text: string, ended: boolean, offscreen: MarkdownParseOffscreenMode): MarkdownAstRoot | null {
  if (!text) return EMPTY_AST;
  if (offscreen === 'entry') return parseEntryMarkdownAstNow(text);
  if (!ended) {
    if (offscreen) return readCachedStreamingMarkdownAst(text);
    return parseSettledMarkdownAstNow(text, SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS);
  }
  const cached = readCachedStreamingMarkdownAst(text);
  if (cached) return cached;
  if (text.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS) return null;
  return canSyncParseMarkdown(text) ? (syncMarkdownParser()?.(text) ?? null) : null;
}

/** A reply is Live while it streams and Finished after: Finished shows the
 *  parse of its whole text, as a reply read from history does. */
interface ReplyDocument {
  live: LiveMarkdownDocument | null;
  finished: MarkdownPage | null;
  /** The text `finished` shows. */
  text: string;
}

export const MarkdownResponse = memo(function MarkdownResponse({
  text,
  rewrites = 0,
  publishKey = '',
  streaming,
  fadeTimeline = null,
  preparsedRoot = null,
}: {
  text: string;
  /** How many times the text was rewritten rather than grown (useTranscriptTextReveal): while it stays, each text
   *  continues the one before. */
  rewrites?: number;
  /** While it streams, the pages it renders are published under this key (publishedPages: Find reads them). */
  publishKey?: string;
  streaming: boolean;
  /** The reply's fade timeline (useStreamFade); null: nothing fades. */
  fadeTimeline?: StreamFadeTimeline | null;
  /** Final AST already parsed off-thread by the caller (e.g. replies past the AST cache bound). */
  preparsedRoot?: MarkdownAstRoot | null;
}) {
  const [, landed] = useReducer((count: number) => count + 1, 0);
  const offscreen = useContext(MarkdownParseOffscreenContext);
  const reply = useRef<ReplyDocument>({ live: null, finished: null, text: '' });
  const workerPipeline = useRef(streaming);
  const markdownRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (streaming) noteStreamCommit(text.length);
  }, [streaming, text]);
  // A reply keeps only the blocks near the reader in the DOM; one still
  // arriving or fading in also keeps its held blocks.
  const [parking] = useState(createBlockParking);
  const growing = streaming || Boolean(fadeTimeline);
  useLayoutEffect(() => {
    parking.attach(markdownRef.current, true, growing);
  }, [parking, growing]);
  useEffect(() => () => parking.attach(null, false), [parking]);
  // A reply that unmounts asks for no more of its live parses.
  useEffect(() => {
    const state = reply.current;
    return () => {
      state.live?.retire();
      state.live = null;
    };
  }, []);
  if (streaming) workerPipeline.current = true;
  // Every reply loads the main-thread parser: a reply that arrives whole, or
  // the next settled row, then paints parsed in its first commit.
  useEffect(() => {
    void preloadSyncMarkdownParser();
  }, []);
  // A streamed text that continues the last one is scanned for math only where it grew.
  const math = useRef<{ text: string; rewrites: number; scan: MathScan | null; found: boolean } | null>(null);
  if (math.current?.text !== text) {
    const last = math.current;
    const grows = streaming && last !== null && last.rewrites === rewrites && text.length >= last.text.length;
    const { scan, math: found } = scanMarkdownMath(grows ? last.scan : null, text);
    math.current = { text, rewrites, scan, found };
  }
  const hasMath = math.current.found;
  useEffect(() => {
    if (hasMath) void preloadMarkdownMath();
  }, [hasMath]);

  const state = reply.current;
  let pages: MarkdownPage | null = null;
  let awaitingWhole = false;
  // The parse of `text` this reply awaited: the cache may not keep it (a failed parse, a reply past the cache's entry
  // bound, an eviction before this commit).
  const ended = useRef<{ text: string; root: MarkdownAstRoot } | null>(null);
  // The last replacement of the live text: it holds for the pages finished from it too.
  const replaced = useRef(NO_REPLACEMENT);
  const initialParse = useRef<string | null>(null);
  if (streaming) {
    ended.current = null;
    state.finished = null;
    const first = !state.live;
    state.live ??= new LiveMarkdownDocument(landed, undefined, publishKey || null);
    // The entry's worker target is fixed. Run new text on from that parse once it lands, without waiting
    // for a parse of every extension. Outside the covered entry a new delivery never waits.
    if (initialParse.current !== null) {
      pages = state.live.current();
      if (!state.live.pendingParse() || (offscreen !== 'entry' && text !== initialParse.current)) {
        initialParse.current = null;
      }
    }
    if (initialParse.current === null) pages = state.live.update(text, rewrites);
    if (first && state.live.pendingParse() && isMobileRemoteSurface()) initialParse.current = text;
    replaced.current = state.live.replacement();
  } else if (state.finished && state.text === text) {
    pages = state.finished;
  } else {
    const root =
      preparsedRoot ??
      wholeParse(text, Boolean(state.live), offscreen) ??
      (ended.current?.text === text ? ended.current.root : null);
    if (root) {
      // Built from what shows, so what the parse keeps keeps its elements;
      // then nothing of the live reply is kept.
      pages = finishDocument(state.live?.current() ?? state.finished, root, text.length);
      state.live?.retire();
      state.live = null;
      state.finished = pages;
      state.text = text;
      ended.current = null;
    } else {
      // What showed stays until the parse lands.
      pages = state.live?.current() ?? state.finished;
      awaitingWhole = true;
    }
  }
  useEffect(() => {
    if (streaming) reply.current.live?.flush();
  });
  useEffect(() => {
    if (!awaitingWhole) return;
    let current = true;
    const priority = offscreen === true ? 'normal' : 'high';
    // Every parse ends, settled or failed: either way the reply stops waiting and shows what the parse gave.
    void parseStreamingMarkdownAst(text, true, priority).then((root) => {
      if (!current) return;
      ended.current = { text, root };
      landed();
    });
    return () => {
      current = false;
    };
  }, [awaitingWhole, offscreen, text]);

  // `streamed`: this mount watched the reply arrive (22-markdown.css keeps its
  // line breaks greedy, also once it settles).
  return (
    <MarkdownBlockParkingContext.Provider value={parking}>
      <div
        ref={markdownRef}
        className={`markdown ${streaming ? 'streaming' : ''}${workerPipeline.current ? ' streamed' : ''}`}
      >
        {pages ? (
          <>
            <MarkdownDocumentView
              root={pages}
              fadeTimeline={fadeTimeline}
              copyControl={CopyControl}
              replaced={replaced.current}
            />
            {streaming && initialParse.current !== null && <span hidden data-transcript-pending="live-entry" />}
            {awaitingWhole && <span hidden data-transcript-pending />}
          </>
        ) : (
          <span hidden data-transcript-pending />
        )}
      </div>
    </MarkdownBlockParkingContext.Provider>
  );
});

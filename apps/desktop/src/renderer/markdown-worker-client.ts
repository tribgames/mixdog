import type { MarkdownAstRoot } from './markdown-ast';
import { registerIdleReclaim } from './idle-reclaim';
import { containsMarkdownMath } from './markdown-math-detect';
import { DEFAULT_IDLE_TIMEOUT_MS, type MarkdownParsePriority, MarkdownWorkerHost } from './markdown-worker-host';
export type { MarkdownParsePriority };
import { textHash } from './list-carry';
import { RendererLruCache } from './renderer-lru-cache';
import {
  markdownAstCacheChars,
  MARKDOWN_AST_CACHE_MAX_CHARACTERS as AST_CACHE_MAX_CHARACTERS,
} from './markdown-ast-weight';

const AST_CACHE_MAX_ENTRIES = 512;
const AST_CACHE_TOTAL_CHARACTERS = 8 * AST_CACHE_MAX_CHARACTERS;
const AST_CACHE_MAX_ENTRY_CHARACTERS = 128 * 1024;
const astCache = new RendererLruCache<string, MarkdownAstRoot>({
  name: 'markdown-ast',
  maxEntries: AST_CACHE_MAX_ENTRIES,
  maxChars: AST_CACHE_TOTAL_CHARACTERS,
  measure: markdownAstCacheChars,
});
const workerHost = new MarkdownWorkerHost();
let rendererParserPromise: Promise<typeof import('./markdown-ast')> | null = null;
let rendererParserModule: typeof import('./markdown-ast') | null = null;
let rendererLoadWasSpeculative = false;
// Different panes/blocks often request the same text before its AST arrives.
// Share that work and release it after settlement.
const inFlight = new Map<string, { request: Promise<MarkdownAstRoot>; remember: boolean }>();

export function readCachedStreamingMarkdownAst(text: string): MarkdownAstRoot | null {
  return astCache.get(String(text ?? '')) ?? null;
}

function rememberStreamingMarkdownAst(text: string, root: MarkdownAstRoot): void {
  if (!text || text.length > AST_CACHE_MAX_ENTRY_CHARACTERS) return;
  astCache.set(text, root);
}

const HIDDEN_WORKER_RECLAIM_MS = 15_000;
const observedDocuments = new WeakSet<Document>();

function idleTimeoutMsForVisibility(): number {
  return typeof document !== 'undefined' && document.visibilityState === 'hidden'
    ? HIDDEN_WORKER_RECLAIM_MS
    : DEFAULT_IDLE_TIMEOUT_MS;
}

function syncWorkerIdlePolicy(): void {
  workerHost.setIdleTimeoutMs(idleTimeoutMsForVisibility());
}

function ensureVisibilityListener(): void {
  if (typeof document === 'undefined' || observedDocuments.has(document)) return;
  observedDocuments.add(document);
  document.addEventListener('visibilitychange', syncWorkerIdlePolicy);
}
ensureVisibilityListener();
syncWorkerIdlePolicy();

// Parsed markdown is pure derived state: an explicit idle/memory-pressure
// reclaim drops cached ASTs and terminates the idle worker.
registerIdleReclaim(() => {
  prefetching = null;
  for (const { tried } of prefetches) tried.clear();
  for (const pending of inFlight.values()) pending.remember = false;
  astCache.clear();
  pageParseFailed.clear();
  workerHost.terminateIdle();
});

export function terminateIdleMarkdownWorker(): boolean {
  return workerHost.terminateIdle();
}

let rendererParser: ((text: string) => MarkdownAstRoot | null) | null = null;
const rendererParserListeners = new Set<() => void>();
type ParserLoad = 'idle' | 'pending' | 'ready' | { error: unknown };
let parserLoad: ParserLoad = 'idle';

export function syncMarkdownParserLoad(): ParserLoad {
  return parserLoad;
}

function publishParserLoad(state: ParserLoad): void {
  parserLoad = state;
  for (const listener of rendererParserListeners) listener();
}

function loadRendererParser(speculative = false): Promise<typeof import('./markdown-ast')> {
  // A real foreground request can retry a failed warmup. Repeated preloads and
  // failed foreground imports must not start an import loop.
  if (!speculative && rendererLoadWasSpeculative && typeof parserLoad === 'object') {
    rendererParserPromise = null;
  }
  if (!rendererParserPromise) {
    rendererLoadWasSpeculative = speculative;
    rendererParserPromise = import('./markdown-ast').then(
      (module) => {
        rendererParserModule = module;
        rendererParser = (text) => parseOnPage(module, text);
        publishParserLoad('ready');
        return module;
      },
      (error: unknown) => {
        publishParserLoad({ error });
        throw error;
      }
    );
    publishParserLoad('pending');
  }
  return rendererParserPromise;
}

/** Subscribe to the shared import, including rejection. */
export function subscribeSyncMarkdownParser(listener: () => void): () => void {
  rendererParserListeners.add(listener);
  return () => rendererParserListeners.delete(listener);
}

function parseMarkdownOnRenderer(text: string): Promise<MarkdownAstRoot> {
  return loadRendererParser().then((module) => module.parseMarkdownToHastAsync(text));
}

/** Loads the single resident Markdown parser on the main thread so settled
 *  first-paint blocks and live streaming tails parse without an async hop. */
export function preloadSyncMarkdownParser(): Promise<void> {
  return loadRendererParser(true).then(
    () => undefined,
    () => undefined
  );
}

export function syncMarkdownParser(): ((text: string) => MarkdownAstRoot | null) | null {
  return rendererParser;
}

export { containsMarkdownMath };

/** True when `text` can parse synchronously without skipping unloaded math plugins. */
export function canSyncParseMarkdown(text: string): boolean {
  if (!rendererParser || pageParseFailed.has(text)) return false;
  if (!containsMarkdownMath(text)) return true;
  return rendererParserModule?.isMarkdownMathLoaded() === true;
}

/** Loads KaTeX/remark-math on demand when a live stream begins emitting math. */
export function preloadMarkdownMath(): Promise<void> {
  return loadRendererParser(true)
    .then((module) => module.loadMarkdownMathSupport())
    .catch(() => undefined);
}

/** Largest text, counted in UTF-16 code units (`String.length`, not bytes and
 *  not code points), that parses on the main thread in the commit that shows
 *  it. Longer text parses asynchronously after the commit paints.
 *
 *  Chosen from `scripts/markdown-sync-parse-bench.mjs` (lists, a table and a
 *  highlighted code block per ~1.1k units, dense on purpose): parsing costs
 *  about 1.25 ms per 1024 units, so 4096 units take a median ~5 ms (p95 ~7 ms)
 *  while 8192 take ~10 ms (p95 15-20 ms), already most of a 16.7 ms frame. */
export const SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS = 4096;

export { SYNC_MARKDOWN_PARSE_BUDGET_MS } from './live-parse-budget';

/** Frame allowance for synchronous settled-reply parsing on session open: lets
 *  multiple visible tail replies parse in the first commit while keeping each
 *  individual reply capped at SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS. */
export const SETTLED_PARSE_FRAME_UTF16_UNITS = 3 * SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS;
let settledParseSpent = 0;
let settledParseResetQueued = false;

/** The allowance renews only at a real frame boundary (the next animation
 *  frame), never on a wall-clock window: commits that land before a frame
 *  paints keep drawing on the same allowance. */
function renewSettledParseAllowanceNextFrame(): void {
  if (settledParseResetQueued) return;
  settledParseResetQueued = true;
  requestAnimationFrame(() => {
    settledParseResetQueued = false;
    settledParseSpent = 0;
  });
}

/** A settled block's AST: the cached tree, or a main-thread parse within this
 *  frame's allowance. Null means "parse asynchronously". */
export function parseSettledMarkdownAstNow(text: string, maxUtf16Units: number): MarkdownAstRoot | null {
  const value = String(text ?? '');
  const cached = readCachedStreamingMarkdownAst(value);
  if (cached) return cached;
  if (!rendererParser || !value || value.length > maxUtf16Units) return null;
  if (!canSyncParseMarkdown(value)) return null;
  if (settledParseSpent + value.length > SETTLED_PARSE_FRAME_UTF16_UNITS) return null;
  settledParseSpent += value.length;
  renewSettledParseAllowanceNextFrame();
  return parsedOnPage(value);
}

/** A settled block's AST for a row its transcript's entry shows: the cached tree, or a main-thread parse outside the
 *  frame's allowance (the rows the entry shows bound it). Null only when the main-thread parser cannot parse `text`:
 *  not loaded, its math plugins not loaded yet, or it threw on this text. */
export function parseEntryMarkdownAstNow(text: string): MarkdownAstRoot | null {
  const value = String(text ?? '');
  const cached = readCachedStreamingMarkdownAst(value);
  if (cached) return cached;
  if (!value || !canSyncParseMarkdown(value)) return null;
  return parsedOnPage(value);
}

/** Whether a reply an entry shows is left to the parser worker: longer than a frame parses, with the worker up and no
 *  other long text running on it. */
export function entryParseLeavesPage(text: string): boolean {
  const short = SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS;
  return text.length > short && workerHost.reaches(text, short);
}

/** How long an entry waits for the worker to parse `text` before the page parses it: four times what the page takes
 *  (1.25 ms per 1024 units, above; with formulas 2.6 times that, measured on 91k units with 570 of them), so a busy or
 *  silent worker costs the entry a bounded share of that parse. */
export function entryParseWaitMs(text: string): number {
  return (4 * 1.25 * text.length * (containsMarkdownMath(text) ? 2.6 : 1)) / 1024;
}

/** The page's parse of a reply whose entry waited for the worker long enough. It always ends: a parser, or math, not
 *  loaded yet is waited for, and a text the page cannot parse is plain text. */
export async function parseLateEntryMarkdownAst(text: string): Promise<MarkdownAstRoot> {
  const now = parseEntryMarkdownAstNow(text);
  if (now) return now;
  try {
    const module = await loadRendererParser();
    if (containsMarkdownMath(text)) await module.loadMarkdownMathSupport();
  } catch {
    // Parsed with what did load, below.
  }
  return parseEntryMarkdownAstNow(text) ?? rendererParser?.(text) ?? plainMarkdownAst(text);
}

/** The intent to open a session: the parser worker is up by the time its rows need it. */
export function warmMarkdownWorker(): void {
  ensureVisibilityListener();
  syncWorkerIdlePolicy();
  workerHost.warm();
}

/** The replies a session about to open shows first, in that order, parsed off the main thread ahead of its rows. The
 *  first is sent at once ('high'), so the worker parses it while the page mounts the rows. */
export function prepareMarkdownAsts(texts: readonly string[]): void {
  if (!workerHost.available) return;
  let priority: MarkdownParsePriority = 'high';
  for (const text of texts) {
    if (!text || text.length > AST_CACHE_MAX_ENTRY_CHARACTERS || astCache.peek(text)) continue;
    void parseStreamingMarkdownAst(text, true, priority);
    priority = 'normal';
  }
}

/** The page's parse of `text`, kept as any parse is; a parse of it still queued for the worker takes it instead of
 *  running. */
function parsedOnPage(value: string): MarkdownAstRoot | null {
  const root = rendererParser?.(value) ?? null;
  if (!root) return null;
  rememberStreamingMarkdownAst(value, root);
  if (inFlight.has(value)) workerHost.settle(value, root);
  return root;
}

/** `text` as one paragraph of plain text: what a reply whose parse failed shows. */
function plainMarkdownAst(text: string): MarkdownAstRoot {
  return {
    type: 'root',
    children: [{ type: 'element', tagName: 'p', properties: {}, children: [{ type: 'text', value: text }] }],
  } as unknown as MarkdownAstRoot;
}

let parsersFail = false;
/** Test seam: every parser throws, as when its script chunk cannot be loaded or its processor fails on a text. */
export function _failMarkdownParsersForTest(fail: boolean): void {
  parsersFail = fail;
  pageParseFailed.clear();
}

/** Texts the page's parser threw on: they parse off the commit (worker, then page, then plain text), never in it again. */
const pageParseFailed = new Set<string>();
const PAGE_PARSE_FAILED_MAX = 64;

/** The page's parse of `text` in the commit that shows it; null when its processor throws. */
function parseOnPage(module: typeof import('./markdown-ast'), text: string): MarkdownAstRoot | null {
  try {
    if (parsersFail) throw new Error('no parser');
    return module.parseMarkdownToHast(text);
  } catch {
    if (pageParseFailed.size >= PAGE_PARSE_FAILED_MAX) pageParseFailed.clear();
    pageParseFailed.add(text);
    return null;
  }
}

/** `remember: false` is for a live tail: each snapshot is a transient prefix
 *  that would otherwise evict settled history ASTs from the cache. */
export function parseStreamingMarkdownAst(
  text: string,
  remember = true,
  priority: MarkdownParsePriority = 'high'
): Promise<MarkdownAstRoot> {
  const value = String(text ?? '');
  const cached = readCachedStreamingMarkdownAst(value);
  if (cached) return Promise.resolve(cached);
  const pending = inFlight.get(value);
  if (pending) {
    workerHost.promote(value, priority);
    pending.remember ||= remember;
    return pending.request;
  }
  const parse = (): Promise<MarkdownAstRoot> => {
    if (parsersFail) return Promise.reject<MarkdownAstRoot>(new Error('no parser'));
    if (workerHost.available) {
      ensureVisibilityListener();
      syncWorkerIdlePolicy();
      return workerHost.parse(value, priority).catch(() => parseMarkdownOnRenderer(value));
    }
    return parseMarkdownOnRenderer(value);
  };
  const request = parse()
    .then((root) => {
      if (inFlight.get(value)?.remember) rememberStreamingMarkdownAst(value, root);
      return root;
    })
    // The parser could not be loaded: the parse ends all the same, as the text itself.
    // It is not remembered, so a later mount asks again.
    .catch(() => plainMarkdownAst(value))
    .finally(() => {
      inFlight.delete(value);
    });
  inFlight.set(value, { request, remember });
  return request;
}

export function parseLiveMarkdownAst(text: string): Promise<MarkdownAstRoot> {
  return parseStreamingMarkdownAst(text, false);
}

const PREFETCH_CONCURRENCY = 1;
/** What texts parsed ahead hold of the cache at most: with room left for one more, none nearer the reader goes for it. */
const PREFETCH_MAX_CHARACTERS = AST_CACHE_TOTAL_CHARACTERS - AST_CACHE_MAX_CHARACTERS - AST_CACHE_MAX_ENTRY_CHARACTERS;
/** What one opening of a conversation has read ahead. */
interface PrefetchOpening {
  texts: Iterable<string>;
  /** What tells the texts given to a parser so far (`textMark`): one whose parse failed, or was not kept, is not tried
   *  again. */
  readonly tried: Set<string>;
}
const prefetches = new Set<PrefetchOpening>();
const textMark = (text: string): string => `${text.length}:${textHash(text)}`;
/** The one asked for last, while it has texts left. */
let prefetching: PrefetchOpening | null = null;
let prefetchScheduled = false;
let prefetchRunning = 0;

function schedulePrefetchTurn(run: (deadline?: IdleDeadline) => void): void {
  if (typeof requestIdleCallback === 'function') {
    requestIdleCallback((deadline) => run(deadline), { timeout: 100 });
  } else {
    setTimeout(() => run(), 0);
  }
}

/** The first text asked for that has no parse and was not tried, while those before it leave the cache room for it. */
function nextToPrefetch({ texts, tried }: PrefetchOpening): string | undefined {
  const parsed: string[] = [];
  let held = 0;
  for (const text of texts) {
    if (!text || text.length > AST_CACHE_MAX_ENTRY_CHARACTERS) continue;
    const root = astCache.peek(text);
    if (root) {
      held += markdownAstCacheChars(root, text);
      if (held > PREFETCH_MAX_CHARACTERS || parsed.push(text) >= AST_CACHE_MAX_ENTRIES - 1) return undefined;
    } else if (!inFlight.has(text) && !tried.has(textMark(text))) {
      // The cache lets go of what was read longest ago: the nearest are read last.
      for (const near of parsed.reverse()) astCache.get(near);
      return text;
    }
  }
  return undefined;
}

function pumpMarkdownPrefetch(): void {
  if (prefetchScheduled || prefetchRunning >= PREFETCH_CONCURRENCY || !prefetching) return;
  if (!workerHost.available && typeof parserLoad === 'object') return;
  prefetchScheduled = true;
  schedulePrefetchTurn((deadline) => {
    prefetchScheduled = false;
    if (deadline && deadline.timeRemaining() <= 0 && !deadline.didTimeout) {
      pumpMarkdownPrefetch();
      return;
    }
    if (!prefetching) return;
    const text = nextToPrefetch(prefetching);
    if (text === undefined) {
      prefetching = null;
      return;
    }
    prefetching.tried.add(textMark(text));
    prefetchRunning += 1;
    void parseStreamingMarkdownAst(text, true, 'low')
      .catch(() => undefined)
      .finally(() => {
        prefetchRunning = Math.max(0, prefetchRunning - 1);
        pumpMarkdownPrefetch();
      });
  });
}

export interface MarkdownPrefetch {
  /** Settled `texts` parse across idle turns, one a turn, so that a row mounts from the cache instead of parsing in the
   *  commit that shows it. The nearest the reader come first: `texts` is read again from its start at each turn, as far
   *  as the first still to try, and stops at what the cache holds. The next call, of any opening, takes its place. */
  ask(texts: Iterable<string>): void;
  /** The conversation is left: nothing more of it is read ahead. */
  close(): void;
}

/** A conversation opens: its replies are read ahead, each text once however its parse ends. */
export function openMarkdownPrefetch(): MarkdownPrefetch {
  const opening: PrefetchOpening = { texts: [], tried: new Set() };
  prefetches.add(opening);
  return {
    ask(texts) {
      opening.texts = texts;
      prefetching = opening;
      pumpMarkdownPrefetch();
    },
    close() {
      prefetches.delete(opening);
      if (prefetching === opening) prefetching = null;
    },
  };
}

/** Whether no commit parses `text` itself (SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS), and a parse of it made ahead would be
 *  kept for it but is not there yet. */
export function wantsMarkdownParse(text: string): boolean {
  return (
    text.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS &&
    text.length <= AST_CACHE_MAX_ENTRY_CHARACTERS &&
    !astCache.peek(text)
  );
}

interface QueuedMarkdownAstRequest {
  text: string;
  resolve(root: MarkdownAstRoot, text: string): void;
  reject?(error: Error, text: string): void;
}

// Parsing is deliberately single-flight per live block. If token publications
// outrun the worker, retain only the newest waiting value instead of queueing
// a full GFM parse for every obsolete 80ms snapshot.
export class LatestMarkdownAstQueue {
  private running = false;
  private disposed = false;
  private latest: QueuedMarkdownAstRequest | null = null;

  constructor(private readonly parse: (text: string) => Promise<MarkdownAstRoot> = parseStreamingMarkdownAst) {}

  request(
    text: string,
    resolve: QueuedMarkdownAstRequest['resolve'],
    reject?: QueuedMarkdownAstRequest['reject']
  ): void {
    if (this.disposed) return;
    this.latest = { text: String(text ?? ''), resolve, reject };
    this.drain();
  }

  dispose(): void {
    this.disposed = true;
    this.latest = null;
  }

  private drain(): void {
    if (this.disposed || this.running || !this.latest) return;
    const request = this.latest;
    this.latest = null;
    this.running = true;
    void this.parse(request.text)
      .then(
        (root) => {
          if (!this.disposed) request.resolve(root, request.text);
        },
        (error) => {
          if (!this.disposed) {
            request.reject?.(error instanceof Error ? error : new Error(String(error)), request.text);
          }
        }
      )
      .finally(() => {
        this.running = false;
        this.drain();
      });
  }
}

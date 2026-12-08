import { randomUUID } from 'node:crypto';
import { mkdir, readFile, rename, rm, stat, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { backup, DatabaseSync } from 'node:sqlite';

const HISTORY_LIMIT = 10_000;
const CHROME_EPOCH_OFFSET_MS = 11_644_473_600_000;
const DEFAULT_HISTORY_CACHE_IDLE_MS = 60_000;

export interface BrowserHistoryEntry {
  url: string;
  title: string;
  lastVisitAt: number;
  visitCount: number;
}

export interface HistoryFileIdentity {
  mtimeMs: number;
  size: number;
  ino: number;
  ctimeMs: number;
}

type IdleTimerHandle = ReturnType<typeof setTimeout>;

interface CachedHistory {
  identity: HistoryFileIdentity;
  entries: BrowserHistoryEntry[];
}

interface InFlightHistoryLoad {
  generation: number;
  identity: HistoryFileIdentity;
  promise: Promise<BrowserHistoryEntry[]>;
}

interface HistoryCacheSlot {
  generation: number;
  cached: CachedHistory | null;
  inFlight: InFlightHistoryLoad | null;
  idleTimer: IdleTimerHandle | null;
}

interface HistoryCacheRuntime {
  idleMs: number;
  stat: (path: string) => Promise<HistoryFileIdentity>;
  readFile: (path: string, encoding: 'utf8') => Promise<string>;
  parseJson: (raw: string) => unknown;
  setTimeout: (fn: () => void, ms: number) => IdleTimerHandle;
  clearTimeout: (timer: IdleTimerHandle) => void;
}

const defaultHistoryCacheRuntime = (): HistoryCacheRuntime => ({
  idleMs: DEFAULT_HISTORY_CACHE_IDLE_MS,
  stat: async (path) => {
    const info = await stat(path);
    return { mtimeMs: info.mtimeMs, size: info.size, ino: info.ino, ctimeMs: info.ctimeMs };
  },
  readFile: (path, encoding) => readFile(path, encoding),
  parseJson: (raw) => JSON.parse(raw),
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (timer) => globalThis.clearTimeout(timer),
});

let cacheRuntime: HistoryCacheRuntime = defaultHistoryCacheRuntime();
const historyCache = new Map<string, HistoryCacheSlot>();

function cacheKeyFor(historyFile: string): string {
  const resolved = resolve(historyFile);
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
}

function getCacheSlot(historyFile: string): HistoryCacheSlot {
  const key = cacheKeyFor(historyFile);
  let slot = historyCache.get(key);
  if (!slot) {
    slot = { generation: 0, cached: null, inFlight: null, idleTimer: null };
    historyCache.set(key, slot);
  }
  return slot;
}

function sameFileIdentity(left: HistoryFileIdentity, right: HistoryFileIdentity): boolean {
  return (
    left.mtimeMs === right.mtimeMs &&
    left.size === right.size &&
    left.ino === right.ino &&
    left.ctimeMs === right.ctimeMs
  );
}

function clearSlotIdleTimer(slot: HistoryCacheSlot): void {
  if (slot.idleTimer === null) return;
  const timer = slot.idleTimer;
  slot.idleTimer = null;
  cacheRuntime.clearTimeout(timer);
}

function armSlotIdleTimer(slot: HistoryCacheSlot): void {
  clearSlotIdleTimer(slot);
  if (!slot.cached || !Number.isFinite(cacheRuntime.idleMs) || cacheRuntime.idleMs < 0) return;
  const timer = cacheRuntime.setTimeout(() => {
    if (slot.idleTimer === timer) slot.idleTimer = null;
    slot.cached = null;
  }, cacheRuntime.idleMs);
  if (timer && typeof (timer as { unref?: () => void }).unref === 'function') {
    (timer as { unref: () => void }).unref();
  }
  slot.idleTimer = timer;
}

/** Invalidate the cached history array for `historyFile` and advance its generation
 *  so any in-flight read started before this point neither publishes nor returns stale data. */
export function invalidateImportedHistoryCache(historyFile: string): void {
  const slot = getCacheSlot(historyFile);
  slot.generation += 1;
  slot.cached = null;
  slot.inFlight = null;
  clearSlotIdleTimer(slot);
}

/** Read and parse `historyFile` with per-path caching, file-identity validation,
 *  in-flight coalescing, generation checks, and idle eviction. */
export async function readCachedImportedHistory(historyFile: string): Promise<BrowserHistoryEntry[]> {
  const slot = getCacheSlot(historyFile);
  const startGen = slot.generation;
  let identity: HistoryFileIdentity;
  try {
    identity = await cacheRuntime.stat(historyFile);
  } catch {
    if (slot.generation === startGen) {
      slot.cached = null;
      clearSlotIdleTimer(slot);
    }
    return [];
  }
  if (slot.generation !== startGen) return [];

  if (slot.cached && sameFileIdentity(slot.cached.identity, identity)) {
    armSlotIdleTimer(slot);
    return slot.cached.entries;
  }
  if (slot.cached) {
    slot.cached = null;
    clearSlotIdleTimer(slot);
  }

  if (slot.inFlight && slot.inFlight.generation === startGen && sameFileIdentity(slot.inFlight.identity, identity)) {
    const entries = await slot.inFlight.promise;
    if (slot.generation !== startGen) return [];
    return entries;
  }

  let currentInFlight: InFlightHistoryLoad | null = null;
  const loadPromise = (async (): Promise<BrowserHistoryEntry[]> => {
    try {
      const raw = await cacheRuntime.readFile(historyFile, 'utf8');
      if (slot.generation !== startGen) return [];
      const parsed = cacheRuntime.parseJson(raw);
      if (!Array.isArray(parsed)) {
        if (slot.generation === startGen) {
          slot.cached = null;
          clearSlotIdleTimer(slot);
        }
        return [];
      }
      const entries = parsed as BrowserHistoryEntry[];
      if (slot.generation !== startGen) return [];
      slot.cached = { identity, entries };
      armSlotIdleTimer(slot);
      return entries;
    } catch {
      if (slot.generation === startGen) {
        slot.cached = null;
        clearSlotIdleTimer(slot);
      }
      return [];
    } finally {
      if (currentInFlight && slot.inFlight === currentInFlight) {
        slot.inFlight = null;
      }
    }
  })();

  currentInFlight = { generation: startGen, identity, promise: loadPromise };
  slot.inFlight = currentInFlight;
  const entries = await loadPromise;
  if (slot.generation !== startGen) return [];
  return entries;
}

/** Test hook to configure idle timeout, clock, or fs/parse wrappers without sleeping. */
export function configureImportedHistoryCacheForTesting(overrides?: Partial<HistoryCacheRuntime>): () => void {
  const previous = { ...cacheRuntime };
  cacheRuntime = overrides ? { ...cacheRuntime, ...overrides } : defaultHistoryCacheRuntime();
  return () => {
    cacheRuntime = previous;
  };
}

/** Test hook returning cache diagnostics for a history file path. */
export function getImportedHistoryCacheStateForTesting(historyFile: string): {
  generation: number;
  hasCached: boolean;
  hasInFlight: boolean;
  hasIdleTimer: boolean;
} {
  const slot = historyCache.get(cacheKeyFor(historyFile));
  return {
    generation: slot?.generation ?? 0,
    hasCached: Boolean(slot?.cached),
    hasInFlight: Boolean(slot?.inFlight),
    hasIdleTimer: slot ? slot.idleTimer !== null : false,
  };
}

/** Test hook clearing all cached slots and timers between tests. */
export function clearImportedHistoryCacheForTesting(): void {
  for (const slot of historyCache.values()) clearSlotIdleTimer(slot);
  historyCache.clear();
}

async function snapshotSqlite(source: string, destination: string): Promise<void> {
  await mkdir(dirname(destination), { recursive: true });
  const database = new DatabaseSync(source, { readOnly: true });
  try {
    await backup(database, destination);
  } finally {
    database.close();
  }
}

function chromeTimeToUnixMilliseconds(value: unknown): number {
  if (typeof value === 'bigint') {
    if (value <= 0n) return 0;
    return Math.max(0, Number(value / 1_000n) - CHROME_EPOCH_OFFSET_MS);
  }
  const micros = Number(value);
  if (!Number.isFinite(micros) || micros <= 0) return 0;
  return Math.max(0, Math.trunc(micros / 1_000 - CHROME_EPOCH_OFFSET_MS));
}

function readChromeVisits(snapshot: string): BrowserHistoryEntry[] {
  const database = new DatabaseSync(snapshot, { readOnly: true });
  try {
    const statement = database.prepare(`
          SELECT url, title, last_visit_time, visit_count
          FROM urls
          WHERE hidden = 0 AND (url LIKE 'http://%' OR url LIKE 'https://%')
          ORDER BY last_visit_time DESC
          LIMIT ?
        `);
    statement.setReadBigInts(true);
    const rows = statement.all(BigInt(HISTORY_LIMIT)) as Array<Record<string, unknown>>;
    return rows
      .map((row) => ({
        url: String(row.url || ''),
        title: String(row.title || ''),
        lastVisitAt: chromeTimeToUnixMilliseconds(row.last_visit_time),
        visitCount: Math.max(0, Number(row.visit_count) || 0),
      }))
      .filter((entry) => Boolean(entry.url));
  } finally {
    database.close();
  }
}

async function mergeIntoHistoryFile(historyFile: string, imported: BrowserHistoryEntry[]): Promise<void> {
  let existing: BrowserHistoryEntry[] = [];
  try {
    existing = JSON.parse(await readFile(historyFile, 'utf8')) as BrowserHistoryEntry[];
  } catch {
    existing = [];
  }
  const merged = new Map<string, BrowserHistoryEntry>();
  for (const entry of [...imported, ...existing]) {
    const current = merged.get(entry.url);
    if (!current || entry.lastVisitAt > current.lastVisitAt) merged.set(entry.url, entry);
  }
  const history = [...merged.values()]
    .sort((left, right) => right.lastVisitAt - left.lastVisitAt)
    .slice(0, HISTORY_LIMIT);
  const temporary = `${historyFile}.tmp-${randomUUID()}`;
  await mkdir(dirname(historyFile), { recursive: true });
  await writeFile(temporary, `${JSON.stringify(history)}\n`, { encoding: 'utf8', mode: 0o600 });
  invalidateImportedHistoryCache(historyFile);
  try {
    await rename(temporary, historyFile);
  } finally {
    invalidateImportedHistoryCache(historyFile);
  }
}

/** Copy a Chrome History database through a private snapshot and merge its
 *  visits into the imported-history file, newest first. Returns the number of
 *  entries read from Chrome. */
export async function importChromeHistory(
  sourceHistory: string,
  jobRoot: string,
  historyFile: string
): Promise<number> {
  const snapshot = join(jobRoot, 'History');
  try {
    await rm(jobRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    await snapshotSqlite(sourceHistory, snapshot);
    const imported = readChromeVisits(snapshot);
    await mergeIntoHistoryFile(historyFile, imported);
    return imported.length;
  } finally {
    await rm(jobRoot, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
  }
}

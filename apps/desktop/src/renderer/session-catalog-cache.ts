import type { DesktopSessionSummary } from '../shared/contract';
import { catalogStorageKey, catalogStorageScope } from './catalog-storage-scope';
import { profileCacheStorage } from './profile-cache-storage';
import { contentLocalStorage } from './remote-conversation-privacy';
import { cachedSessionRow, finiteNumber } from './session-catalog-row';

const SESSION_CATALOG_STORAGE_KEY = 'mixdog.desktop-session-catalog.v1';
const SESSION_CATALOG_LIMIT = 500;

// Version 1 dropped `agentSession`, so its rows painted every agent's worker session in the sidebar until the host
// catalog arrived: a cache of that version is not read.
const SESSION_CATALOG_VERSION = 2;

interface CachedSessionCatalog {
  version: typeof SESSION_CATALOG_VERSION;
  updatedAt: number;
  rows: DesktopSessionSummary[];
}

function normalizeCachedSessionCatalog(value: unknown): CachedSessionCatalog {
  const record =
    value && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
  if (record?.version !== SESSION_CATALOG_VERSION) return { version: SESSION_CATALOG_VERSION, updatedAt: 0, rows: [] };
  const rows: DesktopSessionSummary[] = [];
  const seen = new Set<string>();
  for (const raw of Array.isArray(record.rows) ? record.rows : []) {
    const row = cachedSessionRow(raw);
    if (!row || seen.has(row.id)) continue;
    seen.add(row.id);
    rows.push(row);
    if (rows.length >= SESSION_CATALOG_LIMIT) break;
  }
  return {
    version: SESSION_CATALOG_VERSION,
    updatedAt: finiteNumber(record.updatedAt),
    rows,
  };
}

/** The desktop's profile file; the phone and browser surfaces keep the catalog as they keep content. */
const catalogStorage = () => profileCacheStorage('session-catalog') ?? contentLocalStorage();

export function readCachedSessionCatalog(): DesktopSessionSummary[] {
  try {
    const stored = JSON.parse(catalogStorage().getItem(catalogStorageKey(SESSION_CATALOG_STORAGE_KEY)) || 'null');
    return normalizeCachedSessionCatalog(stored).rows;
  } catch {
    return [];
  }
}

/** The text this window last handed to the main process, which alone keeps it (the window's own file). */
let handedToMain = '';

export function writeCachedSessionCatalog(rows: DesktopSessionSummary[], scope = catalogStorageScope()): void {
  const normalized = normalizeCachedSessionCatalog({ version: SESSION_CATALOG_VERSION, updatedAt: 0, rows }).rows;
  // Derived from the rows, never the clock: unchanged rows are unchanged bytes, which are not handed over again.
  const updatedAt = normalized.reduce((latest, row) => Math.max(latest, row.activityAt ?? 0, row.updatedAt), 0);
  const catalog: CachedSessionCatalog = { version: SESSION_CATALOG_VERSION, updatedAt, rows: normalized };
  try {
    const text = JSON.stringify(catalog);
    if (profileCacheStorage('session-catalog')) {
      if (text === handedToMain) return;
      handedToMain = text;
    }
    catalogStorage().setItem(catalogStorageKey(SESSION_CATALOG_STORAGE_KEY, scope), text);
  } catch {
    // The authoritative live catalog remains usable when storage is unavailable.
  }
}

let pendingCatalogRows: { rows: DesktopSessionSummary[]; scope: string } | null = null;
let pendingCatalogTimer: number | undefined;

/** Keep live sidebar publication immediate while coalescing the synchronous
 * JSON persistence that is only used for the next app startup. The desktop
 * hands every catalog to the main process at once: main coalesces the disk
 * writes and still holds the latest one when the app quits. */
export function scheduleCachedSessionCatalogWrite(rows: DesktopSessionSummary[]): void {
  if (profileCacheStorage('session-catalog')) {
    writeCachedSessionCatalog(rows);
    return;
  }
  pendingCatalogRows = { rows, scope: catalogStorageScope() };
  if (pendingCatalogTimer !== undefined) return;
  pendingCatalogTimer = window.setTimeout(flushCachedSessionCatalogWrite, 1_000);
}

/** Commit the latest coalesced catalog before a renderer navigation/exit. */
export function flushCachedSessionCatalogWrite(): void {
  if (pendingCatalogTimer !== undefined) {
    window.clearTimeout(pendingCatalogTimer);
    pendingCatalogTimer = undefined;
  }
  const pending = pendingCatalogRows;
  pendingCatalogRows = null;
  if (pending) writeCachedSessionCatalog(pending.rows, pending.scope);
}

if (typeof window !== 'undefined') {
  window.addEventListener('pagehide', flushCachedSessionCatalogWrite);
}

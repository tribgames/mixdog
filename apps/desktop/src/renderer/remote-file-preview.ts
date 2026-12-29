import type { DesktopApi, PreviewDownloadOptions } from '../shared/contract';
import { filePreviewTypeForPath } from '../shared/file-preview';
import {
  MAX_VISUALIZE_SOURCE_BYTES,
  type VisualizePaneSource,
  type VisualizePaneText,
  type VisualizeRemotePaneFile,
  type VisualizeResourceFailure,
} from '../shared/visualize';
import {
  concat,
  createRemoteByteBudget,
  isPreviewCancelled,
  rangeBytes,
  readRemoteFile,
  REMOTE_PREVIEW_MAX_BYTES,
  releaseRemoteFileResume,
  shareRemoteFileResume,
  type Call,
  type RangeResult,
} from './remote-file-range';
import { downloadCall, previewCancelled, untilAborted } from './remote-read-stop';
import { t } from './i18n';
import { isRemoteConnectionInterruptedError } from './remote-connection-state';
import { translateRangeError } from './page-fetch-bridge';
import { buildPageSrcdoc, buildPageSrcdocDetailed, resolvePageReference } from './remote-page-inliner';
import { registerIdleReclaim } from './idle-reclaim';
import { enforceRendererCacheBudget, registerBudgetedCache } from './renderer-cache-budget';
import type { RemotePageCache } from './remote-page-cache';
import { dropFittedPicture } from './fitted-picture';
import { askPicture, takePicture } from './remote-fitted-picture';
import { fileBlob, laneBytes, type LeasedFile } from './remote-lane-file';
import { type LaneUrl, mediaLaneAnswers } from './remote-media-lane';
import { createPageBuilds } from './remote-page-builds';
import { documentReferences } from './remote-page-references';
import { createPaneFiles } from './remote-pane-files';
import { createPanePage } from './remote-pane-page';
import {
  getMediaSessionEpoch,
  hasMediaSessionListeners,
  notifyMediaSessionChanged,
  subscribeMediaSession,
} from './remote-media-session-state';

import { useCallback, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { useSurfaceActive } from './surface-activity';

export { createRemotePageCache, type RemotePageCache } from './remote-page-cache';
export { getMediaSessionEpoch, notifyMediaSessionChanged, subscribeMediaSession } from './remote-media-session-state';

/** Changes whenever the media session does; list it in the dependencies of an
 *  effect that calls `previewProjectFile` to re-resolve after a reconnect. */
export function useMediaSessionEpoch(): number {
  return useSyncExternalStore(subscribeMediaSession, getMediaSessionEpoch, getMediaSessionEpoch);
}

type BlobUrlOwner = {
  onLeaseReleased(url: string): void;
};

const REVOKED_BLOB_HISTORY_LIMIT = 1024;
const liveBlobUrlOwners = new Map<string, BlobUrlOwner>();
const revokedBlobUrls = new Set<string>();
const heldBlobUrls = new Map<string, number>();

function recordRevokedBlobUrl(url: string): void {
  revokedBlobUrls.delete(url);
  revokedBlobUrls.add(url);
  if (revokedBlobUrls.size > REVOKED_BLOB_HISTORY_LIMIT) {
    const oldest = revokedBlobUrls.values().next().value;
    if (oldest !== undefined) revokedBlobUrls.delete(oldest);
  }
}

function isManagedBlobUrl(url: string): boolean {
  return liveBlobUrlOwners.has(url) || revokedBlobUrls.has(url);
}

/** Pins a live remote preview `blob:` URL while an active view displays it.
 *  Returns `null` when `url` is a `blob:` URL not currently live in the cache. */
export function retainBlobPreviewUrl(url: string): (() => void) | null {
  if (!url?.startsWith('blob:')) return () => {};
  const owner = liveBlobUrlOwners.get(url);
  if (!owner) return null;
  heldBlobUrls.set(url, (heldBlobUrls.get(url) ?? 0) + 1);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    const count = (heldBlobUrls.get(url) ?? 1) - 1;
    if (count > 0) {
      heldBlobUrls.set(url, count);
      return;
    }
    heldBlobUrls.delete(url);
    owner.onLeaseReleased(url);
  };
}

export interface BlobPreviewLeaseController {
  /** Acquires a synchronous lease for `url` across async resolution until React commits. */
  hold(url: string): void;
  /** Releases any pending uncommitted lease (e.g., on reload or cancellation). */
  releasePending(): void;
}

/** Holds a cache lease for a remote preview `blob:` URL while this surface is active;
 *  calls `onRevoked` if a managed blob URL was revoked before or after render.
 *  Callers resolving previews asynchronously can call `hold(url)` synchronously upon
 *  settlement so the blob stays pinned until React commits the active lease. */
export function useBlobPreviewLease(url: string, onRevoked: () => void): BlobPreviewLeaseController {
  const surfaceActive = useSurfaceActive();
  const managedUrlRef = useRef('');
  const onRevokedRef = useRef(onRevoked);
  onRevokedRef.current = onRevoked;
  const mountedRef = useRef(true);
  const activeLeaseRef = useRef<{ url: string; release: () => void } | null>(null);
  const pendingLeaseRef = useRef<{ url: string; release: () => void } | null>(null);
  if (url && isManagedBlobUrl(url)) managedUrlRef.current = url;

  const releasePending = useCallback(() => {
    const pending = pendingLeaseRef.current;
    if (!pending) return;
    pendingLeaseRef.current = null;
    pending.release();
  }, []);

  const hold = useCallback((nextUrl: string) => {
    const previous = pendingLeaseRef.current;
    if (!mountedRef.current || !nextUrl?.startsWith('blob:')) {
      if (previous) {
        pendingLeaseRef.current = null;
        previous.release();
      }
      return;
    }
    if (isManagedBlobUrl(nextUrl)) managedUrlRef.current = nextUrl;
    if (previous?.url === nextUrl) return;
    let nextPending: { url: string; release: () => void } | null = null;
    if (activeLeaseRef.current?.url !== nextUrl) {
      const release = retainBlobPreviewUrl(nextUrl);
      if (release) nextPending = { url: nextUrl, release };
    }
    pendingLeaseRef.current = nextPending;
    if (previous) previous.release();
  }, []);

  useLayoutEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      releasePending();
    };
  }, [releasePending]);

  useLayoutEffect(() => {
    if (!url?.startsWith('blob:')) {
      activeLeaseRef.current = null;
      return;
    }
    if (isManagedBlobUrl(url)) managedUrlRef.current = url;
    if (!surfaceActive) {
      activeLeaseRef.current = null;
      if (pendingLeaseRef.current?.url === url) releasePending();
      return;
    }
    const release = retainBlobPreviewUrl(url);
    if (release) {
      activeLeaseRef.current = { url, release };
      if (pendingLeaseRef.current?.url === url) releasePending();
      return () => {
        if (activeLeaseRef.current?.release === release) activeLeaseRef.current = null;
        release();
      };
    }
    activeLeaseRef.current = null;
    if (pendingLeaseRef.current?.url === url) releasePending();
    if (managedUrlRef.current === url) onRevokedRef.current();
  }, [url, surfaceActive, releasePending]);

  useLayoutEffect(() => {
    if (pendingLeaseRef.current?.url === url) releasePending();
  });

  return useMemo(() => ({ hold, releasePending }), [hold, releasePending]);
}

const BLOB_CACHE_LIMIT = 48;
const BLOB_CACHE_MAX_CHARS = 24 * 1024 * 1024;

/** A whole-file download's options for `readRemoteFile`: its progress, its restart and the token it goes on from. */
const downloadRead = (download?: PreviewDownloadOptions) => ({
  onProgress: download?.onProgress,
  onRestart: download?.onRestart,
  resume: download?.resume,
});

/** `work`, a preview load given `download`: a load that succeeds by any route (whole, streamed, already cached) or fails lets
 *  its kept bytes go. A lost connection keeps them for the next load; a stop leaves them to the caller, whose next load may
 *  already go on from them (Cancel and closing the preview let them go there). */
function settleResume<T>(work: Promise<T>, download?: PreviewDownloadOptions): Promise<T> {
  const token = download?.resume;
  if (!token) return work;
  return work.then(
    (value) => {
      releaseRemoteFileResume(token);
      return value;
    },
    (error: unknown) => {
      if (!isRemoteConnectionInterruptedError(error) && !isPreviewCancelled(error)) releaseRemoteFileResume(token);
      throw error;
    }
  );
}

/** A visualize pane's content for a paired client (main/remote-visualize.ts):
 *  the same bounded range reads and caps as file previews, addressed by tab
 *  and working-directory-relative path. Pages become a self-contained
 *  document with their relative assets inlined, plus a `fetch` the page
 *  bridge serves the page's own requests with; an image comes as this screen
 *  fits it; audio, video and an image the host does not fit stream on the
 *  encrypted media lane when `laneUrl` yields one that answers; everything
 *  else (and media without the lane) becomes a blob: URL the caller revokes. */
export function readRemoteVisualizePane(
  call: Call,
  sessionId: string,
  tabId: string,
  index: number,
  laneUrl?: LaneUrl,
  /** This connection's built pages (none: every page is read). */
  pages?: RemotePageCache,
  /** A media pane read whole (no lane): its progress and stop. */
  download?: PreviewDownloadOptions
): Promise<VisualizePaneSource> {
  return settleResume(readPane(call, sessionId, tabId, index, laneUrl, pages, download), download);
}

async function readPane(
  call: Call,
  sessionId: string,
  tabId: string,
  index: number,
  laneUrl?: LaneUrl,
  pages?: RemotePageCache,
  download?: PreviewDownloadOptions
): Promise<VisualizePaneSource> {
  // The page builder and the whole-file reader speak the preview range call;
  // route it to the pane's own range method.
  const paneCallOver =
    (over: Call): Call =>
    <T>(method: string, params: unknown[] = [], signal?: AbortSignal) => {
      if (method !== 'previewProjectFileRange') return Promise.reject(new Error(`Unsupported pane call ${method}.`));
      // The pane index scopes `rel` to that pane's root (a kept version's
      // snapshot or the live files).
      return over<T>('visualizePaneRange', [sessionId, tabId, params[1], params[3], params[4], index], signal);
    };
  const paneCall = paneCallOver(call);
  const pane = [sessionId, tabId, index].join('\0');
  const life = pageLife(call, download?.signal);
  const panePage = createPanePage(
    paneCallOver(life.call),
    (asks, room) => life.call('visualizePaneAssets', [sessionId, tabId, index, asks, room]),
    (options) => life.call('visualizePaneFile', [sessionId, tabId, index, { page: true, ...options }]),
    pages,
    pane,
    life.signal,
    true,
    laneUrl
  );
  const fit = askPicture(pages, pane);
  // The host authorizes every load here (containment re-checked), cached or not.
  const meta = await panePage.open(download?.asFile ? undefined : fit);
  if (meta.kind === 'html' && meta.assets) return life.loaded(panePage.load(meta));
  if (meta.kind === 'html') {
    // A revision bump with the same content (a reopen, a reload racing an
    // open, a reconnect) reuses the page this connection already built; only
    // the host's content identity keys it.
    const { contentId } = meta;
    const files = createPaneFiles(paneCall, ['', null], null);
    const onDocument = (doc: Document): void => files.want(documentReferences(doc, meta.rel, false));
    const built =
      pages && contentId
        ? await pages.page([sessionId, tabId, index, meta.rel, contentId].join('\0'), () =>
            buildKeptPage(files.read, onDocument, meta.rel, contentId)
          )
        : await (async () => {
            const resourceFailures: VisualizeResourceFailure[] = [];
            const srcdoc = await buildPageSrcdoc(files.read, '', meta.rel, null, {
              onFailure: (failure) => resourceFailures.push(failure),
              onDocument,
              bridged: true,
              framed: true,
            });
            return { srcdoc, resourceFailures };
          })();
    const fetchBudget = createRemoteByteBudget(REMOTE_PREVIEW_MAX_BYTES);
    return {
      kind: 'html',
      srcdoc: built.srcdoc,
      page: meta.rel,
      ...(contentId ? { contentId } : {}),
      ...(built.resourceFailures.length ? { resourceFailures: [...built.resourceFailures] } : {}),
      // The page's own fetch/XHR, over this load's call (never a cached one):
      // resolved against the page here, contained and typed by the host
      // exactly like an inlined asset, with all in-flight reads bounded together.
      fetch: async (reference) => {
        const path = resolvePageReference(meta.rel, reference);
        if (!path) throw new Error(t('The page may only read its own project files.'));
        const file = await readRemoteFile(paneCall, ['', path, null], REMOTE_PREVIEW_MAX_BYTES, {
          byteBudget: fetchBudget,
        }).catch(translateRangeError);
        return { bytes: concat(file.parts), mime: file.mime };
      },
      build: createPageBuilds({
        page: meta.rel,
        openFiles: (stop) => createPaneFiles(downloadCall(paneCall, stop), ['', null], null),
      }),
    };
  }
  const { mime, size, version, mediaAssetId } = meta;
  if (download?.asFile && version) {
    // Read piece by piece, so over the lane only where its URL names the version (a PC from before it answers ranges that do).
    const { mediaVersion } = meta;
    const laneOf = () => (mediaAssetId && mediaVersion && laneUrl?.(mediaAssetId, 'original', mediaVersion)) || '';
    const range = (offset: number, length: number, signal?: AbortSignal) =>
      downloadCall(paneCall, signal)<RangeResult>('previewProjectFileRange', ['', meta.rel, null, offset, length]);
    return { kind: meta.kind, file: { mime, size, version, laneUrl: laneOf, range } };
  }
  if (meta.kind === 'image') {
    const picture = takePicture(pages, pane, fit, meta, (signal) =>
      readOriginal(paneCall, ['', meta.rel, null], meta, laneUrl, signal)
    );
    if (picture) return { kind: meta.kind, url: picture.open() };
  }
  const streamUrl =
    mediaAssetId && (meta.kind === 'image' || meta.kind === 'audio' || meta.kind === 'video')
      ? laneUrl?.(mediaAssetId, 'original', meta.mediaVersion)
      : '';
  if (streamUrl && (await mediaLaneAnswers(streamUrl, meta.kind !== 'image')))
    return { kind: meta.kind, url: streamUrl };
  const target: [string, string, string | null] = ['', meta.rel, null];
  if (size > REMOTE_PREVIEW_MAX_BYTES) {
    const whole = await readOriginal(paneCall, target, meta, undefined, download?.signal, download?.onProgress);
    return { kind: meta.kind, url: URL.createObjectURL(whole) };
  }
  const file = await readRemoteFile(
    downloadCall(paneCall, download?.signal),
    target,
    REMOTE_PREVIEW_MAX_BYTES,
    downloadRead(download)
  ).catch(translateRangeError);
  return { kind: meta.kind, url: URL.createObjectURL(new Blob(file.parts as BlobPart[], { type: mime })) };
}

/** All of a file of any size, held as the browser holds a Blob: the original of a picture shown as the screen fits it, or a file too
 *  large to be read into memory. */
function readOriginal(
  call: Call,
  target: [string, string, string | null],
  file: LeasedFile & { mime: string },
  laneUrl: LaneUrl | undefined,
  signal = new AbortController().signal,
  onProgress?: (received: number, total: number) => void
): Promise<Blob> {
  const bytes = laneBytes(file, laneUrl, (offset, length, stop) =>
    downloadCall(call, stop)<RangeResult>('previewProjectFileRange', [...target, offset, length])
  );
  return fileBlob(bytes, file.mime, { signal, onProgress }).catch(translateRangeError);
}

/** How long a page's load goes on over `call`: `signal` ends it until the page is there, and the page's `close` from then on. */
function pageLife(call: Call, signal?: AbortSignal) {
  const life = new AbortController();
  const close = (): void => life.abort();
  if (signal?.aborted) close();
  signal?.addEventListener('abort', close);
  return {
    call: downloadCall(call, life.signal),
    signal: life.signal,
    async loaded(load: Promise<VisualizePaneSource>): Promise<VisualizePaneSource> {
      const page = await untilAborted(load, life.signal);
      signal?.removeEventListener('abort', close);
      return { ...page, close };
    },
  };
}

/** A page built for the cache: kept when it inlined no other file (it is only
 *  as fresh as those), any failures were final (over budget, missing, or
 *  containment), and it was built from exactly the bytes the host hashed into
 *  `contentId`. */
async function buildKeptPage(
  paneCall: Call,
  onDocument: (doc: Document) => void,
  rel: string,
  contentId: string
): Promise<{ srcdoc: string; resourceFailures: VisualizeResourceFailure[]; keep: boolean }> {
  // The main file's ranges by offset: they may answer out of order, and a restart after a version change asks for an offset again.
  const parts = new Map<number, Uint8Array>();
  let mainExact = true;
  const resourceFailures: VisualizeResourceFailure[] = [];
  const recording: Call = async <T>(method: string, params: unknown[] = []) => {
    const value = await paneCall<T>(method, params);
    if (params[1] === rel) {
      const offset = params[3] as number;
      if (parts.has(offset)) mainExact = false;
      else parts.set(offset, rangeBytes((value as RangeResult).data));
    }
    return value;
  };
  const built = await buildPageSrcdocDetailed(recording, '', rel, null, {
    onFailure: (failure) => resourceFailures.push(failure),
    onDocument,
    bridged: true,
    framed: true,
  });
  const ordered: Uint8Array[] = [];
  let read = 0;
  for (const [offset, bytes] of [...parts].sort(([a], [b]) => a - b)) {
    if (offset !== read) mainExact = false;
    ordered.push(bytes);
    read += bytes.length;
  }
  const subtle = globalThis.crypto?.subtle;
  if (!mainExact || built.inlinedSibling || !built.allFailuresFinal || !subtle) {
    return { srcdoc: built.html, resourceFailures, keep: false };
  }
  const digest = new Uint8Array(await subtle.digest('SHA-256', new Uint8Array(concat(ordered))));
  const hex = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
  return {
    srcdoc: built.html,
    resourceFailures,
    keep: hex === contentId.slice(contentId.lastIndexOf(':') + 1),
  };
}

/** An HTML pane's source for a paired client's source view: the start of the
 *  page file (at most MAX_VISUALIZE_SOURCE_BYTES) through the pane's own range
 *  method, so containment is checked by the host like any pane read. */
export async function readRemoteVisualizePaneText(
  call: Call,
  sessionId: string,
  tabId: string,
  index: number
): Promise<VisualizePaneText> {
  const meta = await call<VisualizeRemotePaneFile>('visualizePaneFile', [sessionId, tabId, index]);
  if (meta.kind !== 'html') throw new Error(t('Only HTML pages have a source view.'));
  const range = await call<RangeResult>('visualizePaneRange', [
    sessionId,
    tabId,
    meta.rel,
    0,
    MAX_VISUALIZE_SOURCE_BYTES,
    index,
  ]);
  const bytes = rangeBytes(range.data);
  return { text: new TextDecoder().decode(bytes), truncated: range.size > bytes.length };
}

let blobCacheSequence = 0;

function blobChars(bytes: number): number {
  return Math.ceil(Math.max(0, Number.isFinite(bytes) ? bytes : 0) / 2);
}

type BlobCacheEntry = {
  url: Promise<string>;
  resolvedUrl: string | null;
  chars: number;
};

/** Blob URL promises in use order; unpinned evicted, idle-reclaimed, or backgrounded URLs are revoked so a long session stays bounded. */
function createBlobUrlCache() {
  const name = `remote-preview-blobs-${++blobCacheSequence}`;
  const blobs = new Map<string, BlobCacheEntry>();
  const batchPinned = new Set<BlobCacheEntry>();
  let retainedChars = 0;
  let activeKey: string | null = null;
  let activePreviews = 0;
  let postSettlementTrimEpoch = 0;
  let postSettlementTrimPending = false;
  let needsPostSettlementTrim = false;
  let unregisterBudget: (() => void) | null = null;
  let unregisterReclaim: (() => void) | null = null;
  let listeningVisibility = false;
  let needsRefreshOnVisible = false;

  const isPinned = (entryKey: string, entry: BlobCacheEntry): boolean =>
    entryKey === activeKey || entry.resolvedUrl === null || (heldBlobUrls.get(entry.resolvedUrl) ?? 0) > 0;

  const isBudgetPinned = (entryKey: string, entry: BlobCacheEntry): boolean =>
    isPinned(entryKey, entry) || batchPinned.has(entry);

  const hasInflight = (): boolean => {
    for (const entry of blobs.values()) {
      if (entry.resolvedUrl === null) return true;
    }
    return false;
  };

  const hasPendingWork = (): boolean => activePreviews > 0 || hasInflight();

  const unregisterVisibility = (): void => {
    if (listeningVisibility && typeof document !== 'undefined') {
      document.removeEventListener('visibilitychange', onVisibilityChange);
      listeningVisibility = false;
    }
  };

  const unregisterCaches = (): void => {
    batchPinned.clear();
    postSettlementTrimEpoch += 1;
    postSettlementTrimPending = false;
    needsPostSettlementTrim = false;
    unregisterBudget?.();
    unregisterBudget = null;
    unregisterReclaim?.();
    unregisterReclaim = null;
    if (!needsRefreshOnVisible) unregisterVisibility();
  };

  const owner: BlobUrlOwner = {
    onLeaseReleased(url) {
      for (const entry of batchPinned) {
        if (entry.resolvedUrl === url) {
          batchPinned.delete(entry);
          break;
        }
      }
      if (blobs.size) enforceLimits(null);
    },
  };

  const revokeUrl = (url: string): void => {
    if (liveBlobUrlOwners.get(url) === owner) liveBlobUrlOwners.delete(url);
    recordRevokedBlobUrl(url);
    dropFittedPicture(url);
    URL.revokeObjectURL(url);
  };

  const revokeEntry = (entry: BlobCacheEntry): void => {
    if (entry.resolvedUrl) {
      revokeUrl(entry.resolvedUrl);
      return;
    }
    void entry.url.then(revokeUrl, () => {});
  };

  const evict = (key: string, entry: BlobCacheEntry): void => {
    blobs.delete(key);
    batchPinned.delete(entry);
    retainedChars -= entry.chars;
    revokeEntry(entry);
    if (!blobs.size) unregisterCaches();
  };

  const reclaim = (): void => {
    if (!blobs.size) return;
    for (const [entryKey, entry] of [...blobs]) {
      if (isPinned(entryKey, entry)) continue;
      evict(entryKey, entry);
    }
  };

  const clearOnHidden = (): void => {
    if (!blobs.size) return;
    let hasInflight = false;
    let hasEvictable = false;
    for (const [entryKey, entry] of blobs) {
      if (isPinned(entryKey, entry)) {
        if (entry.resolvedUrl === null) hasInflight = true;
      } else {
        hasEvictable = true;
      }
    }
    if (hasInflight || (hasEvictable && hasMediaSessionListeners())) {
      needsRefreshOnVisible = true;
    }
    reclaim();
  };

  const onVisibilityChange = (): void => {
    if (typeof document === 'undefined') return;
    if (document.visibilityState === 'hidden') {
      clearOnHidden();
    } else if (needsRefreshOnVisible) {
      needsRefreshOnVisible = false;
      if (!blobs.size) unregisterVisibility();
      notifyMediaSessionChanged();
    }
  };

  const pinnedChars = (): number => {
    let total = 0;
    for (const [entryKey, entry] of blobs) {
      if (isBudgetPinned(entryKey, entry)) total += entry.chars;
    }
    return total;
  };

  const trim = (target: number): void => {
    for (const [entryKey, entry] of [...blobs]) {
      if (retainedChars <= target) break;
      if (isBudgetPinned(entryKey, entry)) continue;
      evict(entryKey, entry);
    }
  };

  const ensureRegistered = (): void => {
    if (!unregisterBudget) {
      unregisterBudget = registerBudgetedCache({
        name,
        chars: () => retainedChars,
        pinned: pinnedChars,
        trim,
      });
    }
    if (!unregisterReclaim) {
      unregisterReclaim = registerIdleReclaim(reclaim);
    }
    if (!listeningVisibility && typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', onVisibilityChange);
      listeningVisibility = true;
    }
  };

  const enforceLimits = (pinKey: string | null): void => {
    const previousActiveKey = activeKey;
    activeKey = pinKey;
    try {
      if (blobs.size > BLOB_CACHE_LIMIT || retainedChars > BLOB_CACHE_MAX_CHARS) {
        for (const [oldest, dropped] of [...blobs]) {
          if (blobs.size <= BLOB_CACHE_LIMIT && retainedChars <= BLOB_CACHE_MAX_CHARS) break;
          if (isBudgetPinned(oldest, dropped)) continue;
          evict(oldest, dropped);
        }
      }
      enforceRendererCacheBudget();
    } finally {
      activeKey = previousActiveKey;
    }
  };

  // Run one coalesced trim at the tail of the current microtask wave once all
  // in-flight reads have settled, so staggered concurrent batches (including
  // Promise.all) can synchronously acquire leases before unleased excess entries
  // are evicted.
  const schedulePostSettlementTrim = (): void => {
    needsPostSettlementTrim = true;
    if (hasPendingWork()) {
      postSettlementTrimEpoch += 1;
      postSettlementTrimPending = false;
      return;
    }
    const epoch = ++postSettlementTrimEpoch;
    postSettlementTrimPending = true;
    const step = (remaining: number): void => {
      if (epoch !== postSettlementTrimEpoch) return;
      if (hasPendingWork()) {
        postSettlementTrimPending = false;
        return;
      }
      if (remaining > 0) {
        queueMicrotask(() => step(remaining - 1));
        return;
      }
      batchPinned.clear();
      postSettlementTrimPending = false;
      needsPostSettlementTrim = false;
      if (blobs.size) enforceLimits(null);
    };
    queueMicrotask(() => step(4));
  };

  const beginPreview = (): (() => void) => {
    activePreviews += 1;
    let finished = false;
    return () => {
      if (finished) return;
      finished = true;
      activePreviews = Math.max(0, activePreviews - 1);
      if (needsPostSettlementTrim && !hasPendingWork()) {
        schedulePostSettlementTrim();
      }
    };
  };

  const getOrCreate = (
    key: string,
    bytes: number,
    create: () => Promise<{ url: string; bytes: number }>
  ): Promise<string> => {
    let entry = blobs.get(key);
    if (entry) {
      blobs.delete(key);
      blobs.set(key, entry);
      if (entry.resolvedUrl !== null) {
        batchPinned.add(entry);
        schedulePostSettlementTrim();
      }
      return entry.url;
    }
    const deferInsertTrim = hasInflight() || activePreviews > 1 || needsPostSettlementTrim || postSettlementTrimPending;
    const initialChars = blobChars(bytes);
    const created = create();
    const nextEntry: BlobCacheEntry = {
      url: Promise.resolve(''),
      resolvedUrl: null,
      chars: initialChars,
    };
    const url = created.then((result) => {
      if (blobs.get(key) === nextEntry) {
        nextEntry.resolvedUrl = result.url;
        revokedBlobUrls.delete(result.url);
        liveBlobUrlOwners.set(result.url, owner);
        batchPinned.add(nextEntry);
        const actualChars = blobChars(Math.max(bytes, result.bytes));
        if (actualChars !== nextEntry.chars) {
          retainedChars += actualChars - nextEntry.chars;
          nextEntry.chars = actualChars;
        }
        schedulePostSettlementTrim();
      }
      return result.url;
    });
    nextEntry.url = url;
    entry = nextEntry;
    blobs.set(key, entry);
    retainedChars += initialChars;
    ensureRegistered();
    void url.catch(() => {
      if (blobs.get(key) !== entry) return;
      blobs.delete(key);
      retainedChars -= entry.chars;
      if (!blobs.size) unregisterCaches();
      else if (needsPostSettlementTrim && !hasPendingWork()) schedulePostSettlementTrim();
    });
    if (deferInsertTrim) {
      if (postSettlementTrimPending) {
        postSettlementTrimEpoch += 1;
        postSettlementTrimPending = false;
      }
      needsPostSettlementTrim = true;
    } else {
      enforceLimits(key);
    }
    return url;
  };

  /** Drops the entry of `key` while its read is still out (every preview of it was closed), so the next preview reads it anew. */
  const discard = (key: string): void => {
    const entry = blobs.get(key);
    if (!entry || entry.resolvedUrl !== null) return;
    blobs.delete(key);
    batchPinned.delete(entry);
    retainedChars -= entry.chars;
    if (!blobs.size) unregisterCaches();
  };

  return { getOrCreate, beginPreview, discard };
}

/** One whole-file read every open preview of that file version shares: its progress so far and who hears it, its own token its
 *  bytes are kept under while it reads, and the stop it gets once no preview is left. */
type SharedRead = {
  consumers: number;
  listeners: Set<PreviewDownloadOptions>;
  progress: [number, number] | null;
  restarted: boolean;
  resume: object;
  controller: AbortController;
  done: boolean;
};

/** The remote implementations of the preview calls on DesktopApi.
 *  `laneUrl` yields an encrypted-media-lane URL for a host asset id, or ''
 *  when the lane is unavailable. */
export function createRemotePreviewApi(
  call: Call,
  laneUrl?: LaneUrl,
  /** This connection's built pages (none: every page is read). */
  pages?: RemotePageCache
): Pick<DesktopApi, 'previewProjectFile' | 'localPageSource' | 'captureFileSnapshot'> {
  const blobCache = createBlobUrlCache();
  const reads = new Map<string, SharedRead>();
  /** The whole-file read every preview of `target`'s version under `key` shares, started now: it goes on from the bytes the
   *  preview that starts it kept, and hands a lost connection's bytes to each preview still waiting on it. */
  const startSharedRead = (
    key: string,
    target: [string, string, string | null],
    file: LeasedFile & { mime: string },
    download: PreviewDownloadOptions | undefined
  ): Promise<{ url: string; bytes: number }> => {
    const read: SharedRead = {
      consumers: 0,
      listeners: new Set(),
      progress: null,
      restarted: false,
      resume: {},
      controller: new AbortController(),
      done: false,
    };
    reads.set(key, read);
    if (download?.resume) shareRemoteFileResume(download.resume, read.resume);
    const onProgress = (received: number, total: number): void => {
      read.progress = [received, total];
      for (const listener of [...read.listeners]) listener.onProgress?.(received, total);
    };
    const onRestart = (): void => {
      read.restarted = true;
      for (const listener of [...read.listeners]) listener.onRestart?.();
    };
    const { signal } = read.controller;
    const work =
      file.size > REMOTE_PREVIEW_MAX_BYTES
        ? readOriginal(call, target, file, undefined, signal, onProgress)
        : readRemoteFile(downloadCall(call, signal), target, REMOTE_PREVIEW_MAX_BYTES, {
            onProgress,
            onRestart,
            resume: read.resume,
          }).then(({ parts }) => new Blob(parts as BlobPart[], { type: file.mime }));
    return work
      .catch((error: unknown) => {
        if (isRemoteConnectionInterruptedError(error)) {
          for (const listener of read.listeners) {
            if (listener.resume) shareRemoteFileResume(read.resume, listener.resume);
          }
        }
        return translateRangeError(error);
      })
      .then((whole) => {
        // Stopped as the last range came in: no URL nobody holds.
        if (signal.aborted) throw previewCancelled();
        return { url: URL.createObjectURL(whole), bytes: whole.size };
      })
      .finally(() => {
        read.done = true;
        releaseRemoteFileResume(read.resume);
        if (reads.get(key) === read) reads.delete(key);
      });
  };
  /** `url` for one preview of the shared read under `key`: its own progress and its own stop; the read stops with the last one. */
  const join = async (
    key: string,
    read: SharedRead,
    url: Promise<string>,
    download: PreviewDownloadOptions | undefined
  ): Promise<string> => {
    read.consumers += 1;
    if (download) {
      read.listeners.add(download);
      if (read.restarted) download.onRestart?.();
      if (read.progress) download.onProgress?.(...read.progress);
    }
    try {
      return await (download?.signal ? untilAborted(url, download.signal) : url);
    } finally {
      if (download) read.listeners.delete(download);
      read.consumers -= 1;
      if (!read.consumers && !read.done) {
        read.controller.abort();
        if (reads.get(key) === read) reads.delete(key);
        blobCache.discard(key);
      }
    }
  };
  const previewFile: NonNullable<DesktopApi['previewProjectFile']> = async (
    projectPath,
    relPath,
    accessToken,
    download
  ) => {
    const finishPreview = blobCache.beginPreview();
    try {
      const target: [string, string, string | null] = [projectPath, relPath, accessToken ?? null];
      const file = target.join('\0');
      const fit = filePreviewTypeForPath(relPath)?.kind === 'image' ? askPicture(pages, file) : null;
      const meta = await call<
        Pick<VisualizeRemotePaneFile, 'mime' | 'mtimeMs' | 'size' | 'mediaAssetId' | 'mediaVersion'> &
          Pick<VisualizeRemotePaneFile, 'version' | 'width' | 'height' | 'fitted' | 'data'> & {
            kind: 'image' | 'pdf' | 'audio' | 'video';
          }
      >('previewProjectFile', fit ? [...target, { fit }] : target);
      const picture =
        fit && takePicture(pages, file, fit, meta, (signal) => readOriginal(call, target, meta, laneUrl, signal));
      if (picture) {
        const { kind, mime, mtimeMs, size } = meta;
        const { bytes, open } = picture;
        const key = [`fitted:${fit.width}x${fit.height}`, file, meta.version ?? `${mtimeMs}:${size}`].join('\0');
        const url = await blobCache.getOrCreate(key, bytes, async () => ({ url: open(), bytes }));
        return { url, kind, mime, mtimeMs, size };
      }
      // Streamed and seekable: no whole-file download, so no size ceiling.
      const streamUrl =
        meta.mediaAssetId && meta.kind !== 'pdf' ? laneUrl?.(meta.mediaAssetId, 'original', meta.mediaVersion) : '';
      if (streamUrl && (await mediaLaneAnswers(streamUrl))) {
        return { url: streamUrl, kind: meta.kind, mime: meta.mime, mtimeMs: meta.mtimeMs, size: meta.size };
      }
      const key = `${file}\0${meta.mtimeMs}:${meta.size}`;
      const url = blobCache.getOrCreate(key, meta.size, () => startSharedRead(key, target, meta, download));
      const read = reads.get(key);
      return {
        url: await (read ? join(key, read, url, download) : url),
        kind: meta.kind,
        mime: meta.mime,
        mtimeMs: meta.mtimeMs,
        size: meta.size,
      };
    } finally {
      finishPreview();
    }
  };
  return {
    captureFileSnapshot: (projectPath, relPath, accessToken) =>
      call('captureFileSnapshot', [projectPath, relPath, accessToken ?? null]),
    previewProjectFile: (projectPath, relPath, accessToken, download) =>
      settleResume(previewFile(projectPath, relPath, accessToken, download), download),
    localPageSource: async (projectPath, relPath, accessToken) => {
      const token = accessToken ?? null;
      const life = pageLife(call);
      const page = createPanePage(
        <T>(_: string, [, path, , offset, length]: unknown[] = []) =>
          life.call<T>('previewProjectFileRange', [projectPath, path, token, offset, length]),
        (asks, room) => life.call('previewProjectPageFiles', [projectPath, relPath, token, asks, room]),
        (options) => life.call('previewProjectPage', [projectPath, relPath, token, options]),
        pages,
        ['file', projectPath, relPath].join('\0'),
        life.signal,
        false,
        laneUrl
      );
      // A host that hands out no page of a project refuses the file's type: its files are read by range.
      const meta = await page.open().catch((error: unknown) => {
        if (isRemoteConnectionInterruptedError(error)) throw error;
        return null;
      });
      if (meta?.assets) {
        const { srcdoc = '', ...source } = await life.loaded(page.load({ ...meta, rel: relPath }));
        return { ...source, html: srcdoc };
      }
      const resourceFailures: VisualizeResourceFailure[] = [];
      const files = createPaneFiles(call, [projectPath, token], null);
      const html = await buildPageSrcdoc(files.read, projectPath, relPath, token, {
        onFailure: (failure) => resourceFailures.push(failure),
        onDocument: (doc) => files.want(documentReferences(doc, relPath, false)),
      });
      return resourceFailures.length ? { html, resourceFailures } : { html };
    },
  };
}

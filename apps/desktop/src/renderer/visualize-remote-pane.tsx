import { type RefObject, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { DesktopApi, DesktopDocumentPreviewPages } from '../shared/contract';
import { FRAME_TAKES_NO_FOCUS } from '../shared/frame-focus';
import type { VisualizePaneSource, VisualizePaneView, VisualizeResourceFailure } from '../shared/visualize';
import { withVisualizeFeedbackScript } from '../shared/visualize-feedback';
import { withVisualizeSoundScript } from '../shared/visualize-sound';
import { withVisualizeOverlay } from '../shared/visualize-annotations';
import { errorMessageText, errorSummary } from './ErrorNotice';
import { t } from './i18n';
import { loadSandboxedPage, warmPreviewFrame } from './sandboxed-page-preview';
import { isLateReference, resourceFailureReason, servePageFetches, withPageFetchBridge } from './page-fetch-bridge';
import { serveFrameZoom, withFrameZoomBridge } from './visualize-frame-zoom';
import { getMediaSessionEpoch, useMediaSessionEpoch } from './remote-file-preview';
import { isPreviewCancelled, releaseRemoteFileResume } from './remote-file-range';
import {
  currentRemoteConnectionState,
  isRemoteConnectionInterruptedError,
  REMOTE_CONNECTION_READY_EVENT,
} from './remote-connection-state';
import {
  PreviewDownloadStatus,
  previewDownloadProgress,
  previewDownloadRestarted,
  type PreviewDownload,
} from './preview-download-status';
import { mediaRetried } from './media-resume';
import { serveBlockedNetwork, withBlockedNetwork, withBlockedNetworkReporter } from './visualize-blocked-network';
import { InlinePaneContent } from './VisualizeInline';
import { remoteInlinePageSource } from './visualize-inline-remote';
import { reportVisualizeBlockedNetwork } from './visualize-store';
import { emptyStateHost } from './empty-state-host';
import { dropFittedPicture } from './fitted-picture';
import { rememberVisualizePage, visualizePageKey, visualizePageRecord } from './visualize-page-memory';
import { type FrameBufferSpec, PaneContent, revokesNetwork, useFrameBuffer } from './visualize-frame-buffer';
import { onceSized } from './visualize-frame-size';
import { enforceVisualizeFrameCap } from './visualize-live-frames';

const DOCUMENT_PAGE_BATCH = 4;
type DocumentPages = DesktopDocumentPreviewPages['pages'];

/** The nearest ancestor of `node` that scrolls vertically, if any. */
function scrollParent(node: HTMLElement): HTMLElement | null {
  for (let parent = node.parentElement; parent; parent = parent.parentElement) {
    if (/(auto|scroll|overlay)/.test(getComputedStyle(parent).overflowY)) return parent;
  }
  return null;
}

/** Whether `node` is shown and inside both the window and `scroller`'s box.
 *  Without a rendering engine (no checkVisibility) it counts as in view. */
function shownInView(node: HTMLElement, scroller: HTMLElement | null): boolean {
  if (typeof node.checkVisibility !== 'function') return true;
  if (!node.checkVisibility()) return false;
  const rect = node.getBoundingClientRect();
  let top = 0;
  let bottom = window.innerHeight;
  if (scroller) {
    const box = scroller.getBoundingClientRect();
    top = Math.max(top, box.top);
    bottom = Math.min(bottom, box.bottom);
  }
  return rect.bottom >= top && rect.top <= bottom;
}

function RemoteDocumentPages({
  label,
  read,
  onFail,
  memory,
}: {
  label: string;
  read(pages: number[], maxWidth: number): Promise<DesktopDocumentPreviewPages>;
  onFail(): void;
  /** Where the reader's place in the document is remembered (visualize-page-memory.ts). */
  memory: string;
}) {
  // Pages are read down to the place the reader left, then shown there.
  const returnTo = useRef(visualizePageRecord(memory)?.y ?? 0);
  const [state, setState] = useState<{ pages: DocumentPages; count: number | null; error: string }>({
    pages: [],
    count: null,
    error: '',
  });
  const live = useRef(state);
  live.current = state;
  const busy = useRef(false);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const box = useRef<HTMLDivElement>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new batch is the trigger
  useLayoutEffect(() => {
    const node = box.current;
    if (!node || !returnTo.current) return;
    node.scrollTop = returnTo.current;
    if (node.scrollTop >= returnTo.current - 1) returnTo.current = 0;
  }, [state.pages.length]);
  const [sentinel, setSentinel] = useState<HTMLDivElement | null>(null);
  const load = useCallback(() => {
    const current = live.current;
    const start = current.pages.length + 1;
    if (busy.current || current.error || (current.count !== null && start > current.count)) return;
    const end = current.count === null ? start : Math.min(current.count, start + DOCUMENT_PAGE_BATCH - 1);
    const pages = Array.from({ length: end - start + 1 }, (_, offset) => start + offset);
    const width = Math.round((box.current?.clientWidth || 800) * (window.devicePixelRatio || 1));
    busy.current = true;
    // Each page asked for on its own and shown as it comes, in order: the first of them waits for no other.
    const shown = [...current.pages];
    const early: DocumentPages = [];
    let left = pages.length;
    let count = current.count;
    // The first page that failed: the rest of the batch may answer before that is rendered.
    let error = '';
    const settled = (reason = ''): void => {
      error ||= reason;
      if (!alive.current) return;
      early.sort((one, other) => one.page - other.page);
      while (early[0]?.page === shown.length + 1) shown.push(early.shift() as DocumentPages[number]);
      // No new page means nothing more will come: stop asking.
      if (!left && !error && shown.length === current.pages.length) count = shown.length;
      if (error && !shown.length) onFail();
      else setState({ pages: [...shown], count, error });
    };
    for (const number of pages) {
      read([number], width).then(
        (result) => {
          left -= 1;
          busy.current = left > 0;
          count = result.pageCount;
          early.push(...result.pages.filter((page) => page.page === number));
          settled();
        },
        (reason: unknown) => {
          left -= 1;
          busy.current = left > 0;
          settled(reason instanceof Error ? reason.message : String(reason));
        }
      );
    }
  }, [read, onFail]);
  // No IntersectionObserver: while one exists, Chromium runs a main-thread frame on every vsync as long as any animation runs in the window.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new batch is the trigger
  useEffect(() => {
    if (!sentinel) return undefined;
    const scroller = scrollParent(sentinel);
    const check = () => {
      if (returnTo.current || shownInView(sentinel, scroller)) load();
    };
    check();
    document.addEventListener('scroll', check, { capture: true, passive: true });
    window.addEventListener('resize', check);
    // A hidden pane shown again gives the sentinel a box.
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(check) : null;
    observer?.observe(sentinel);
    return () => {
      document.removeEventListener('scroll', check, { capture: true });
      window.removeEventListener('resize', check);
      observer?.disconnect();
    };
  }, [sentinel, load, state.pages.length]);
  const finished = state.count !== null && state.pages.length >= state.count;
  return (
    <div
      ref={box}
      className="visualize-document-pages"
      role="document"
      aria-label={label}
      onScroll={(event) => {
        if (!returnTo.current) rememberVisualizePage(memory, { y: event.currentTarget.scrollTop });
      }}
    >
      {state.pages.map((page) => (
        <img
          key={page.page}
          src={`data:${page.mime};base64,${page.base64}`}
          width={page.width}
          height={page.height}
          alt={`${label} ${page.page}`}
        />
      ))}
      {state.error ? (
        <div className="visualize-document-more" title={errorMessageText(state.error) || undefined}>
          {errorSummary(state.error)}
        </div>
      ) : null}
      {finished || state.error ? null : (
        <div ref={setSentinel} className="visualize-document-more">
          {t('Loading…')}
        </div>
      )}
    </div>
  );
}

const holders = new WeakMap<VisualizePaneSource, number>();

/** Holds `source` for a pane or a frame that shows it: the last one to let it go closes it. Returns that release. */
function holdSource(source: VisualizePaneSource): () => void {
  holders.set(source, (holders.get(source) ?? 0) + 1);
  return () => {
    holders.set(source, (holders.get(source) ?? 1) - 1);
    // An effect React runs again takes it back within the turn.
    queueMicrotask(() => {
      if (holders.get(source) !== 0) return;
      holders.delete(source);
      source.close?.();
    });
  };
}

function revokeSourceUrl(url: string): void {
  if (!url.startsWith('blob:')) return;
  dropFittedPicture(url);
  URL.revokeObjectURL(url);
}

/** Lets go of a loaded source nothing ever showed. */
function discardSource(source: VisualizePaneSource | null): void {
  revokeSourceUrl(source?.url ?? '');
  source?.close?.();
}

/** Runs a remote page in its opaque-origin frame with the bridges it needs
 *  (feedback script, annotation overlay, file fetches when `pagePath` is set,
 *  zoom, network policy). Returns the teardown. */
function mountRemotePage({
  frame,
  srcdoc,
  marks,
  pagePath,
  servesFetches,
  sourceRef,
  loadsLate,
  networkAllowed,
  report,
  onResourceFailure,
  onShown,
}: {
  frame: HTMLIFrameElement;
  srcdoc: string;
  marks: Array<{ selector: string; label: string }>;
  pagePath: string | undefined;
  servesFetches: boolean;
  /** The newest load of this page. */
  sourceRef: RefObject<VisualizePaneSource | null>;
  /** The page's pictures and sounds come through its fetches once it is shown. */
  loadsLate: boolean;
  networkAllowed: boolean;
  report(url: string, resource: string): void;
  onResourceFailure?(failure: VisualizeResourceFailure): void;
  /** The page has painted (or will not): see loadSandboxedPage. */
  onShown(): void;
}): () => void {
  const bridged = (html: string): string => {
    let page = withVisualizeOverlay(withVisualizeSoundScript(withVisualizeFeedbackScript(html)), marks);
    if (servesFetches && pagePath !== undefined) page = withPageFetchBridge(page, pagePath);
    page = withFrameZoomBridge(page);
    return networkAllowed ? withBlockedNetworkReporter(page) : withBlockedNetwork(page);
  };
  // What the page loads late belongs to the load it was built by, whatever is loaded behind it since; so does what its scripts
  // add to it by address, which is read anew each time and leaves files of its own to be loaded late.
  const own = sourceRef.current;
  const servedBy = (reference: string) => (isLateReference(reference) ? own : sourceRef.current);
  const release = own && holdSource(own);
  const rest = own?.srcdoc === srcdoc ? own.rest : undefined;
  const unload = loadSandboxedPage(
    frame,
    bridged(srcdoc),
    onShown,
    loadsLate ? async () => bridged((await own?.whole?.()) ?? srcdoc) : undefined,
    rest &&
      (async () => {
        try {
          return bridged(await rest(onResourceFailure));
        } catch (error) {
          if (!isPreviewCancelled(error))
            onResourceFailure?.({ reference: pagePath ?? '', reason: resourceFailureReason(error) });
          throw error;
        }
      })
  );
  const unserve = servesFetches
    ? servePageFetches(
        frame,
        (reference) => servedBy(reference)?.fetch?.(reference) ?? Promise.reject(new Error('The page is not loaded.')),
        (failure) =>
          onResourceFailure?.({ ...failure, reference: own?.lateName?.(failure.reference) ?? failure.reference }),
        {
          build: (reference, as, signal) =>
            own?.build?.(reference, as, signal) ?? Promise.reject(new Error('The page is not loaded.')),
          stream: async (reference) => (await servedBy(reference)?.stream?.(reference)) ?? null,
          onFrameFailure: onResourceFailure,
        }
      )
    : undefined;
  const unzoom = serveFrameZoom(frame);
  // Reporting stays on either way: the frame's own CSP refuses some requests even when the tab allows network.
  const unblocked = serveBlockedNetwork(frame, report);
  return () => {
    unload();
    unserve?.();
    unzoom();
    unblocked();
    release?.();
  };
}

interface RemotePageSpec extends FrameBufferSpec {
  srcdoc: string;
  pageId: string | undefined;
  pagePath: string | undefined;
  servesFetches: boolean;
  loadsLate: boolean;
  marks: Array<{ selector: string; label: string }>;
  marksKey: string;
  networkAllowed: boolean;
  /** The page as a frame of this load shows it by now (VisualizePaneSource). */
  drawn: VisualizePaneSource['drawn'];
}

/** Whether both show the same page by now: one still only its start is that load's alone. */
const sameDrawn = (left: RemotePageSpec, right: RemotePageSpec): boolean => {
  if (left.drawn === right.drawn) return left.srcdoc === right.srcdoc;
  const page = left.drawn ? left.drawn() : left.srcdoc;
  return page !== null && page === (right.drawn ? right.drawn() : right.srcdoc);
};

const sameRemotePage = (left: RemotePageSpec, right: RemotePageSpec): boolean =>
  sameDrawn(left, right) &&
  left.pageId === right.pageId &&
  left.pagePath === right.pagePath &&
  left.servesFetches === right.servesFetches &&
  left.marksKey === right.marksKey &&
  left.networkAllowed === right.networkAllowed;

/** One remote page frame: its page is mounted once, for its whole life. */
function RemotePageFrame({
  spec,
  title,
  pending,
  frameRef,
  sourceRef,
  report,
  onResourceFailure,
  onShown,
}: {
  spec: RemotePageSpec;
  title: string;
  pending: boolean;
  frameRef: RefObject<HTMLIFrameElement | null>;
  sourceRef: RefObject<VisualizePaneSource | null>;
  report(url: string, resource: string): void;
  onResourceFailure?(failure: VisualizeResourceFailure): void;
  onShown?(): void;
}) {
  const [frame, setFrame] = useState<HTMLIFrameElement | null>(null);
  const latest = useRef({ report, onResourceFailure, onShown });
  latest.current = { report, onResourceFailure, onShown };
  useLayoutEffect(() => {
    frameRef.current = frame;
    return () => {
      if (frameRef.current === frame) frameRef.current = null;
    };
  }, [frame, frameRef]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a frame's spec never changes (a new one is a new frame)
  useLayoutEffect(() => {
    if (!frame) return undefined;
    const mount = () =>
      mountRemotePage({
        frame,
        srcdoc: spec.srcdoc,
        marks: spec.marks,
        pagePath: spec.pagePath,
        servesFetches: spec.servesFetches,
        sourceRef,
        loadsLate: spec.loadsLate,
        networkAllowed: spec.networkAllowed,
        report: (url, resource) => latest.current.report(url, resource),
        onResourceFailure: (failure) => latest.current.onResourceFailure?.(failure),
        onShown: () => latest.current.onShown?.(),
      });
    let end = onceSized(frame, () => {
      end = mount();
      enforceVisualizeFrameCap();
    });
    return () => end();
  }, [frame]);
  return (
    <iframe
      ref={setFrame}
      title={title}
      data-visualize-page=""
      sandbox="allow-scripts allow-forms allow-modals"
      referrerPolicy="no-referrer"
      allow={`fullscreen; ${FRAME_TAKES_NO_FOCUS}`}
      className={pending ? 'visualize-frame-pending' : undefined}
      aria-hidden={pending || undefined}
      tabIndex={pending ? -1 : undefined}
    />
  );
}

/** A remote page, double-buffered like a desktop pane frame: changed content
 *  loads behind the shown page and replaces it once painted, at its scroll. */
function RemoteBufferedPage({
  title,
  sourceRef,
  report,
  onResourceFailure,
  memory,
  ...content
}: Omit<RemotePageSpec, 'marksKey'> & {
  title: string;
  sourceRef: RefObject<VisualizePaneSource | null>;
  report(url: string, resource: string): void;
  onResourceFailure?(failure: VisualizeResourceFailure): void;
  /** See `useFrameBuffer`. */
  memory: { pane: string; onPlaced?(): void };
}) {
  const { doc, revision, srcdoc, pageId, pagePath, servesFetches, loadsLate, networkAllowed, drawn } = content;
  // Marks change with the tab state; the page reloads to show the new set.
  const marksKey = JSON.stringify(content.marks);
  // biome-ignore lint/correctness/useExhaustiveDependencies: marksKey stands for marks
  const spec = useMemo(
    () => ({
      doc,
      revision,
      srcdoc,
      pageId,
      pagePath,
      servesFetches,
      loadsLate,
      marks: content.marks,
      marksKey,
      networkAllowed,
      drawn,
    }),
    [doc, revision, srcdoc, pageId, pagePath, servesFetches, loadsLate, marksKey, networkAllowed, drawn]
  );
  const { front, back, frontFrame, backFrame, frontLoaded, backLoaded } = useFrameBuffer(
    spec,
    sameRemotePage,
    true,
    revokesNetwork,
    false,
    memory
  );
  const frameProps = { title, sourceRef, report, onResourceFailure };
  return (
    <div className="visualize-frame-stack">
      <RemotePageFrame
        key={front.id}
        spec={front}
        pending={false}
        frameRef={frontFrame}
        onShown={() => frontLoaded(front.id)}
        {...frameProps}
      />
      {back ? (
        <RemotePageFrame key={back.id} spec={back} pending frameRef={backFrame} onShown={backLoaded} {...frameProps} />
      ) : null}
    </div>
  );
}

export function RemotePaneContent({
  pane,
  sessionId,
  tabId,
  index,
  load,
  networkAllowed,
  marks,
  revision = 0,
  asPages,
  onPagesUnavailable,
  onPlaced,
  live = true,
}: {
  pane: VisualizePaneView;
  sessionId: string;
  tabId: string;
  index: number;
  /** A page pane stays mounted across revisions and reads its file again
   *  (the same page keeps its frame); other panes remount per revision. */
  revision?: number;
  load: NonNullable<DesktopApi['visualizePaneSource']>;
  /** The desktop user allowed outside network for this tab's pages. */
  networkAllowed: boolean;
  /** This pane's annotation marks. */
  marks: Array<{ selector: string; label: string }>;
  /** Whether this PDF / Office pane renders as rasterized page images rather than Chromium's viewer frame. */
  asPages: boolean;
  onPagesUnavailable(): void;
  /** The pane shows its page at its place, or why it cannot. */
  onPlaced?(): void;
  /** Its tab is the one shown: a file still on its way to another one waits, and goes on from its bytes so far. */
  live?: boolean;
}) {
  const [source, setSource] = useState<VisualizePaneSource | null>(null);
  // The failed load's message ('' when it carried none); null while no load failed.
  const [error, setError] = useState<string | null>(null);
  const [runtimeFailures, setRuntimeFailures] = useState<{
    forSource: VisualizePaneSource | null;
    list: VisualizeResourceFailure[];
  }>({ forSource: null, list: [] });
  const onResourceFailure = useCallback(
    (failure: VisualizeResourceFailure) => {
      setRuntimeFailures((current) => {
        const base = current.forSource === source ? current.list : [];
        if (base.some((item) => item.reference === failure.reference && item.reason === failure.reason)) {
          return current.forSource === source ? current : { forSource: source, list: base };
        }
        return { forSource: source, list: [...base, failure] };
      });
    },
    [source]
  );
  // Inline content rides the tab state; the pane remounts per revision.
  const inline = useRef(pane.inline);
  // A PDF / Office pane is drawn as page images when the host can make them.
  const readPages = window.mixdogDesktop?.visualizePanePages;
  const pages = useCallback(
    (list: number[], maxWidth: number) =>
      readPages
        ? readPages(sessionId, tabId, index, { pages: list, maxWidth })
        : Promise.reject(new Error('Page images are unavailable.')),
    [readPages, sessionId, tabId, index]
  );
  // Each load: the first, a retry, a new media session's.
  const [attempt, setAttempt] = useState(0);
  // A media-lane URL embeds the media session: a new session resolves it
  // again. A blob: holds its own bytes, so nothing is read again for it.
  const sessionEpoch = useMediaSessionEpoch();
  const seenEpoch = useRef(sessionEpoch);
  const streamed = Boolean(source?.url) && !source?.url?.startsWith('blob:');
  useEffect(() => {
    if (seenEpoch.current === sessionEpoch) return;
    seenEpoch.current = sessionEpoch;
    if (streamed) setAttempt((count) => count + 1);
  }, [sessionEpoch, streamed]);
  // A load cut off with the connection did not fail: it is made again once the connection is back, at once when a newer one
  // already synced before the interruption surfaced (a read queued behind it reports only after its other parts).
  const [interrupted, setInterrupted] = useState(false);
  useEffect(() => {
    if (!interrupted) return undefined;
    const again = (): void => setAttempt((count) => count + 1);
    if (currentRemoteConnectionState() === 'connected') {
      again();
      return undefined;
    }
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, again);
    return () => window.removeEventListener(REMOTE_CONNECTION_READY_EVENT, again);
  }, [interrupted]);
  // The shown source stays until its replacement is set: a load that fails
  // or is still out leaves it playing.
  useEffect(() => {
    const url = source?.url ?? '';
    return () => revokeSourceUrl(url);
  }, [source]);
  useEffect(() => (source ? holdSource(source) : undefined), [source]);
  // A load not yet committed as the source; the pane leaving before that commit lets it go.
  const unshown = useRef<VisualizePaneSource | null>(null);
  useLayoutEffect(() => {
    if (source === unshown.current) unshown.current = null;
  }, [source]);
  useEffect(
    () => () => {
      discardSource(unshown.current);
      unshown.current = null;
    },
    []
  );
  // Renewals waiting for the end of the load they asked for, told once its outcome is committed.
  const renewals = useRef<Array<() => void>>([]);
  const [loadsEnded, setLoadsEnded] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a load's end is the trigger
  useEffect(() => {
    const waiting = renewals.current;
    renewals.current = [];
    for (const done of waiting) done();
  }, [loadsEnded]);
  // A media pane downloaded whole (no media lane): its bytes so far, and the stop of that load.
  const [download, setDownload] = useState<PreviewDownload | null>(null);
  const stop = useRef<AbortController | null>(null);
  // The token the download's bytes so far are kept under: a load the lost connection cut off goes on from them. Its load lets
  // them go on any other outcome (remote-file-preview.ts), the pane when it closes.
  const resume = useRef<object>({});
  useEffect(() => {
    const token = resume.current;
    return () => releaseRemoteFileResume(token);
  }, []);
  const waits = !live && !source && pane.kind !== 'html';
  // biome-ignore lint/correctness/useExhaustiveDependencies: an attempt and a page's revision are triggers; `interrupted` only says whether the load goes on from the bytes shown
  useEffect(() => {
    if (asPages || waits) return undefined;
    let alive = true;
    // A streamed URL names the media session it was resolved in: one resolved before the session changed is dead on arrival.
    const session = getMediaSessionEpoch();
    const controller = new AbortController();
    stop.current = controller;
    if (!interrupted) setDownload(null);
    setInterrupted(false);
    const progress = {
      signal: controller.signal,
      resume: resume.current,
      onProgress: (received: number, total: number) => {
        if (alive) setDownload((current) => previewDownloadProgress(current, received, total));
      },
      onRestart: () => {
        if (alive) setDownload(previewDownloadRestarted);
      },
    };
    (inline.current ? remoteInlinePageSource(inline.current) : load(sessionId, tabId, index, progress)).then(
      (next) => {
        if (!alive) {
          discardSource(next);
          return;
        }
        if (next.url && !next.url.startsWith('blob:') && getMediaSessionEpoch() !== session) {
          setAttempt((count) => count + 1);
          return;
        }
        // One resolved before it was ever shown is replaced by this one.
        discardSource(unshown.current);
        unshown.current = next;
        setDownload(null);
        setError(null);
        setSource(next);
        setLoadsEnded((count) => count + 1);
      },
      (reason) => {
        if (!alive) return;
        // The bytes so far stay shown while the connection is away.
        if (isRemoteConnectionInterruptedError(reason)) {
          setInterrupted(true);
          return;
        }
        setDownload(null);
        if (isPreviewCancelled(reason)) {
          releaseRemoteFileResume(resume.current);
          setError(t('Cancelled'));
        } else setError(reason instanceof Error ? reason.message : String(reason));
        setLoadsEnded((count) => count + 1);
      }
    );
    return () => {
      alive = false;
      controller.abort();
    };
  }, [load, sessionId, tabId, index, asPages, attempt, revision, waits]);
  const pageComing = !source && error === null && !asPages && (pane.kind === 'html' || !!pane.inline);
  useEffect(() => (pageComing ? warmPreviewFrame() : undefined), [pageComing]);
  const failed = error !== null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the failure is the trigger
  useEffect(() => {
    if (failed) onPlaced?.();
  }, [failed]);
  const memoryPane = `${sessionId}\0${tabId}\0${index}`;
  const mediaIdentity = `${sessionId}\0${tabId}\0${index}\0${pane.target}`;
  const retry = (
    <button
      type="button"
      className="mx-button"
      onClick={(event) => {
        // A split's cell shows its pane alone on a click; Retry only retries.
        event.stopPropagation();
        mediaRetried(mediaIdentity);
        setError(null);
        setAttempt((count) => count + 1);
      }}
    >
      {t('Retry')}
    </button>
  );
  // A revision's load is a new source object; the frame reloads only for a
  // different page (content identity, document, path), while the page's
  // fetches go to the latest load.
  const sourceRef = useRef(source);
  sourceRef.current = source;
  if (asPages) {
    return (
      <RemoteDocumentPages
        label={pane.label}
        read={pages}
        onFail={onPagesUnavailable}
        memory={visualizePageKey(sessionId, tabId, index, pane)}
      />
    );
  }
  // A failed reload (a relay reconnect mid-read) keeps the page it had.
  if (error !== null && !source && pane.inline) {
    // The interactive page could not be built here: the static render stands in.
    return (
      <div className="visualize-script-pane">
        <div className="visualize-script-gate" role="status">
          {t('The interactive view is unavailable here; showing a static render.')}
        </div>
        <InlinePaneContent pane={{ ...pane, kind: 'inline' }} />
      </div>
    );
  }
  if (!source) {
    return (
      <div
        className="visualize-empty mx-empty-state"
        ref={emptyStateHost}
        title={error ? errorMessageText(error) || undefined : undefined}
      >
        {error !== null ? (
          <>
            {errorSummary(error)}
            {retry}
          </>
        ) : download ? (
          <PreviewDownloadStatus download={download} onCancel={interrupted ? undefined : () => stop.current?.abort()} />
        ) : (
          t('Loading…')
        )}
      </div>
    );
  }
  if (source.srcdoc !== undefined) {
    const failures: VisualizeResourceFailure[] = [];
    const seen = new Set<string>();
    for (const item of [
      ...(source.resourceFailures ?? []),
      ...(runtimeFailures.forSource === source ? runtimeFailures.list : []),
    ]) {
      const key = `${item.reference}\0${item.reason}`;
      if (seen.has(key)) continue;
      seen.add(key);
      failures.push(item);
    }
    return (
      <div className="visualize-script-pane">
        {error || failures.length ? (
          <div className="visualize-resource-failures" role="status">
            {error ? (
              <>
                <div className="visualize-resource-failures-title">{error}</div>
                {retry}
              </>
            ) : null}
            {failures.length ? (
              <>
                <div className="visualize-resource-failures-title">
                  {failures.length === 1
                    ? t('1 resource failed to load')
                    : t('{{count}} resources failed to load', { count: failures.length })}
                </div>
                <ul className="visualize-problems" aria-label={t('Failed resources')}>
                  {failures.map((failure) => (
                    <li key={`${failure.reference}\0${failure.reason}`}>
                      <code className="visualize-problem-source">{failure.reference}</code>
                      <span className="visualize-problem-message">{failure.reason}</span>
                    </li>
                  ))}
                </ul>
              </>
            ) : null}
          </div>
        ) : null}
        <RemoteBufferedPage
          title={pane.label}
          doc={`${pane.target}\0${pane.version ?? ''}`}
          revision={revision}
          srcdoc={source.srcdoc}
          pageId={source.contentId}
          pagePath={source.page}
          servesFetches={!!source.fetch}
          loadsLate={!!source.whole}
          drawn={source.drawn}
          marks={marks}
          networkAllowed={networkAllowed}
          sourceRef={sourceRef}
          report={(url, resource) => reportVisualizeBlockedNetwork(sessionId, tabId, index, url, resource)}
          onResourceFailure={onResourceFailure}
          memory={{ pane: memoryPane, onPlaced }}
        />
      </div>
    );
  }
  const media = {
    identity: mediaIdentity,
    // Settles once the load it asks for has ended and its outcome is shown.
    renew: () =>
      new Promise<void>((resolve) => {
        renewals.current.push(resolve);
        setAttempt((count) => count + 1);
      }),
    onError: () => setError(t('Could not read this media file.')),
  };
  if (error !== null) {
    return (
      <div className="visualize-script-pane">
        <div className="visualize-resource-failures" role="status">
          <div className="visualize-resource-failures-title">{errorSummary(error)}</div>
          {retry}
        </div>
        <PaneContent pane={{ ...pane, url: source.url ?? '' }} media={media} />
      </div>
    );
  }
  return <PaneContent pane={{ ...pane, url: source.url ?? '' }} media={media} />;
}

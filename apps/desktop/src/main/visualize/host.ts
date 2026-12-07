import { basename, dirname } from 'node:path';
import type { BrowserWindow, NativeImage, WebContents, WebFrameMain } from 'electron';

import { DESKTOP_IPC } from '../../shared/contract';
import { isSessionOnScreen } from '../screen-sessions';
import {
  type DesktopVisualizeEvent,
  VISUALIZE_THUMBNAIL_MAX_BYTES,
  VISUALIZE_THUMBNAIL_MAX_WIDTH,
  type VisualizeHostEvent,
  type VisualizeTabView,
} from '../../shared/visualize';
import { visualizeInspectScript } from '../../shared/visualize-inspect';
import { visualizeOverlayScript } from '../../shared/visualize-annotations';
import { actScriptStillRunning, runActSteps } from './act-steps';
import {
  actPageOffscreen,
  framesShowPassword,
  inspectPageOffscreen,
  pageReadyScript,
  RENDER_TIMEOUT_MS,
  renderPageExportDetailed,
  STABILITY_QUIET_MS,
  STABILITY_ROUNDS,
  stabilitySample,
} from './export-render';
import {
  chooseExportPath,
  type ExportRenderers,
  exportRenderers,
  exportTabBytes,
  isThumbnailRefused,
  thumbnailRenderers,
} from './host-export-path';
import { watchFile } from './host-file-watch';
import { createFeedbackHost } from './host-feedback';
import {
  bodyRectNow,
  captureWindowRect,
  capturedPng,
  desktopScreenState,
  leasePrefix,
  shownBody,
  windowAccess,
} from './host-frames';
import { inlinePageUrl, panePreviewUrl, revokeInlinePageUrl } from './host-pane-preview';
import { watchPageContents, watchPageRequests } from './host-page-observer';
import { actPane, annotatePanes, inspectPanes, requireShownWindow, shownHtmlFrames } from './host-page-ops';
import { watchVisualizeZoomInput } from './host-zoom-input';
import { preparePaneFrame } from './host-pane-frame';
import { createVisualizeService, type VisualizeService, type VisualizeThumbnailResult } from './service';

export { resizePaneFramesScript, restorePaneFramesScript } from './host-page-ops';

/** annotate on a tab only a paired remote device is showing (internal: the
 *  marks are then drawn by that device from the tab state). */
export const REMOTE_ONLY_ANNOTATE = 'the tab is shown only on a paired remote device';

/** inspect on a tab only a paired remote device is showing: the reading runs
 *  in the desktop window's panes. */
const REMOTE_ONLY_INSPECT =
  'inspect reads the page in the Mixdog desktop window, and this tab is shown only on a paired remote device; ask the user to open the visualize panel on the desktop, then retry';

/** act on a tab only a paired remote device is showing: the steps run in the
 *  desktop window's panes. */
const REMOTE_ONLY_ACT =
  'act runs the page in the Mixdog desktop window, and this tab is shown only on a paired remote device; ask the user to open the visualize panel on the desktop, then retry';

/** `sleep` that ends early once `signal` aborts. */
const pause = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve) => {
    if (signal.aborted) return resolve();
    const done = () => {
      clearTimeout(timer);
      signal.removeEventListener('abort', done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal.addEventListener('abort', done, { once: true });
  });

/** Races `promise` against `signal`; swallows late rejections after abort. */
async function raceAbort<T>(promise: Promise<T>, signal: AbortSignal): Promise<{ ok: true; value: T } | { ok: false }> {
  if (signal.aborted) {
    promise.catch(() => undefined);
    return { ok: false };
  }
  let onAbort: (() => void) | undefined;
  const aborted = new Promise<{ ok: false }>((resolve) => {
    onAbort = () => resolve({ ok: false });
    signal.addEventListener('abort', onAbort, { once: true });
  });
  const wrapped = promise.then(
    (value): { ok: true; value: T } => ({ ok: true, value }),
    (): { ok: false } => ({ ok: false })
  );
  try {
    return await Promise.race([wrapped, aborted]);
  } finally {
    if (onAbort) signal.removeEventListener('abort', onAbort);
  }
}

/** Each page pane of the tab with the live frames of its lease. */
function htmlPaneFrames(window: BrowserWindow, tab: VisualizeTabView) {
  const all = window.webContents.mainFrame.framesInSubtree;
  return tab.panes
    .filter((pane) => pane.kind === 'html' && pane.url)
    .map((pane) => {
      const prefix = leasePrefix(pane.url as string);
      return { pane, frames: all.filter((frame) => !frame.isDestroyed() && frame.url.startsWith(prefix)) };
    });
}

/** Awaits in-page readiness (DOM interactive/complete, fonts, same-origin
 *  subframes, chart attribute, two paint frames) once across every HTML pane
 *  of `tab` without hanging on endless subresources (`waitForLoad: false`). */
async function awaitPagesReady(window: BrowserWindow, tab: VisualizeTabView, signal: AbortSignal): Promise<boolean> {
  const panes = htmlPaneFrames(window, tab);
  if (!panes.length) return true;
  if (panes.some(({ frames }) => !frames.length)) return false;
  const ready = Promise.all(
    panes.map(({ pane, frames }) =>
      frames[0].executeJavaScript(pageReadyScript({ chart: pane.inline?.kind === 'chart', waitForLoad: false }))
    )
  );
  const outcome = await raceAbort(ready, signal);
  return outcome.ok && !signal.aborted;
}

/** Whether a page pane of the tab (or any frame nested inside it) shows a
 *  password field now. Uses `framesInSubtree` directly and fails closed on
 *  any error, rejection, or missing live frame. */
async function showsPassword(window: BrowserWindow, tab: VisualizeTabView): Promise<boolean> {
  try {
    for (const { frames } of htmlPaneFrames(window, tab)) {
      const seen = new Set<WebFrameMain>();
      for (const root of frames) {
        if (root.isDestroyed()) continue;
        const subtree = Array.isArray(root.framesInSubtree) ? root.framesInSubtree : [root];
        for (const frame of subtree) {
          if (!frame.isDestroyed()) seen.add(frame);
        }
      }
      if (!seen.size || (await framesShowPassword([...seen]))) return true;
    }
    return false;
  } catch {
    return true;
  }
}

interface BodyCaptureResult {
  image: NativeImage | null;
  /** True when a visible password field was found (or the check failed) before or after capturing a bitmap. */
  refused: boolean;
  /** False when the pages were still loading, or the picture still moving, as it was taken. */
  settled: boolean;
}

/** Whether every page pane of the tab has finished loading. */
async function pagesLoaded(window: BrowserWindow, tab: VisualizeTabView): Promise<boolean> {
  try {
    const states = await Promise.all(
      htmlPaneFrames(window, tab).map(({ frames }) =>
        frames[0]?.executeJavaScript("document.readyState === 'complete'")
      )
    );
    return states.every((state) => state === true);
  } catch {
    return false;
  }
}

/** Captures the shown tab body once in-page readiness and pixel stability
 *  settle, running the fail-closed password check across every frame in the
 *  picture both before and immediately after every bitmap capture. */
export async function settledBodyCapture(
  window: BrowserWindow,
  sessionId: string,
  tab: VisualizeTabView,
  signal: AbortSignal,
  wait: (ms: number, signal: AbortSignal) => Promise<void> = pause,
  options: { checkPassword?: boolean } = {}
): Promise<BodyCaptureResult> {
  const empty: BodyCaptureResult = { image: null, refused: false, settled: false };
  const refused: BodyCaptureResult = { image: null, refused: true, settled: false };
  const guarded = options.checkPassword !== false;
  if (signal.aborted || window.isDestroyed()) return empty;
  const initialRect = await bodyRectNow(window, sessionId, tab.id).catch(() => null);
  if (!initialRect || signal.aborted) return empty;
  if (!(await awaitPagesReady(window, tab, signal))) return empty;
  let image: NativeImage | null = null;
  let previous: Buffer | null = null;
  for (let round = 0; round < STABILITY_ROUNDS; round += 1) {
    if (signal.aborted || window.isDestroyed()) return empty;
    const rect = await bodyRectNow(window, sessionId, tab.id).catch(() => null);
    if (!rect || signal.aborted) return empty;
    if (htmlPaneFrames(window, tab).some(({ frames }) => !frames.length)) return empty;
    // Privacy check runs across all pane frames before any bitmap is captured.
    if (guarded && (await showsPassword(window, tab))) return refused;
    if (signal.aborted || window.isDestroyed()) return empty;
    image = await captureWindowRect(window, rect);
    if (signal.aborted) return empty;
    // Check again after the capture: drop the bitmap if a password field appeared mid-capture.
    if (guarded && (await showsPassword(window, tab))) return refused;
    const sample = stabilitySample(image);
    if (previous?.equals(sample)) return { image, refused: false, settled: await pagesLoaded(window, tab) };
    previous = sample;
    if (round < STABILITY_ROUNDS - 1) await wait(STABILITY_QUIET_MS, signal);
  }
  if (signal.aborted) return empty;
  return { image, refused: false, settled: false };
}

/** The shown tab body once its picture holds still: pages ready, then two
 *  captures STABILITY_QUIET_MS apart whose downscaled samples match. Null
 *  when the tab is not (or no longer) on screen, refused, or once `signal` aborts. */
export async function settledBodyImage(
  window: BrowserWindow,
  sessionId: string,
  tab: VisualizeTabView,
  signal: AbortSignal,
  wait: (ms: number, signal: AbortSignal) => Promise<void> = pause
): Promise<NativeImage | null> {
  return (await settledBodyCapture(window, sessionId, tab, signal, wait)).image;
}

/** A downscaled PNG within the card thumbnail caps: the widest of a few steps
 *  (never above VISUALIZE_THUMBNAIL_MAX_WIDTH) that fits
 *  VISUALIZE_THUMBNAIL_MAX_BYTES; null when none does or the image is empty. */
function fitVisualizeThumbnail(image: NativeImage): Buffer | null {
  if (image.isEmpty()) return null;
  // A tall picture (a whole page, stacked document pages) keeps its top at
  // the card's 16:10, which is what the card shows anyway.
  const size = image.getSize();
  const height = Math.min(size.height, Math.ceil((size.width * 10) / 16));
  if (height < size.height) image = image.crop({ x: 0, y: 0, width: size.width, height });
  const { width } = image.getSize();
  for (const step of [VISUALIZE_THUMBNAIL_MAX_WIDTH, 256, 200, 160]) {
    const png = (width > step ? image.resize({ width: step, quality: 'good' }) : image).toPNG();
    if (png.length <= VISUALIZE_THUMBNAIL_MAX_BYTES) return png;
  }
  return null;
}

const isBufferedPane = (pane: VisualizeTabView['panes'][number]): boolean =>
  pane.kind === 'html' || pane.kind === 'pdf' || pane.kind === 'document';

/** PNG of the displayed tab body once the frames of its revision are in (buffered panes report that) and its
 *  picture holds still. One deadline for the whole capture, as an off-screen render has. */
export async function captureTabBody(
  window: BrowserWindow,
  sessionId: string,
  tab: VisualizeTabView,
  ready: { isReady(): boolean; waitReady(signal: AbortSignal): Promise<boolean> }
): Promise<Buffer> {
  await shownBody(window, sessionId, tab);
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), RENDER_TIMEOUT_MS);
  const ended = (changed: string) =>
    new Error(controller.signal.aborted ? 'the page took too long to render for the capture' : changed);
  try {
    if (tab.panes.some(isBufferedPane) && !ready.isReady() && !(await ready.waitReady(controller.signal))) {
      throw ended('the tab changed while it was being captured; capture it again');
    }
    const { image } = await settledBodyCapture(window, sessionId, tab, controller.signal, pause, {
      checkPassword: false,
    });
    if (!image) throw ended('the tab left the screen while it was being captured');
    return capturedPng(image);
  } finally {
    clearTimeout(timer);
    controller.abort();
  }
}

async function cardThumbnail(
  window: BrowserWindow | null,
  sessionId: string,
  tab: VisualizeTabView,
  targets: Array<{ kind: string; path: string }>,
  signal: AbortSignal,
  ready: { isReady(): boolean; waitReady(signal: AbortSignal): Promise<boolean> }
): Promise<VisualizeThumbnailResult> {
  if (window?.isVisible() && !window.isMinimized()) {
    // A buffered pane shows its revision once the renderer says so: until then the frame on screen is the earlier one.
    const waits =
      tab.panes.some(isBufferedPane) &&
      !ready.isReady() &&
      (await bodyRectNow(window, sessionId, tab.id).catch(() => null)) !== null;
    if (waits && !(await ready.waitReady(signal))) return null;
    if (!signal.aborted) {
      const result = await settledBodyCapture(window, sessionId, tab, signal);
      // A page showing a password field (or failing the check) is never pictured or stood in for.
      if (result.refused) return { png: null, refused: true };
      const png = result.image ? fitVisualizeThumbnail(result.image) : null;
      if (png) return { png, provisional: !result.settled };
    }
  }
  if (signal.aborted) return null;
  const first = targets[0];
  if (!first || !['image', 'pdf', 'video'].includes(first.kind)) return null;
  const { nativeImage } = await import('electron');
  if (first.kind === 'image') return fitVisualizeThumbnail(nativeImage.createFromPath(first.path));
  // PDF / video: the OS thumbnail (Windows and macOS only; elsewhere the
  // card keeps its kind icon).
  const image = await nativeImage
    .createThumbnailFromPath(first.path, {
      width: VISUALIZE_THUMBNAIL_MAX_WIDTH,
      height: VISUALIZE_THUMBNAIL_MAX_WIDTH,
    })
    .catch(() => null);
  return image ? fitVisualizeThumbnail(image) : null;
}

export function createDesktopVisualize(options: {
  window(): BrowserWindow | null;
  invokeDesktopOperation(method: string, args: unknown[]): Promise<unknown>;
  browserAvailable(): boolean;
  watchBrowserTab?(sessionId: string, requestId: string): { page: Promise<string | null>; cancel(): void } | undefined;
  /** Mirror every change to the daemon for paired remote clients. */
  publishRemote?(event: VisualizeHostEvent): void;
  /** Whether a paired remote device is showing this session's visualize tabs. */
  remoteViewing?(sessionId: string): Promise<boolean>;
  /** Version history folder (the app's data folder); absent = no history. */
  versionsDirectory?: string;
  /** A session's working directory (reopening a closed tab from its card). */
  sessionCwd?(sessionId: string): Promise<string | null>;
  /** The listed conversation a session's work shows in (sub-agents, room
   *  members: the approval surface rules). */
  ownerSessionId?(sessionId: string): string;
}) {
  const { live: liveWindow, require: requireWindow } = windowAccess(options.window);
  // Only when a remote device is the sole viewer does an error say so.
  const viewer = {
    requireWindow,
    remoteViewing: async (sessionId: string) => Boolean(await options.remoteViewing?.(sessionId).catch(() => false)),
  };

  // Console output and frame navigations of the displayed pages arrive on the
  // main window's webContents; observed once per webContents.
  const observed = new WeakSet<WebContents>();
  const observeContents = (contents: WebContents) => {
    if (observed.has(contents)) return;
    observed.add(contents);
    watchPageContents(contents, service);
    // A pane page that loaded again within its revision gets the tab's marks back.
    contents.on('did-frame-finish-load', (_event, isMainFrame, processId, routingId) => {
      if (isMainFrame) return;
      void import('electron').then(({ webFrameMain }) => {
        const frame = webFrameMain.fromId(processId, routingId);
        if (!frame || frame.isDestroyed()) return;
        void preparePaneFrame(frame, service);
      });
    });
  };
  // The request filter belongs to the session, not a window, and goes on only
  // once a page exists to be held to it (the first page prepared).
  const filtered = new WeakSet<object>();
  const observePageProblems = (contents: WebContents) => {
    observeContents(contents);
    if (filtered.has(contents.session)) return;
    filtered.add(contents.session);
    watchPageRequests(contents.session.webRequest, service);
  };

  /** PNG of the displayed tab body, once its switched-in revision is ready. */
  const captureBody = async (sessionId: string, tab: VisualizeTabView): Promise<Buffer> => {
    const window = requireWindow();
    return captureTabBody(window, sessionId, tab, {
      isReady: () => service.isTabReady(sessionId, tab.id, tab.revision),
      waitReady: (signal) => service.waitForTabReady(sessionId, tab.id, tab.revision, signal),
    });
  };

  /** Rasterized pages of a pane's PDF / Office file, by the editor's own rasterizer. */
  const documentPages: ExportRenderers['documentPages'] = async (file, pages) => {
    const reply = (await options.invokeDesktopOperation('documentPreviewPagesIn', [
      dirname(file),
      basename(file),
      { pages },
    ])) as { pageCount: number; pages: Array<{ mime: string; base64: string }> };
    return {
      pageCount: reply.pageCount,
      pages: reply.pages.map((page) => ({ mime: page.mime, bytes: Buffer.from(page.base64, 'base64') })),
    };
  };

  /** To the main window only; with no window the event is dropped. */
  function publishToWindow(event: DesktopVisualizeEvent): void {
    const contents = liveWindow()?.webContents;
    if (!contents) return;
    observeContents(contents);
    watchVisualizeZoomInput(contents);
    contents.send(DESKTOP_IPC.visualizeChanged, event);
  }

  const service: VisualizeService = createVisualizeService({
    ...(options.versionsDirectory ? { versions: { directory: options.versionsDirectory } } : {}),
    thumbnail: (sessionId, tab, targets, signal) => {
      const window = liveWindow();
      return cardThumbnail(window, sessionId, tab, targets, signal, {
        isReady: () => service.isTabReady(sessionId, tab.id, tab.revision),
        waitReady: (waitSignal) => service.waitForTabReady(sessionId, tab.id, tab.revision, waitSignal),
      });
    },
    // Audio and video need the panel (the capture fallback): no picture.
    async thumbnailOffscreen(_sessionId, tab, files, signal) {
      let provisional = false;
      let png: Buffer;
      try {
        png = await exportTabBytes(() => Promise.reject(new Error('only the panel can draw this tab')), tab, 'png', 0, {
          files,
          renderers: thumbnailRenderers({ ...exportRenderers, documentPages }, signal, () => {
            provisional = true;
          }),
          tiles: true,
        });
      } catch (error) {
        if (isThumbnailRefused(error)) return { png: null, refused: true };
        throw error;
      }
      if (signal.aborted) return null;
      const { nativeImage } = await import('electron');
      const fitted = fitVisualizeThumbnail(nativeImage.createFromBuffer(png));
      return fitted ? { png: fitted, provisional } : null;
    },
    ...(options.sessionCwd ? { sessionCwd: options.sessionCwd } : {}),
    ...(options.ownerSessionId ? { ownerSessionId: options.ownerSessionId } : {}),
    windowAvailable: () => liveWindow() !== null,
    browserAvailable: options.browserAvailable,
    watchBrowserTab: options.watchBrowserTab,
    publish: publishToWindow,
    publishHost: options.publishRemote,
    prepareInlinePage: (content) => inlinePageUrl(content, liveWindow()?.webContents, observePageProblems),
    revokeInlinePage: revokeInlinePageUrl,
    remoteViewing: viewer.remoteViewing,
    preparePane: (target) =>
      panePreviewUrl(target, {
        contents: () => liveWindow()?.webContents,
        observe: observePageProblems,
        convertDocument: (cwd, rel) => options.invokeDesktopOperation('documentPreviewIn', [cwd, rel]),
      }),
    watch: watchFile,
    // Same guard as capture: never report marks nobody can see. A paired
    // device that alone shows the tab draws them from the tab state (null).
    async annotate(sessionId, tab, marks) {
      let window: BrowserWindow;
      try {
        window = await requireShownWindow(sessionId, tab, viewer, REMOTE_ONLY_ANNOTATE);
      } catch (error) {
        if (error instanceof Error && error.message === REMOTE_ONLY_ANNOTATE) return null;
        throw error;
      }
      return annotatePanes(window, tab, marks);
    },
    async annotateOffscreen(pane, allowNetwork, { marks, viewport, roots }) {
      const read = await inspectPageOffscreen(pane.url, allowNetwork, visualizeOverlayScript(marks), {
        ...(viewport ? { viewport } : {}),
        roots,
      });
      const raw = read.data as { invalid?: unknown; marks?: unknown } | null;
      const result = {
        invalid: Array.isArray(raw?.invalid) ? raw.invalid.map(String) : [],
        marks: Array.isArray(raw?.marks)
          ? raw.marks.map((entry: { selector?: unknown; label?: unknown; count?: unknown }) => ({
              selector: String(entry?.selector ?? ''),
              label: String(entry?.label ?? ''),
              count: Number(entry?.count ?? 0),
            }))
          : [],
      };
      return { result, problems: read.problems };
    },
    // Screen reading runs in the desktop window's own pane frames.
    async inspect(sessionId, tab, request) {
      const window = await requireShownWindow(sessionId, tab, viewer, REMOTE_ONLY_INSPECT);
      return inspectPanes(window, tab, request);
    },
    // Without the panel (an agent turn leaves it alone): a hidden window.
    async inspectOffscreen(pane, allowNetwork, { viewport, selector, roots }) {
      const read = await inspectPageOffscreen(
        pane.url,
        allowNetwork,
        visualizeInspectScript(selector ? { selector } : {}),
        { ...(viewport ? { viewport } : {}), roots }
      );
      return { result: read.data, problems: read.problems };
    },
    // `act` runs in the desktop window's own pane frame, the user watching.
    async act(sessionId, tab, pane, steps) {
      const window = await requireShownWindow(sessionId, tab, viewer, REMOTE_ONLY_ACT);
      return actPane(window, tab, pane, steps);
    },
    async actOffscreen(pane, allowNetwork, { steps, viewport, roots, capture }) {
      const read = await actPageOffscreen(pane.url, allowNetwork, (exec) => runActSteps(steps, exec), {
        viewport,
        roots,
        capture: (outcomes) => capture && !actScriptStillRunning(outcomes),
      });
      return { outcomes: read.data.result, ...(read.data.png ? { png: read.data.png } : {}), problems: read.problems };
    },
    async ensureShown(sessionId, tab) {
      const window = requireWindow();
      await shownBody(window, sessionId, tab);
      await shownHtmlFrames(window, tab);
    },
    // On the desktop window, else on a paired remote device showing the session.
    async onScreen(sessionId, tab) {
      const window = liveWindow();
      const desktop = window ? await desktopScreenState(window, sessionId, tab) : 'hidden';
      if (desktop === 'visible' || (await viewer.remoteViewing(sessionId))) return 'visible';
      return desktop;
    },
    // The window's own state, then the sessions its renderer reports painting
    // (one per pane, read only while the window is in front), else a paired
    // device showing the session.
    async sessionReach(sessionId) {
      if (await viewer.remoteViewing(sessionId)) return 'shown';
      const window = liveWindow();
      if (!window || window.isMinimized() || !window.isVisible()) return 'hidden';
      if (!window.isFocused()) return 'background';
      return isSessionOnScreen(window, sessionId) ? 'shown' : 'not-open';
    },
    capture: captureBody,
    chooseExportPath: (request) => chooseExportPath(requireWindow, request),
    renderExport: (pane, format, allowNetwork, options) =>
      renderPageExportDetailed(pane.url, format, allowNetwork, options),
    exportBytes: (sessionId, tab, format, paneIndex, files, onPagesCut) =>
      exportTabBytes(
        () => captureBody(sessionId, tab),
        tab,
        format,
        paneIndex,
        files && { files, renderers: { ...exportRenderers, documentPages }, onPagesCut }
      ),
  });
  // `Object.assign` below writes over the service's own `snapshot`, so the guarded one keeps a hold of it first.
  const serviceSnapshot = service.snapshot.bind(service);
  return Object.assign(service, createFeedbackHost(service, { live: liveWindow, require: requireWindow }), {
    /** A window opened after the tabs were made reads them here before it mounts their frames: guarded from that moment. */
    snapshot: (...args: Parameters<VisualizeService['snapshot']>) => {
      const contents = liveWindow()?.webContents;
      if (contents) observeContents(contents);
      return serviceSnapshot(...args);
    },
    /** A web URL the core's agent opened (`ui/openRequested`): handed to the window exactly as the service's own
     *  `openUrl` publish is. */
    openRequested: publishToWindow,
  });
}

export type DesktopVisualize = ReturnType<typeof createDesktopVisualize>;

import { basename, dirname } from 'node:path';
import type { BrowserWindow, NativeImage, WebContents } from 'electron';

import { DESKTOP_IPC } from '../../shared/contract';
import { paintedSessionIds } from '../screen-sessions';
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
  FramesChanged,
  framesShowPassword,
  inspectPageOffscreen,
  pageReadyScript,
  RENDER_TIMEOUT_MS,
  renderPageExportDetailed,
  STABILITY_QUIET_MS,
  STABILITY_ROUNDS,
} from './export-render';
import { isNotDrawable, NotDrawable } from './export-offscreen';
import {
  chooseExportPath,
  DocumentConverting,
  type ExportRenderers,
  exportRenderers,
  exportRenderersUntil,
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
  isLiveWindow,
  leasePrefix,
  sessionBodyShown,
  paneLoadedIn,
  shownBody,
  windowAccess,
  windowShowing,
} from './host-frames';
import { inlinePageUrl, panePreviewUrl, revokeInlinePageUrl } from './host-pane-preview';
import { watchPageContents, watchPageRequests } from './host-page-observer';
import { annotatePanes, inspectPanes, requireShownWindow, shownHtmlFrames } from './host-page-ops';
import { watchVisualizeZoomInput } from './host-zoom-input';
import { watchPaneSound } from './host-sound';
import { watchViewerPlace } from './host-viewer-place';
import { PAGE_SETTLE_LIMIT_MS, pauseAbortable, showsContent, stabilitySample } from './page-content';
import { preparePaneFrame } from './host-pane-frame';
import {
  createVisualizeService,
  type VisualizeService,
  type VisualizeServiceDeps,
  type VisualizeThumbnailResult,
} from './service';

/** annotate on a tab only a paired remote device is showing (internal: the
 *  marks are then drawn by that device from the tab state). */
export const REMOTE_ONLY_ANNOTATE = 'the tab is shown only on a paired remote device';

/** inspect on a tab only a paired remote device is showing: the reading runs
 *  in the desktop window's panes. */
const REMOTE_ONLY_INSPECT =
  'inspect reads the page in the Mixdog desktop window, and this tab is shown only on a paired remote device; ask the user to open the visualize panel on the desktop, then retry';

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
    .map((pane, index) => ({ pane, index }))
    .filter(({ pane }) => pane.kind === 'html' && pane.url)
    .map(({ pane, index }) => {
      const prefix = leasePrefix(pane.url as string);
      return { pane, index, frames: all.filter((frame) => !frame.isDestroyed() && frame.url.startsWith(prefix)) };
    });
}

/** Awaits in-page readiness (DOM interactive/complete, fonts, same-origin
 *  subframes, chart attribute, two paint frames) once across every HTML pane
 *  of `tab` that draws (`alone`: the one shown by itself) without hanging on
 *  endless subresources (`waitForLoad: false`). */
async function awaitPagesReady(
  window: BrowserWindow,
  tab: VisualizeTabView,
  alone: number | undefined,
  signal: AbortSignal
): Promise<boolean> {
  const panes = htmlPaneFrames(window, tab).filter(({ index }) => alone === undefined || index === alone);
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
 *  any error, rejection, or missing live frame; `FramesChanged` is thrown on. */
async function showsPassword(window: BrowserWindow, tab: VisualizeTabView): Promise<boolean> {
  try {
    for (const { frames } of htmlPaneFrames(window, tab)) {
      const seen = new Set(
        frames
          .filter((root) => !root.isDestroyed())
          .flatMap((root) => (Array.isArray(root.framesInSubtree) ? root.framesInSubtree : [root]))
          .filter((frame) => !frame.isDestroyed())
      );
      if (!seen.size || (await framesShowPassword([...seen]))) return true;
    }
    return false;
  } catch (error) {
    if (error instanceof FramesChanged) throw error;
    return true;
  }
}

interface BodyCaptureResult {
  image: NativeImage | null;
  /** True when a visible password field was found (or the check failed) before or after capturing a bitmap. */
  refused: boolean;
  /** False when the pages were still loading, or the picture still moving, as it was taken. */
  settled: boolean;
  /** The tab lies under something else of the app: the window has no picture of it. */
  covered?: true;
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
  wait: (ms: number, signal: AbortSignal) => Promise<void> = pauseAbortable,
  options: { checkPassword?: boolean } = {}
): Promise<BodyCaptureResult> {
  const empty: BodyCaptureResult = { image: null, refused: false, settled: false };
  const refused: BodyCaptureResult = { image: null, refused: true, settled: false };
  const guarded = options.checkPassword !== false;
  if (signal.aborted || window.isDestroyed()) return empty;
  const initialRect = await bodyRectNow(window, sessionId, tab.id).catch(() => null);
  if (!initialRect || signal.aborted) return empty;
  if (initialRect.covered) return { ...empty, covered: true };
  if (!(await awaitPagesReady(window, tab, initialRect.alone, signal))) return empty;
  let image: NativeImage | null = null;
  let previous: Buffer | null = null;
  for (let round = 0; round < STABILITY_ROUNDS; round += 1) {
    if (signal.aborted || window.isDestroyed()) return empty;
    const rect = await bodyRectNow(window, sessionId, tab.id).catch(() => null);
    if (!rect || signal.aborted) return empty;
    if (rect.covered) return { ...empty, covered: true };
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
  wait: (ms: number, signal: AbortSignal) => Promise<void> = pauseAbortable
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
    const { image, covered } = await settledBodyCapture(window, sessionId, tab, controller.signal, pauseAbortable, {
      checkPassword: false,
    });
    if (covered) throw new Error('something in the Mixdog window covers the tab; close it, then retry');
    if (!image) throw ended('the tab left the screen while it was being captured');
    return capturedPng(image);
  } finally {
    clearTimeout(timer);
    controller.abort();
  }
}

/** Whether the shown page has drawn nothing yet, so its picture would be an empty box. */
async function showsNothing(window: BrowserWindow, tab: VisualizeTabView, image: NativeImage): Promise<boolean> {
  // A flat image file is its own content; markup and pages draw theirs after they are on screen.
  if (!tab.panes.every((pane) => pane.kind === 'html' || pane.kind === 'inline')) return false;
  const inAnyPage = async (script: string) => {
    const answers = await Promise.all(
      htmlPaneFrames(window, tab).map(({ frames }) => frames[0]?.executeJavaScript(script))
    );
    return answers.includes(true);
  };
  return !(await showsContent(image, inAnyPage));
}

/** The picture of the tab as the window shows it; null when it shows none of it. */
async function shownThumbnail(
  window: BrowserWindow,
  sessionId: string,
  tab: VisualizeTabView,
  signal: AbortSignal,
  ready: { isReady(): boolean; waitReady(signal: AbortSignal): Promise<boolean> }
): Promise<VisualizeThumbnailResult> {
  // A buffered pane shows its revision once the renderer says so: until then the frame on screen is the earlier one.
  const waits =
    tab.panes.some(isBufferedPane) &&
    !ready.isReady() &&
    (await bodyRectNow(window, sessionId, tab.id).catch(() => null)) !== null;
  if (waits && !(await ready.waitReady(signal))) return null;
  if (signal.aborted) return null;
  const result = await settledBodyCapture(window, sessionId, tab, signal);
  // A page showing a password field (or failing the check) is never pictured or stood in for.
  if (result.refused) return { png: null, refused: true };
  if (result.covered) return { png: null, fallbackOffscreen: true };
  if (!result.image) return null;
  if (await showsNothing(window, tab, result.image)) return { png: null, fallbackOffscreen: true };
  const png = fitVisualizeThumbnail(result.image);
  return png && { png, provisional: !result.settled };
}

/** The card picture of a tab from the window, while that shows it. A page not on screen within the limit (it never
 *  finishes loading, or the user went to another tab), or replacing its frames as they are checked, is left to an
 *  off-screen render. */
export async function cardThumbnail(
  window: BrowserWindow | null,
  sessionId: string,
  tab: VisualizeTabView,
  targets: Array<{ kind: string; path: string }>,
  signal: AbortSignal,
  ready: { isReady(): boolean; waitReady(signal: AbortSignal): Promise<boolean> }
): Promise<VisualizeThumbnailResult> {
  if (window?.isVisible() && !window.isMinimized()) {
    const waiting = new AbortController();
    const stop = () => waiting.abort();
    const timer = setTimeout(stop, PAGE_SETTLE_LIMIT_MS);
    signal.addEventListener('abort', stop, { once: true });
    const shown = await raceAbort(shownThumbnail(window, sessionId, tab, waiting.signal, ready), waiting.signal);
    clearTimeout(timer);
    signal.removeEventListener('abort', stop);
    if (shown.ok && shown.value) return shown.value;
    if (!shown.ok && !signal.aborted) return { png: null, fallbackOffscreen: true };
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
  /** The windows parts of the main one stand in by themselves, on its connection and in its web session. */
  separateWindows?(): readonly BrowserWindow[];
  /** Whether a window of the app has the focus, one without visuals included. */
  appInFront?(): boolean;
  invokeDesktopOperation(method: string, args: unknown[]): Promise<unknown>;
  browserAvailable(): boolean;
  watchBrowserTab?(sessionId: string, requestId: string): { page: Promise<string | null>; cancel(): void } | undefined;
  /** Mirror every change to the daemon for paired remote clients. */
  publishRemote?(event: VisualizeHostEvent): void;
  /** Whether a paired remote device is showing this session's visualize tabs. */
  remoteViewing?(sessionId: string): Promise<boolean>;
  /** Whether a paired remote device has this session's conversation in view, its panel open or not. */
  remoteConversation?(sessionId: string): Promise<boolean>;
  /** Version history folder (the app's data folder); absent = no history. */
  versionsDirectory?: string;
  /** A session's working directory (reopening a closed tab from its card). */
  sessionCwd?(sessionId: string): Promise<string | null>;
  /** The listed conversation a session's work shows in (sub-agents, room
   *  members: the approval surface rules). */
  ownerSessionId?(sessionId: string): string;
  /** Test seam: override off-screen page inspection. */
  inspectOffscreen?: VisualizeServiceDeps['inspectOffscreen'];
  /** Test seam: override off-screen page interaction. */
  actOffscreen?: VisualizeServiceDeps['actOffscreen'];
}) {
  const { live: liveWindow, require: requireWindow } = windowAccess(options.window);
  const separateWindows = () => (options.separateWindows?.() ?? []).filter(isLiveWindow);
  const allWindows = () => [liveWindow(), ...separateWindows()].filter((window) => window !== null);
  const windowOf = (contents: WebContents) => allWindows().find((window) => window.webContents === contents) ?? null;
  const panelWindow = (sessionId: string, tabId: string) =>
    windowShowing(liveWindow(), separateWindows(), sessionId, tabId);
  const requirePanelWindow = async (sessionId: string, tabId: string) =>
    (await panelWindow(sessionId, tabId)) ?? requireWindow();
  // Only when a remote device is the sole viewer does an error say so.
  const viewer = {
    requireWindow: requirePanelWindow,
    remoteViewing: async (sessionId: string) => Boolean(await options.remoteViewing?.(sessionId).catch(() => false)),
  };
  const remoteConversation = async (sessionId: string) =>
    Boolean(await options.remoteConversation?.(sessionId).catch(() => false));

  // Console output, frame navigations and zoom gestures of the displayed pages
  // arrive on their window's webContents; observed once per webContents, before
  // any page can load there.
  const observed = new WeakSet<WebContents>();
  const observeContents = (contents: WebContents) => {
    if (observed.has(contents)) return;
    observed.add(contents);
    watchPageContents(contents, service);
    watchVisualizeZoomInput(contents);
    watchPaneSound(contents, (url) => service.isPaneFrame(url));
    watchViewerPlace(contents);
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

  /** What a capture waits on before the tab's switched-in revision is on screen. */
  const tabReadiness = (sessionId: string, tab: VisualizeTabView) => ({
    isReady: () => service.isTabReady(sessionId, tab.id, tab.revision),
    waitReady: (signal: AbortSignal) => service.waitForTabReady(sessionId, tab.id, tab.revision, signal),
  });

  /** PNG of the displayed tab body, once its switched-in revision is ready. */
  const captureBody = async (sessionId: string, tab: VisualizeTabView): Promise<Buffer> =>
    captureTabBody(await requirePanelWindow(sessionId, tab.id), sessionId, tab, tabReadiness(sessionId, tab));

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

  /** To the main window and those apart from it; with no window the event is dropped. A web page the agent opened goes to the
   *  main window alone. */
  function publishToWindow(event: DesktopVisualizeEvent): void {
    const { openUrl: _url, openRequestId: _request, ...panel } = event;
    const main = liveWindow();
    for (const window of allWindows()) {
      const contents = window.webContents;
      if (window === main) contents.send(DESKTOP_IPC.visualizeChanged, event);
      else if (panel.state || panel.reveal) contents.send(DESKTOP_IPC.visualizeChanged, panel);
    }
  }

  const service: VisualizeService = createVisualizeService({
    ...(options.versionsDirectory ? { versions: { directory: options.versionsDirectory } } : {}),
    thumbnail: async (sessionId, tab, targets, signal) =>
      cardThumbnail(
        await panelWindow(sessionId, tab.id),
        sessionId,
        tab,
        targets,
        signal,
        tabReadiness(sessionId, tab)
      ),
    // Audio and video need the panel (the capture fallback): no picture.
    async thumbnailOffscreen(_sessionId, tab, files, signal, late) {
      let provisional = false;
      let blank = false;
      let offline = false;
      let png: Buffer;
      try {
        const panelOnly = () => Promise.reject(new NotDrawable('only the panel can draw this tab'));
        png = await exportTabBytes(panelOnly, tab, 'png', 0, {
          files,
          renderers: thumbnailRenderers({ ...exportRenderers, documentPages }, signal, {
            late,
            onUnstable: () => {
              provisional = true;
            },
            onBlank: () => {
              blank = true;
            },
            onOffline: () => {
              offline = true;
            },
          }),
          tiles: true,
        });
      } catch (error) {
        if (isThumbnailRefused(error)) return { png: null, refused: true };
        if (error instanceof DocumentConverting) return { png: null, converting: error.converted };
        if (isNotDrawable(error)) return { png: null, reason: (error as Error).message, lasting: true };
        throw error;
      }
      if (signal.aborted) return null;
      // An empty page gets no picture: its card shows the kind's icon, not a blank box. One not waited on, or still
      // loading, may show something the next time.
      if (blank && tab.panes.length === 1)
        return { png: null, reason: 'the page shows nothing', lasting: late === true && !provisional && !offline };
      const { nativeImage } = await import('electron');
      const fitted = fitVisualizeThumbnail(nativeImage.createFromBuffer(png));
      if (!fitted) return { png: null, reason: 'the picture is empty or too large', lasting: true };
      return { png: fitted, provisional, offline };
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
    panesLoaded: (urls) => allWindows().some((window) => paneLoadedIn(window, urls)),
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
    async annotateOffscreen(pane, allowNetwork, { marks, viewport, roots, signal }) {
      const read = await inspectPageOffscreen(pane.url, allowNetwork, visualizeOverlayScript(marks), {
        ...(viewport ? { viewport } : {}),
        roots,
        signal,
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
    async inspect(sessionId, tab) {
      const window = await requireShownWindow(sessionId, tab, viewer, REMOTE_ONLY_INSPECT);
      return inspectPanes(window, tab);
    },
    // Screen reading always runs off screen in a hidden window so the user's panel stays untouched.
    inspectOffscreen:
      options.inspectOffscreen ??
      (async (pane, allowNetwork, { viewport, selector, roots, signal }) => {
        const read = await inspectPageOffscreen(
          pane.url,
          allowNetwork,
          visualizeInspectScript(selector ? { selector } : {}),
          { ...(viewport ? { viewport } : {}), roots, signal }
        );
        return { result: read.data, problems: read.problems };
      }),
    // `act` always runs off screen in a hidden window so the user's panel stays untouched.
    actOffscreen:
      options.actOffscreen ??
      (async (pane, allowNetwork, { steps, viewport, roots, capture, signal }) => {
        const read = await actPageOffscreen(pane.url, allowNetwork, (exec) => runActSteps(steps, exec), {
          viewport,
          roots,
          signal,
          capture: (outcomes) => capture && !actScriptStillRunning(outcomes),
        });
        return {
          outcomes: read.data.result,
          ...(read.data.png ? { png: read.data.png } : {}),
          problems: read.problems,
        };
      }),
    async ensureShown(sessionId, tab) {
      const window = await requirePanelWindow(sessionId, tab.id);
      await shownBody(window, sessionId, tab);
      await shownHtmlFrames(window, tab);
    },
    // On a desktop window, else on a paired remote device showing the session.
    async onScreen(sessionId, tab) {
      const window = await panelWindow(sessionId, tab.id);
      const desktop = window ? await desktopScreenState(window, sessionId, tab) : 'hidden';
      if (desktop === 'visible' || (await viewer.remoteViewing(sessionId))) return 'visible';
      return (await remoteConversation(sessionId)) ? 'remote' : desktop;
    },
    // The sessions the pages of the windows report painting (one per pane), read while one of the app's windows is in
    // front, else a paired device showing the session, else the state of the windows.
    async sessionReach(sessionId) {
      if (await viewer.remoteViewing(sessionId)) return 'shown';
      const up = allWindows().filter((window) => window.isVisible() && !window.isMinimized());
      const inFront = options.appInFront?.() ?? up.some((window) => window.isFocused());
      if (inFront && up.some((window) => paintedSessionIds(window).includes(sessionId))) return 'shown';
      for (const apart of separateWindows())
        if (apart.isFocused() && (await sessionBodyShown(apart, sessionId))) return 'shown';
      if (await remoteConversation(sessionId)) return 'remote';
      if (!up.length) return 'hidden';
      return inFront ? 'not-open' : 'background';
    },
    capture: captureBody,
    chooseExportPath: (request) =>
      chooseExportPath(() => separateWindows().find((window) => window.isFocused()) ?? requireWindow(), request),
    renderExport: (pane, format, allowNetwork, options) =>
      renderPageExportDetailed(pane.url, format, allowNetwork, options),
    exportBytes: (sessionId, tab, format, paneIndex, files, onPagesCut, signal) =>
      exportTabBytes(
        () => captureBody(sessionId, tab),
        tab,
        format,
        paneIndex,
        files && { files, renderers: { ...exportRenderersUntil(signal), documentPages }, onPagesCut }
      ),
  });
  for (const window of allWindows()) observeContents(window.webContents);
  return Object.assign(
    service,
    createFeedbackHost(service, { all: allWindows, of: windowOf, require: requireWindow }),
    {
      /** For a window made after this host, before it loads anything: its page may mount frames before it asks for a thing. */
      guardWindow: observeContents,
      /** A web URL the core's agent opened (`ui/openRequested`): handed to the window exactly as the service's own
       *  `openUrl` publish is. */
      openRequested: publishToWindow,
    }
  );
}

export type DesktopVisualize = ReturnType<typeof createDesktopVisualize>;

import type { WebContents } from 'electron';

import { BROWSER_DIALOG_BLOCKING } from '../../shared/browser-input-policy';
import type { DesktopRemoteBrowserStreamFrame } from '../../shared/contract';
import type { DesktopRemoteBrowserFocusedField } from '../../shared/contract-browser';
import { browserDocumentId } from './host-state';
import { CDP_REQUEST_TIMEOUT_MS } from './host-types';
import { dropNewestFrame, freeFrames, handOffEnded, pictureMade } from './remote-capture-pace';
import { createFocusMemory, type FocusMemory, type FocusReaderPage, readFocus } from './remote-field';
import { buildFrame, frameSignature } from './remote-frame';
import { schedulePublish } from './remote-frame-publish';
import { lockRemoteGeometry, readRemotePagePixelRatio } from './remote-geometry';
import { jpegSize } from './remote-jpeg-size';
import { driveGuest } from './remote-guest-drive';
import { createPageAnswers } from './remote-page-answers';
import {
  captureFirstFrame,
  captureViewportScreenshot,
  runMatches,
  startScreencastRun,
  stopRun,
} from './remote-screencast';
import {
  type BrowserRemoteControlHost,
  type PictureView,
  type RemoteStream,
  type ScreencastRun,
  sizeKey,
  viewportKey,
} from './remote-stream';

type StreamEngineHost = Pick<
  BrowserRemoteControlHost,
  | 'state'
  | 'cdp'
  | 'ensureGuest'
  | 'currentGuest'
  | 'tabs'
  | 'dialog'
  | 'publishFrame'
  | 'drive'
  | 'geometryChanged'
  | 'captured'
>;

const NO_PICTURE: PictureView = { size: { width: 0, height: 0 }, viewport: { width: 0, height: 0 } };

/** How long a page acts on a person's input: Chromium's own measure, its transient user activation. */
const REACTION_MS = 5_000;

/** Whether the viewport fit asked for (if any) was applied to this very page and document. */
function fitApplied(stream: RemoteStream, guest: WebContents, documentId: string): boolean {
  return (
    !stream.viewport ||
    (stream.driven?.guest === guest &&
      stream.driven.documentId === documentId &&
      stream.driven.key === viewportKey(stream.viewport))
  );
}

/** The page cannot tell: whatever is typed may be a secret. */
const UNKNOWN_FIELD: DesktopRemoteBrowserFocusedField = { id: '', secret: true };
/** It has not yet. */
const PENDING_FIELD: DesktopRemoteBrowserFocusedField = { ...UNKNOWN_FIELD, pending: true };

const fieldOf = (stream: RemoteStream, documentId: string) =>
  stream.field?.documentId === documentId ? stream.field.focused : PENDING_FIELD;

/** The geometry lock of a session's streams, shared by their screencast runs. */
function createGeometryLock(host: StreamEngineHost) {
  const { cdp } = host;
  /** Geometry generations per session, monotonic across that session's streams. */
  const generations = new Map<string, number>();
  /** Runs whose page re-laid out: its pixel ratio is being read again. */
  const relocking = new WeakSet<ScreencastRun>();

  /** Lock the page as the screencast describes it (`css`) at the stream's
   *  pixel ratio, unless it already is: a new generation for the viewers. */
  function lock(sessionId: string, stream: RemoteStream, css: { width: number; height: number }): void {
    const ratio = stream.pixelRatio ?? 1;
    const current = stream.geometry?.geometry;
    if (
      current &&
      current.cssWidth === Math.round(css.width) &&
      current.cssHeight === Math.round(css.height) &&
      current.deviceScaleFactor === ratio
    ) {
      return;
    }
    const generation = (generations.get(sessionId) ?? 0) + 1;
    generations.set(sessionId, generation);
    stream.geometry = lockRemoteGeometry(
      { cssWidth: css.width, cssHeight: css.height, devicePixelRatio: ratio },
      stream.options,
      generation
    );
    host.geometryChanged?.(sessionId, stream.geometry.geometry);
  }

  /** The page's CSS size changed under the lock (a PC-side resize or zoom):
   *  read its pixel ratio again, then lock the new layout. */
  async function relock(
    sessionId: string,
    stream: RemoteStream,
    run: ScreencastRun,
    css: { width: number; height: number }
  ) {
    if (relocking.has(run)) return;
    relocking.add(run);
    try {
      stream.pixelRatio = (await readRemotePagePixelRatio(cdp, run.guest).catch(() => null)) ?? stream.pixelRatio;
      if (stream.run === run) lock(sessionId, stream, css);
    } finally {
      relocking.delete(run);
    }
  }

  return { lock, relock, forget: (sessionId: string) => generations.delete(sessionId) };
}

/** Turns a stream's screencast images and its page's facts into queued frames. */
function createStreamFeed(
  host: StreamEngineHost,
  streams: ReadonlyMap<string, RemoteStream>,
  { lock, relock }: ReturnType<typeof createGeometryLock>
) {
  const { state, cdp } = host;

  /** The run pictures the page the session shows, as it is now. */
  const shown = (sessionId: string, stream: RemoteStream, run: ScreencastRun): boolean =>
    stream.run === run &&
    host.currentGuest(sessionId) === run.guest &&
    run.commits === state.for(run.guest).documentCommits;

  /** Screenshot capture of the run's page: one in flight, newest only. */
  async function shoot(
    sessionId: string,
    stream: RemoteStream,
    run: ScreencastRun,
    viewport: { width: number; height: number }
  ) {
    if (run.shooting) {
      run.dirty = true;
      return;
    }
    run.shooting = true;
    let queued = false;
    try {
      do {
        run.dirty = false;
        queued = false;
        run.refreshed = true;
        const data = await captureViewportScreenshot(cdp, run.guest);
        if (stream.run !== run || stream.geometry?.capture !== 'screenshot') return;
        queued = Boolean(data) && queueImage(sessionId, stream, run, data, viewport);
      } while (run.dirty);
    } catch {
      // The page went away or refused the capture; the next repaint retries.
    } finally {
      run.shooting = false;
      if (queued) pictureMade(cdp, stream, run);
      else dropNewestFrame(cdp, stream, run);
    }
  }

  /** A screencast frame: the picture itself, or — when the locked geometry
   *  captures at the page's device pixels — the signal that it repainted.
   *  False when it is dropped, a paint of our own making included. */
  function onScreencastImage(
    sessionId: string,
    stream: RemoteStream,
    run: ScreencastRun,
    data: string,
    viewport: { width: number; height: number }
  ): boolean {
    if (!shown(sessionId, stream, run)) return false;
    if (viewport.width > 0 && viewport.height > 0) {
      const locked = stream.geometry?.geometry;
      if (!locked) lock(sessionId, stream, viewport);
      else if (locked.cssWidth !== Math.round(viewport.width) || locked.cssHeight !== Math.round(viewport.height)) {
        // Chromium enlarges an emulated page for its screenshot; the size of a fitted one changes for nothing else.
        if (run.shooting && stream.viewport) return false;
        void relock(sessionId, stream, run, viewport);
      }
    }
    const again = run.refreshed && data === run.seen;
    run.refreshed = false;
    if (again) return false;
    run.seen = data;
    if (stream.geometry?.capture === 'screenshot') {
      void shoot(sessionId, stream, run, viewport);
      return true;
    }
    return queueImage(sessionId, stream, run, data, viewport);
  }

  /** Queue a frame of a page's document: its facts, and the picture `view`
   *  describes (0×0 for none) with `image` when one goes out with it. */
  function composeFrame(
    sessionId: string,
    stream: RemoteStream,
    guest: WebContents,
    documentId: string,
    view: PictureView,
    image: DesktopRemoteBrowserStreamFrame['image'],
    /** `view` is a picture of the capture run at the stream's current size. */
    current: boolean
  ): void {
    const field = fieldOf(stream, documentId);
    stream.signature = frameSignature(host, sessionId, guest, documentId, view, field);
    stream.seq += 1;
    const frame = buildFrame(host, sessionId, stream.seq, guest, documentId, view, image, field);
    if (stream.fitFailed) {
      // Definite: the fit asked for will not come; a take-over stops waiting.
      stream.pending = { ...frame, fitFailed: true };
    } else {
      // Settled: the layout was decided and, if it is a fit, the fit applied
      // to this very page and document (`driven`), pictured by the current run.
      const settled =
        stream.layout !== 'undecided' && fitApplied(stream, guest, documentId) && current && view.size.width > 0;
      stream.pending = settled ? { ...frame, fitSettled: true } : frame;
    }
    schedulePublish(stream, host.publishFrame, () => handOffEnded(cdp, stream));
  }

  /** Queue the run's image of its page. False when it is dropped. */
  function queueImage(
    sessionId: string,
    stream: RemoteStream,
    run: ScreencastRun,
    data: string,
    viewport: { width: number; height: number }
  ): boolean {
    const { guest } = run;
    if (!shown(sessionId, stream, run) || guest.isDestroyed()) return false;
    // A frame from before a navigation must not carry the new document's id.
    if (browserDocumentId(state, guest) !== run.documentId) return false;
    run.view = { size: jpegSize(data) ?? viewport, viewport };
    composeFrame(
      sessionId,
      stream,
      guest,
      run.documentId,
      run.view,
      { mimeType: 'image/jpeg', data },
      run.size === sizeKey(stream)
    );
    const geometry = stream.geometry?.geometry;
    run.video =
      !!geometry &&
      host.captured?.(sessionId, { documentId: run.documentId, geometry, mimeType: 'image/jpeg', data }) === true;
    return true;
  }

  function publishFacts(sessionId: string, stream: RemoteStream): void {
    if (streams.get(sessionId) !== stream) return;
    const guest = host.currentGuest(sessionId);
    if (!guest || guest.isDestroyed()) return;
    const documentId = browserDocumentId(state, guest);
    const run = stream.run;
    const live =
      !!run && shown(sessionId, stream, run) && run.documentId === documentId && run.size === sizeKey(stream);
    const view = (live && run.view) || NO_PICTURE;
    const signature = frameSignature(host, sessionId, guest, documentId, view, fieldOf(stream, documentId));
    if (signature === stream.signature) return;
    // A metadata-only frame must not discard an image still waiting to go out.
    const waiting = live && stream.pending?.documentId === documentId ? stream.pending.image : undefined;
    composeFrame(sessionId, stream, guest, documentId, view, waiting, live);
  }

  return { shoot, onScreencastImage, publishFacts };
}

export function createRemoteStreamEngine(host: StreamEngineHost, streams: ReadonlyMap<string, RemoteStream>) {
  const { state, cdp, ensureGuest } = host;
  const geometry = createGeometryLock(host);
  const { lock } = geometry;
  const { shoot, onScreencastImage, publishFacts } = createStreamFeed(host, streams, geometry);

  const focusPage = (guest: WebContents, port: Electron.Debugger): FocusReaderPage => ({
    port,
    sessions: () => state.peek(guest)?.cdpSessions,
    focusedFrame: () => (guest.isDestroyed() ? null : guest.focusedFrame),
  });
  /** A field keeps its number for as long as its document is there, whoever reads it. */
  const memories = new WeakMap<WebContents, { documentId: string; memory: FocusMemory }>();
  const focusMemory = (guest: WebContents, documentId: string): FocusMemory => {
    const known = memories.get(guest);
    if (known?.documentId === documentId) return known.memory;
    const memory = createFocusMemory();
    memories.set(guest, { documentId, memory });
    return memory;
  };

  const answers = createPageAnswers(
    (sessionId, stream, guest) => streams.get(sessionId) === stream && host.currentGuest(sessionId) === guest
  );
  /** The pixel ratio each page was last read at. */
  const ratios = new WeakMap<WebContents, number>();

  /** Push the page's facts, then reconcile the screencast and push what that changed. */
  async function check(sessionId: string, stream: RemoteStream): Promise<void> {
    publishFacts(sessionId, stream);
    const loading = host.currentGuest(sessionId);
    // The load an input started is the page's reaction too.
    if (Date.now() < stream.reactingUntil && loading && !loading.isDestroyed() && loading.isLoadingMainFrame()) {
      stream.reactingUntil = Date.now() + REACTION_MS;
    }
    stream.run?.readField();
    if (!answers.leave(sessionId, stream) && stream.checking) return;
    stream.checking = true;
    try {
      await reconcile(sessionId, stream);
      publishFacts(sessionId, stream);
    } finally {
      stream.checking = false;
    }
  }

  /** Give back every page but `shown`: its capture stops and its own layout returns, whenever it answers that. */
  function leavePages(stream: RemoteStream, shown: WebContents | null): void {
    const { run, driven } = stream;
    if (run && run.guest !== shown) answers.send(run.guest, stopRun(cdp, stream));
    if (driven && driven.guest !== shown) {
      stream.driven = null;
      if (host.drive) answers.send(driven.guest, host.drive.restore(driven.guest));
    }
  }

  /** Drop the fit the stream's page holds, unless a new one was asked for meanwhile. */
  async function unfit(sessionId: string, stream: RemoteStream): Promise<void> {
    const driven = stream.driven;
    if (!driven || stream.viewport) return;
    stream.driven = null;
    if (host.drive) await answers.until(sessionId, stream, driven.guest, host.drive.restore(driven.guest));
  }

  /** The device pixel ratio the capture size honours; a ratio change of the
   *  same CSS layout is a new geometry too. */
  function applyRatio(sessionId: string, stream: RemoteStream, guest: WebContents, ratio: number | null): void {
    if (ratio === null) return;
    ratios.set(guest, ratio);
    if (ratio === stream.pixelRatio) return;
    stream.pixelRatio = ratio;
    const locked = stream.geometry?.geometry;
    if (locked) lock(sessionId, stream, { width: locked.cssWidth, height: locked.cssHeight });
  }

  /** Make the screencast match the session's current guest, document and size.
   *  `answering`: the page is known to answer again. */
  async function sync(sessionId: string, stream: RemoteStream, answering = false): Promise<void> {
    if (streams.get(sessionId) !== stream) return;
    const current = stream.run;
    const guest = current ? host.currentGuest(sessionId) : await ensureGuest(sessionId, { reveal: false });
    leavePages(stream, guest);
    if (!guest || guest.isDestroyed()) return;
    const answered = <T>(answer: Promise<T>): Promise<T> => answers.until(sessionId, stream, guest, answer);
    // Come back to while it still owes the answers it was left with: what it is sent takes effect, and nothing waits for it.
    const busy = !answering && answers.owes(guest);
    await answered(cdp.waitForInitialDocument(guest));
    const port = await answered(cdp.guestDebugger(guest));
    const documentId = browserDocumentId(state, guest);
    const size = sizeKey(stream);
    const target = { guest, port, documentId, commits: state.for(guest).documentCommits, size };
    if (runMatches(stream.run, target)) return;
    // The page shows another document than the one that was fitted.
    if (stream.run && stream.run.commits !== target.commits) stream.driven = null;
    await answered(stopRun(cdp, stream));
    if (current && current.size !== size) {
      // A frame captured at the old size must not reach the client as the new one.
      stream.pending = null;
    }
    // A page still fenced takes no fit: that is no failure of the fit, the next check tries again.
    await answered(cdp.waitForIdle(guest));
    // Every page, document and size change passes here, so an explicitly
    // driven viewport is re-applied before the new screencast captures anything.
    const fitting = driveGuest(host.drive, sessionId, stream, guest, documentId, answered);
    if (!busy) {
      await fitting;
      // The fit changed while this one was applied: the reconcile queued by that
      // change applies it and starts the capture; none starts at a size whose
      // fit this page does not hold.
      if (streams.get(sessionId) !== stream || !fitApplied(stream, guest, documentId)) return;
    }
    // A fit that failed was given up: the run captures the page as it is.
    target.size = sizeKey(stream);
    const reading = readRemotePagePixelRatio(cdp, guest).catch(() => null);
    if (busy) {
      applyRatio(sessionId, stream, guest, ratios.get(guest) ?? null);
      void answered(reading).then(
        (ratio) => applyRatio(sessionId, stream, guest, ratio),
        () => undefined
      );
    } else applyRatio(sessionId, stream, guest, await answered(reading));
    target.commits = state.for(guest).documentCommits;
    const capture = startScreencastRun(cdp, stream, target, {
      focusPage: focusPage(guest, port),
      focusMemory: focusMemory(guest, documentId),
      onField: (run, focused) => {
        // The answer stands for its document, also when the run it came through was restarted or could not start.
        if (streams.get(sessionId) !== stream || (stream.run && stream.run.documentId !== run.documentId)) return;
        stream.field = { documentId: run.documentId, focused: focused ?? UNKNOWN_FIELD };
        publishFacts(sessionId, stream);
      },
      onPageEvent: () => void check(sessionId, stream),
      onImage: (run, data, viewport) => onScreencastImage(sessionId, stream, run, data, viewport),
      // A failed capture leaves the screencast to deliver the first frame.
      onFirstFrameDue: (run) => {
        if (stream.geometry?.capture === 'screenshot') {
          if (stream.run !== run || run.view) return;
          const locked = stream.geometry.geometry;
          void shoot(sessionId, stream, run, { width: locked.cssWidth, height: locked.cssHeight });
          return;
        }
        void captureFirstFrame(cdp, stream, run, (data, viewport) =>
          onScreencastImage(sessionId, stream, run, data, viewport)
        ).catch(() => undefined);
      },
    });
    await answered(capture);
    if (!busy) return;
    // The page answers again, maybe with another document: fitted and captured anew, its pictures can be marked settled.
    stream.driven = null;
    await answered(stopRun(cdp, stream));
    await sync(sessionId, stream, true);
  }

  /** The viewer acts on the page: what it paints next is captured and sent without holding anything back, and the
   *  focus may have moved. */
  function react(stream: RemoteStream): void {
    stream.reactingUntil = Date.now() + REACTION_MS;
    if (!stream.run) return;
    freeFrames(cdp, stream, stream.run);
    stream.run.readField();
  }

  /** The focused field of `guest` as it is now; null when it cannot be told. */
  async function focusOf(guest: WebContents, signal?: AbortSignal): Promise<DesktopRemoteBrowserFocusedField | null> {
    // The dialog holds the page: it answers nothing until the dialog is gone.
    if (state.for(guest).pendingDialog) throw new Error(BROWSER_DIALOG_BLOCKING);
    await cdp.waitForIdle(guest, signal);
    const port = await cdp.guestDebugger(guest);
    const memory = focusMemory(guest, browserDocumentId(state, guest));
    return cdp.bounded(readFocus(focusPage(guest, port), memory), CDP_REQUEST_TIMEOUT_MS, 'focused field', signal);
  }

  /** Queue `step` behind the stream's work, which no longer waits for a page the stream left. */
  function enqueue(sessionId: string, stream: RemoteStream, step: () => Promise<void>): Promise<void> {
    answers.leave(sessionId, stream);
    // A failed step must not wedge the queue behind it; the next check retries.
    stream.work = stream.work.then(step).catch(() => undefined);
    return stream.work;
  }

  function reconcile(sessionId: string, stream: RemoteStream): Promise<void> {
    return enqueue(sessionId, stream, () => sync(sessionId, stream));
  }

  return {
    publishFacts,
    react,
    focusOf,
    check,
    reconcile,
    unfit: (sessionId: string, stream: RemoteStream) => enqueue(sessionId, stream, () => unfit(sessionId, stream)),
    /** The stream ended: settles once its page was given back, before it answered. */
    release: (sessionId: string, stream: RemoteStream) =>
      enqueue(sessionId, stream, async () => leavePages(stream, null)),
    forgetGeometry: geometry.forget,
  };
}

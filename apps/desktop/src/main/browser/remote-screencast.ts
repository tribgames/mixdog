import type { WebContents } from 'electron';

import type { DesktopRemoteBrowserFocusedField } from '../../shared/contract-browser';
import type { BrowserGuestCdp } from './cdp';
import { CDP_ANSWERED_LATE } from './host-types';
import {
  acknowledge,
  capturedWhole,
  createCapturePace,
  endPace,
  frameArrived,
  restartCapture,
} from './remote-capture-pace';
import { createFocusReader, type FocusMemory, type FocusReaderPage } from './remote-field';
import { captureInterval, reactsAtOnce, type RemoteStream, type ScreencastRun, sizeKey } from './remote-stream';

/** Guest events that change what a frame reports; each triggers an immediate check. */
const PAGE_EVENTS = [
  'did-navigate',
  'did-navigate-in-page',
  'did-frame-navigate',
  'page-title-updated',
  'did-start-loading',
  'did-stop-loading',
  'zoom-changed',
] as const;
const STREAM_JPEG_QUALITY = 50;
/** A static page may never repaint; the screencast is then started anew, which sends it as it is. */
const STREAM_FIRST_FRAME_MS = 300;

interface ScreencastTarget {
  guest: WebContents;
  port: Electron.Debugger;
  documentId: string;
  commits: number;
  size: string;
  fit: ScreencastRun['fit'];
  fitted: boolean;
  light: ScreencastRun['light'];
}

interface ScreencastHandlers {
  /** A page event that may change what a frame reports. */
  onPageEvent(): void;
  /** The screencast delivered an image of the run's page. False when it is dropped for good. */
  onImage(run: ScreencastRun, data: string, viewport: { width: number; height: number }): boolean;
  /** Where the focused field is read, and what earlier reads of the document learned. */
  focusPage: FocusReaderPage;
  focusMemory: FocusMemory;
  /** The page said which field has the focus; null: it could not be told. */
  onField(run: ScreencastRun, field: DesktopRemoteBrowserFocusedField | null): void;
}

function detachRun(cdp: Pick<BrowserGuestCdp, 'call'>, stream: Pick<RemoteStream, 'run'>, run: ScreencastRun): void {
  stream.run = null;
  if (run.firstFrameTimer) clearTimeout(run.firstFrameTimer);
  run.port.removeListener('message', run.listener);
  run.detachGuest();
  endPace(cdp, run);
}

/** A command of a run, answered whenever the page is free. It is not sent any more when its turn comes after the run's end. */
const whileCurrent = (current: () => boolean) => ({
  ...CDP_ANSWERED_LATE,
  beforeDispatch: () => {
    if (!current()) throw new Error('The remote Browser Use capture ended.');
  },
});

/** Detach the stream's run and stop its screencast; settles when the page answers. */
export async function stopRun(cdp: Pick<BrowserGuestCdp, 'call'>, stream: Pick<RemoteStream, 'run'>): Promise<void> {
  const run = stream.run;
  if (!run) return;
  detachRun(cdp, stream, run);
  // The guest may already be gone; stopping its screencast is then moot.
  if (run.guest.isDestroyed()) return;
  await cdp.call(run.guest, 'Page.stopScreencast', {}, undefined, CDP_ANSWERED_LATE).catch(() => undefined);
}

/** The run still shows the page at the size the stream asks for. */
export const picturesRun = (stream: Pick<RemoteStream, 'run' | 'options' | 'viewport'>, run: ScreencastRun): boolean =>
  stream.run === run && run.size === sizeKey(stream);

/** Whether `run` already is the screencast of this page, document, size and fit. */
export function runMatches(run: ScreencastRun | null, target: ScreencastTarget): boolean {
  return (
    !!run &&
    run.guest === target.guest &&
    run.port === target.port &&
    run.documentId === target.documentId &&
    run.commits === target.commits &&
    run.size === target.size &&
    run.fit === target.fit &&
    run.fitted === target.fitted &&
    !run.light === !target.light
  );
}

/** Begin the screencast of `target` as the stream's run. */
export async function startScreencastRun(
  cdp: Pick<BrowserGuestCdp, 'call'>,
  stream: Pick<
    RemoteStream,
    'run' | 'pending' | 'publishing' | 'lastPublishedAt' | 'video' | 'reactingUntil' | 'options'
  >,
  target: ScreencastTarget,
  handlers: ScreencastHandlers
): Promise<void> {
  const { guest, port, documentId, commits, size, fit, fitted, light } = target;
  // The bound the stream started with: renewals never restart the capture.
  const { maxWidth, maxHeight } = stream.options;
  const run: ScreencastRun = {
    guest,
    port,
    documentId,
    commits,
    size,
    fit,
    fitted,
    view: null,
    light,
    whole: capturedWhole(stream, false),
    start: () => {
      const bound =
        light && !run.whole
          ? { maxWidth: Math.min(maxWidth, light.width), maxHeight: Math.min(maxHeight, light.height) }
          : { maxWidth, maxHeight };
      return cdp.call(
        guest,
        'Page.startScreencast',
        { format: 'jpeg', quality: STREAM_JPEG_QUALITY, ...bound },
        undefined,
        whileCurrent(() => stream.run === run)
      );
    },
    pace: createCapturePace(captureInterval(stream)),
    video: false,
    seen: '',
    refreshed: false,
    readField: createFocusReader(handlers.focusPage, handlers.focusMemory, (field) => handlers.onField(run, field)),
    detachGuest: () => {
      for (const name of PAGE_EVENTS) (guest as NodeJS.EventEmitter).removeListener(name, handlers.onPageEvent);
    },
    firstFrameTimer: null,
    listener: (_event, method, params, cdpSession) => {
      if (cdpSession || method !== 'Page.screencastFrame' || stream.run !== run) return;
      const frame = Number(params.sessionId);
      const atOnce = run.video || reactsAtOnce(stream);
      if (atOnce) acknowledge(cdp, run, [frame]);
      else run.pace.unacked.push(frame);
      const metadata = (params.metadata ?? {}) as { deviceWidth?: number; deviceHeight?: number };
      const data = String(params.data ?? '');
      const viewport = { width: metadata.deviceWidth || 0, height: metadata.deviceHeight || 0 };
      const used = Boolean(data) && handlers.onImage(run, data, viewport);
      frameArrived(cdp, stream, run, used, atOnce);
    },
  };
  stream.run = run;
  port.on('message', run.listener);
  for (const name of PAGE_EVENTS) (guest as NodeJS.EventEmitter).on(name, handlers.onPageEvent);
  run.readField();
  run.firstFrameTimer = setTimeout(() => {
    run.firstFrameTimer = null;
    if (!run.view) restartCapture(cdp, run, run.whole);
  }, STREAM_FIRST_FRAME_MS);
  run.firstFrameTimer.unref?.();
  try {
    await run.start();
  } catch (error) {
    if (stream.run === run) detachRun(cdp, stream, run);
    throw error;
  }
}

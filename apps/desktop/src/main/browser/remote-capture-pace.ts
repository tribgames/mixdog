import type { BrowserGuestCdp } from './cdp';
import { CDP_ANSWERED_LATE } from './host-types';
import { captureInterval, type RemoteStream, type ScreencastRun } from './remote-stream';

type Cdp = Pick<BrowserGuestCdp, 'call'>;
type PacedStream = Pick<RemoteStream, 'run' | 'pending' | 'publishing' | 'lastPublishedAt' | 'video'>;

/** Chromium leaves at most this many frames unacknowledged and drops what the page paints meanwhile, for good. */
const UNACKED_FRAMES = 3;

/** When a run's frames are acknowledged. Each acknowledgement lets Chromium capture one more paint: the frames of a page that moves
 *  faster than pictures are published are held, and one is given back just in time for the next publish. */
export interface CapturePace {
  /** Frames not acknowledged yet, oldest first. */
  unacked: number[];
  /** None was left to give since the newest frame: the page may have painted unseen. */
  full: boolean;
  /** The page moved: Chromium now and then never sends the last paint of a movement, even with every frame acknowledged. Until a
   *  screencast started anew shows nothing new. */
  doubtful: boolean;
  /** When the screencast was started anew, until it sends a frame; and whether the newest frame is that one. */
  restartedAt: number | null;
  restarted: boolean;
  /** When the page's newest frame came. */
  frameAt: number;
  /** Between two paints that both were captured. Like `frameMs` never more than a publishing interval: a slower page has no frame held. */
  paintMs: number;
  /** When a frame was given back for one that has not come yet. */
  askedAt: number | null;
  /** From giving a frame back to the next one; null until measured. */
  frameMs: number | null;
  timer: ReturnType<typeof setTimeout> | null;
}

export const createCapturePace = (intervalMs: number): CapturePace => ({
  unacked: [],
  full: false,
  doubtful: false,
  restartedAt: null,
  restarted: false,
  frameAt: Number.NEGATIVE_INFINITY,
  paintMs: intervalMs,
  askedAt: null,
  frameMs: null,
  timer: null,
});

export function acknowledge(cdp: Cdp, run: ScreencastRun, frames: number[]): void {
  if (run.guest.isDestroyed()) return;
  for (const sessionId of frames) {
    // A failed ack only means the guest is going away.
    void cdp.call(run.guest, 'Page.screencastFrameAck', { sessionId }).catch(() => undefined);
  }
}

/** The page may have painted what no frame showed. */
const blind = (pace: CapturePace): boolean => pace.full || pace.doubtful;

function clearPaceTimer(pace: CapturePace): void {
  if (pace.timer) clearTimeout(pace.timer);
  pace.timer = null;
}

/** Whether a page is captured with every pixel: for a video, and under load only while the page stands still. */
export const capturedWhole = (stream: Pick<RemoteStream, 'video'>, moving: boolean): boolean =>
  !!stream.video && !(stream.video.light && moving);

/** Start the run's screencast anew: it sends the page as it is now. Started again without the stop, its capturer refuses a picture
 *  nothing painted for, or takes it 250 ms after an animation. */
export function restartCapture(cdp: Cdp, run: ScreencastRun, whole: boolean): void {
  const { pace } = run;
  clearPaceTimer(pace);
  acknowledge(cdp, run, pace.unacked.splice(0));
  pace.askedAt = null;
  if (run.guest.isDestroyed()) return;
  run.whole = whole;
  pace.full = false;
  pace.doubtful = false;
  pace.restartedAt = Date.now();
  run.refreshed = true;
  // Both sent at once: the answer to the stop may wait on a page a dialog holds.
  void cdp.call(run.guest, 'Page.stopScreencast', {}, undefined, CDP_ANSWERED_LATE).catch(() => undefined);
  void run.start().catch(() => undefined);
}

/** Acknowledge every held frame, the page standing still. Only a screencast started anew sends what it painted unseen. */
function releaseFrames(cdp: Cdp, stream: PacedStream, run: ScreencastRun): void {
  const { pace } = run;
  if (blind(pace)) {
    restartCapture(cdp, run, capturedWhole(stream, false));
    return;
  }
  clearPaceTimer(pace);
  acknowledge(cdp, run, pace.unacked.splice(0));
  pace.askedAt = null;
}

/** Acknowledge every held frame as the page may be about to paint. A new screencast might lose that paint: it waits until the page stands still. */
export function freeFrames(cdp: Cdp, stream: PacedStream, run: ScreencastRun): void {
  const { pace } = run;
  acknowledge(cdp, run, pace.unacked.splice(0));
  if (blind(pace)) pace.askedAt ??= Date.now();
  paceFrames(cdp, stream, run);
}

/** Decide what the held frames wait for. Called at the end of everything that may use one: a frame used or dropped, a hand-off. */
function paceFrames(cdp: Cdp, stream: PacedStream, run: ScreencastRun): void {
  const { pace } = run;
  clearPaceTimer(pace);
  if (stream.run !== run || stream.publishing) return;
  if (pace.unacked.length === 0 && !blind(pace)) return;
  const now = Date.now();
  /** Longer without a frame, and the page stands still. Only a paint surely missed is worth the haste. */
  const stillMs = pace.full && pace.frameMs !== null ? pace.frameMs + pace.paintMs : captureInterval(stream);
  const after = (ms: number, then: () => void): void => {
    if (ms <= 0) {
      then();
      return;
    }
    pace.timer = setTimeout(then, ms);
    pace.timer.unref?.();
  };
  const release = (): void => releaseFrames(cdp, stream, run);
  if (pace.askedAt !== null) after(pace.askedAt + stillMs - now, release);
  else if (blind(pace)) {
    const ms = stream.lastPublishedAt + captureInterval(stream) - stillMs - now;
    // The waiting picture is the one asked for: its hand-off comes back here.
    if (ms <= 0 && stream.pending) return;
    after(ms, () => {
      acknowledge(cdp, run, pace.unacked.splice(0, 1));
      pace.askedAt = Date.now();
      paceFrames(cdp, stream, run);
    });
  } else if (!stream.pending) after(pace.unacked.length === 1 ? 0 : stillMs, release);
}

/** Acknowledge the newest frame: what it showed goes nowhere. */
function dropNewestFrame(cdp: Cdp, stream: PacedStream, run: ScreencastRun): void {
  const { pace } = run;
  acknowledge(cdp, run, pace.unacked.splice(-1));
  if (blind(pace)) pace.askedAt = Date.now();
  paceFrames(cdp, stream, run);
}

/** The page's newest frame came, already acknowledged if `atOnce`. `used`: its picture goes to the viewers. */
export function frameArrived(cdp: Cdp, stream: PacedStream, run: ScreencastRun, used: boolean, atOnce: boolean): void {
  const { pace } = run;
  const { restartedAt } = pace;
  const askedAt = restartedAt ?? pace.askedAt;
  const now = Date.now();
  clearPaceTimer(pace);
  if (askedAt !== null) pace.frameMs = Math.min(now - askedAt, captureInterval(stream));
  // The page moved on after the restart: it had been waited for too briefly.
  else if (pace.restarted) pace.frameMs = null;
  pace.restarted = restartedAt !== null && used;
  const moving = restartedAt === null && used && now - pace.frameAt < captureInterval(stream);
  if (restartedAt !== null) pace.doubtful = used;
  else if (moving) pace.doubtful = true;
  if (used) {
    if (!pace.full && restartedAt === null) pace.paintMs = Math.min(now - pace.frameAt, captureInterval(stream));
    pace.frameAt = now;
  }
  pace.restartedAt = null;
  pace.askedAt = null;
  pace.full = pace.unacked.length >= UNACKED_FRAMES;
  if (moving && run.light && run.whole && !capturedWhole(stream, true)) restartCapture(cdp, run, false);
  else if (atOnce) freeFrames(cdp, stream, run);
  else if (!used) dropNewestFrame(cdp, stream, run);
  else paceFrames(cdp, stream, run);
}

/** The hand-off of a published frame ended, however it did. */
export function handOffEnded(cdp: Cdp, stream: PacedStream): void {
  if (stream.run) paceFrames(cdp, stream, stream.run);
}

/** The run ends: every frame it held is acknowledged. */
export function endPace(cdp: Cdp, run: ScreencastRun): void {
  clearPaceTimer(run.pace);
  acknowledge(cdp, run, run.pace.unacked.splice(0));
}

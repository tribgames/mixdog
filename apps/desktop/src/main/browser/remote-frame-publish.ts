import type { DesktopRemoteBrowserStreamFrame } from '../../shared/contract';
import { REMOTE_BROWSER_FRAME_ACK_TIMEOUT_MS } from '../remote-browser-streams';
import type { RemoteStream } from './remote-stream';

const STREAM_MAX_FPS = 12;
export const STREAM_FRAME_INTERVAL_MS = Math.ceil(1_000 / STREAM_MAX_FPS);

type PublishState = Pick<RemoteStream, 'pending' | 'publishing' | 'publishTimer' | 'lastPublishedAt'>;
type PublishFrame = (frame: DesktopRemoteBrowserStreamFrame) => Promise<void>;
/** Called once per hand-off, when it ended, however it did. */
type HandOffEnded = () => void;

/** The hand-off in flight per stream: only it may reopen the gate. */
const inFlight = new WeakMap<PublishState, object>();

function publishNow(stream: PublishState, publishFrame: PublishFrame, ended?: HandOffEnded): void {
  stream.publishTimer = null;
  const frame = stream.pending;
  if (!frame || stream.publishing) return;
  stream.pending = null;
  stream.publishing = true;
  stream.lastPublishedAt = Date.now();
  const attempt = {};
  inFlight.set(stream, attempt);
  const release = (): void => {
    if (inFlight.get(stream) !== attempt) return;
    inFlight.delete(stream);
    clearTimeout(bound);
    stream.publishing = false;
    ended?.();
    // Whatever arrived while the service was busy goes out next, newest only.
    if (stream.pending) schedulePublish(stream, publishFrame, ended);
  };
  // A hand-off the service never answers (its request lane stalled or
  // restarting) must not hold every later frame back: past the relay's own
  // frame ack window the gate reopens and the newest frame goes instead.
  const bound = setTimeout(release, REMOTE_BROWSER_FRAME_ACK_TIMEOUT_MS);
  bound.unref?.();
  // A publisher that throws instead of rejecting (a refused media send) runs on a timer here: caught, it is a dropped frame, not an uncaught exception.
  void new Promise<void>((resolve) => resolve(publishFrame(frame)))
    // A frame the service rejects is dropped; the next one supersedes it.
    .catch(() => undefined)
    .finally(release);
}

/** The newest frame replaces any waiting one; sends are capped at ~12/s. */
export function schedulePublish(stream: PublishState, publishFrame: PublishFrame, ended?: HandOffEnded): void {
  if (stream.publishTimer || stream.publishing) return;
  const wait = Math.max(0, stream.lastPublishedAt + STREAM_FRAME_INTERVAL_MS - Date.now());
  if (wait === 0) publishNow(stream, publishFrame, ended);
  else {
    stream.publishTimer = setTimeout(() => publishNow(stream, publishFrame, ended), wait);
    stream.publishTimer.unref?.();
  }
}

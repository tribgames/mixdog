import type { WebContents } from 'electron';

import { PageLeftError } from './remote-page-answers';
import { type BrowserRemoteControlHost, type RemoteStream, viewportKey } from './remote-stream';

/** Fits the page to the stream's viewport, unless it is. `answered` waits for the page while the stream shows it. */
export async function driveGuest(
  drive: BrowserRemoteControlHost['drive'],
  sessionId: string,
  stream: Pick<RemoteStream, 'viewport' | 'driven' | 'fitFailed'>,
  guest: WebContents,
  documentId: string,
  answered: (answer: Promise<void>) => Promise<void>
): Promise<void> {
  const viewport = stream.viewport;
  if (!viewport) return;
  const key = viewportKey(viewport);
  const previous = stream.driven;
  if (previous?.guest === guest && previous.documentId === documentId && previous.key === key) return;
  stream.driven = null;
  try {
    if (!drive) throw new Error('This host cannot fit a page.');
    await answered(drive.apply(sessionId, guest, viewport));
  } catch (error) {
    // Whatever the failed apply already changed (size, zoom, metrics) is
    // undone here, inside this sync, so it is gone before any later fit —
    // also when the fit changed meanwhile and this one is merely stale. A page
    // the stream left gets its own back too.
    if (drive) await answered(drive.restore(guest)).catch(() => undefined);
    if (error instanceof PageLeftError) return;
    if (stream.viewport === viewport) {
      stream.viewport = null;
      stream.fitFailed = true;
    }
    return;
  }
  // What is applied now, even if the fit changed meanwhile: the next sync, or
  // the unfit queued behind this one, works from it.
  stream.driven = { guest, documentId, key };
}

import type { WebContents } from 'electron';

import type { DesktopRemoteBrowserViewport } from '../../shared/contract';
import { type BrowserRemoteControlHost, type RemoteStream, type StreamFit, viewportKey } from './remote-stream';

type Drive = BrowserRemoteControlHost['drive'];
type FittedStream = Pick<RemoteStream, 'viewport' | 'fit' | 'fitFailed'>;
interface FittedPage {
  guest: WebContents;
  documentId: string;
  commits: number;
}

/** Also names the size the page's view has for the viewport, which changes as a window of this PC shows the page or lets it go. */
const fitKey = (drive: Drive, guest: WebContents, viewport: DesktopRemoteBrowserViewport): string =>
  `${viewportKey(viewport)}*${drive?.zoomFor(guest, viewport) ?? 1}`;

const isFitOf = (
  drive: Drive,
  fit: StreamFit | null,
  page: FittedPage,
  viewport: DesktopRemoteBrowserViewport
): fit is StreamFit =>
  !!fit &&
  fit.guest === page.guest &&
  fit.documentId === page.documentId &&
  fit.commits === page.commits &&
  fit.key === fitKey(drive, page.guest, viewport);

/** Whether this very page and document has the viewport the stream asks for, if it asks for any, and said so. */
export const fitHolds = (drive: Drive, stream: FittedStream, page: FittedPage): boolean =>
  !stream.viewport || (isFitOf(drive, stream.fit, page, stream.viewport) && stream.fit.confirmed);

/** The picture of a fitted page without the pixels it is zoomed for, those of a page as large on this PC's display, and with them; null
 *  when it is not zoomed. */
export function fittedPixels(
  guest: WebContents,
  viewport: DesktopRemoteBrowserViewport | null
): Record<'light' | 'whole', { width: number; height: number }> | null {
  const zoom = guest.getZoomFactor();
  if (!viewport || zoom <= 1) return null;
  const ratio = viewport.deviceScaleFactor / zoom;
  const at = ({ width, height }: Pick<DesktopRemoteBrowserViewport, 'width' | 'height'>) => ({
    width: Math.round(width * ratio),
    height: Math.round(height * ratio),
  });
  return {
    light: at(viewport),
    whole: at({ width: Math.ceil(viewport.width * zoom), height: Math.ceil(viewport.height * zoom) }),
  };
}

/** Give the page the stream fitted its own layout back; settles when the page answers. The one end of a fit: whatever
 *  answers it still gets change nothing. */
export async function giveBack(drive: Drive, stream: Pick<RemoteStream, 'fit'>): Promise<void> {
  const { fit } = stream;
  stream.fit = null;
  if (fit) await drive?.restore(fit.guest);
}

/** Fit the page to the viewport the stream asks for, unless it was sent just that. Settles, and never rejects, once the page
 *  answered; a fit that fails is given up, and the page keeps its own layout. */
export function fitPage(drive: Drive, sessionId: string, stream: FittedStream, page: FittedPage): Promise<void> {
  const { viewport } = stream;
  if (!viewport) return Promise.resolve();
  if (isFitOf(drive, stream.fit, page, viewport)) return stream.fit.answered;
  const { guest, documentId, commits } = page;
  const fit: StreamFit = {
    guest,
    documentId,
    commits,
    key: fitKey(drive, guest, viewport),
    confirmed: false,
    answered: Promise.resolve(),
  };
  stream.fit = fit;
  const applied = drive
    ? drive.apply(sessionId, guest, viewport)
    : Promise.reject(new Error('This host cannot fit a page.'));
  fit.answered = applied.then(
    () => {
      fit.confirmed = true;
    },
    async () => {
      if (stream.fit !== fit) return;
      if (stream.viewport === viewport) {
        stream.viewport = null;
        stream.fitFailed = true;
      }
      // What it already changed (size, zoom, metrics) is undone before anything later is sent.
      await giveBack(drive, stream).catch(() => undefined);
    }
  );
  return fit.answered;
}

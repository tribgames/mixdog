/** Display sampling is read-only. It must never enter the CDP execution fence
 * or activate a hidden page window. At most one native capture may be pending
 * per page, including after a caller stops waiting. */
import type { WebContents } from 'electron';
import { browserScreenshotBytesFitBudget } from './screenshot-policy';
import type { BrowserScreenshotCapture } from './screenshot';
import { createBrowserDisplayStream } from './display-stream';
import { encodeBrowserDisplayPng } from './display-png';
import { guestTearingDown } from './guest-teardown';
import { browserPageDrawn, browserPageDrawnWithin } from './page-hosts';

/** Within the display's limit for one capture (host-presentation), so the capture itself keeps most of that. */
const DRAWN_ASK_MS = 500;

/** A page just woken is pictured once it has drawn; until then the display is told to ask anew. */
async function capturePage(guest: WebContents): Promise<Electron.NativeImage> {
  if (!(await browserPageDrawnWithin(browserPageDrawn(guest), DRAWN_ASK_MS))) {
    throw new Error('Browser page changed during capture.');
  }
  if (guestTearingDown(guest) || guest.isCrashed()) throw new Error('browser page is unavailable');
  return guest.capturePage(undefined, { stayHidden: true });
}

export function createBrowserDisplayCapture(sharedTextures = false) {
  const pending = new WeakMap<WebContents, { documentId: string; work: Promise<BrowserScreenshotCapture> }>();
  const png = (bytes: Buffer): BrowserScreenshotCapture => {
    if (!browserScreenshotBytesFitBudget(bytes.length)) throw new Error('Browser display frame is too large.');
    return {
      data: bytes.toString('base64'),
      width: bytes.readUInt32BE(16),
      height: bytes.readUInt32BE(20),
      mimeType: 'image/png',
      fullPage: false,
    };
  };
  const encode = async (image: Electron.NativeImage) => png(await encodeBrowserDisplayPng(image));
  const stream = createBrowserDisplayStream(encode);
  /** `pixels` is the exact frame size the guest composites at (frame-pixels);
   *  a frame of any other size belongs to an older geometry. */
  return Object.assign(capture, { release: stream.release });
  function capture(
    guest: WebContents,
    documentId = '',
    pixels?: { width: number; height: number },
    signal?: AbortSignal
  ): Promise<BrowserScreenshotCapture> {
    signal?.throwIfAborted();
    const key = `${documentId}:${pixels?.width ?? ''}:${pixels?.height ?? ''}`;
    const existing = pending.get(guest);
    if (existing) {
      if (existing.documentId === key) return existing.work;
      // Wait out the old native request, but never label its pixels as the
      // document that navigated while that request was outstanding.
      return existing.work.catch(() => undefined).then(() => capture(guest, documentId, pixels, signal));
    }
    // Popups with native (non-offscreen) views do not emit paint events.
    // They retain the single-flight native path, not a silent stream fallback.
    const work =
      guest.isOffscreen?.() && !sharedTextures
        ? stream(guest, key, pixels)
        : guestTearingDown(guest)
          ? Promise.reject(new Error('browser page is unavailable'))
          : capturePage(guest).then((image) => {
              const size = image.getSize();
              if (pixels && (size.width !== pixels.width || size.height !== pixels.height)) {
                throw new Error('Browser page changed during capture.');
              }
              return encode(image);
            });
    const entry = { documentId: key, work };
    pending.set(guest, entry);
    void work
      .finally(() => {
        if (pending.get(guest) === entry) pending.delete(guest);
      })
      .catch(() => {});
    return work;
  }
}

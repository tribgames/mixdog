/** The pixels behind page identity: the site icon a page declared, read
 *  through the browser's own session (its HTTP cache first), and a small
 *  screenshot of the page itself. */
import { nativeImage, type NativeImage, type WebContents, type WebFrameMain } from 'electron';
import {
  encodeBitmapOffThread,
  encodeBufferOffThread,
  isRealNativeImage,
  looksLikeEncodedImage,
  probeImageSizeOffThread,
} from '../capture-image-worker';
import type { DesktopBrowserPageIdentity } from '../../shared/contract';
import { fetchDeclaredFavicon, looksLikeSvg, siteIconOfIco } from './favicon-fetch';
import { guestTearingDown } from './guest-teardown';
import type { BrowserPageIdentityPatch } from './page-identity';
import { browserPageDrawn, browserPageDrawnWithin, browserPageInWindow } from './page-hosts';
import { fetchPagePreviewMarkup, PREVIEW_IMAGE_MAX_BYTES } from './page-preview';

/** 2x of the 104×66 card thumbnail. */
const PAGE_THUMBNAIL_SIZE = { width: 208, height: 132 } as const;
const FAVICON_PIXELS = 32;
/** What the cards that show an icon take of it, in this app and the core. */
const DATA_FAVICON_MAX_CHARS = 16 * 1024;
const ICO_DATA_URL = 'data:image/x-icon;base64,';
const ICO_MAX_BYTES = Math.floor((DATA_FAVICON_MAX_CHARS - ICO_DATA_URL.length) / 4) * 3;
const CAPTURE_TIMEOUT_MS = 4000;
const FIELDS_TIMEOUT_MS = 1000;

/** What a document's fields hold: 2 a password, 1 other typed text, 0 neither. */
const TYPED_FIELDS = `(() => {
  const untyped = new Set(['hidden', 'checkbox', 'radio', 'submit', 'button', 'reset', 'image', 'file', 'range', 'color']);
  const roots = [document];
  let typed = 0;
  for (const root of roots) {
    for (const element of root.querySelectorAll('*')) {
      if (element.shadowRoot) roots.push(element.shadowRoot);
      if (!(element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement)) continue;
      if (element.type === 'password' && element.value) return 2;
      if (!untyped.has(element.type) && element.value !== element.defaultValue) typed = 1;
    }
  }
  return typed;
})()`;

/** An icon as it is stored, by what its bytes are, whatever they were served
 *  as: SVG markup and an ICO's bitmap as they are (`nativeImage` and the image
 *  worker read no ICO, an `<img>` does), any other picture as a 32px PNG. */
async function storableFavicon(bytes: Buffer): Promise<string | null> {
  if (!bytes.length) return null;
  const ico = siteIconOfIco(bytes, ICO_MAX_BYTES);
  if (ico && !ico.png) return `${ICO_DATA_URL}${ico.bytes.toString('base64')}`;
  const picture = ico?.bytes ?? bytes;
  if (looksLikeEncodedImage(picture)) {
    try {
      const encoded = await encodeBufferOffThread({
        bytes: picture,
        resize: { width: FAVICON_PIXELS, height: FAVICON_PIXELS, kernel: 'lanczos3' },
        format: 'png',
      });
      if (encoded) return `data:image/png;base64,${encoded.bytes.toString('base64')}`;
    } catch {
      // The worker has no sharp to load, or died: decoded here instead.
    }
  } else if (looksLikeSvg(picture.toString('utf8'))) {
    const data = `data:image/svg+xml;base64,${picture.toString('base64')}`;
    return data.length <= DATA_FAVICON_MAX_CHARS ? data : null;
  }
  const image = nativeImage.createFromBuffer(picture);
  if (image.isEmpty()) return null;
  const size = image.getSize();
  if (size.width < 1 || size.height < 1) return null;
  return image.resize({ width: FAVICON_PIXELS, height: FAVICON_PIXELS, quality: 'best' }).toDataURL();
}

/** The icon the page at `pageUrl` declared, as a data URL, or null. A remote
 *  icon is read through the page's own session, as the page would load it
 *  (see favicon-fetch). */
export async function readBrowserFavicon(
  session: Electron.Session,
  url: string,
  pageUrl: string,
  timeoutMs?: number
): Promise<string | null> {
  const data = /^data:image\/[a-z0-9.+-]+(?:;[^,;]*)*?(;base64)?,(.*)$/is.exec(url);
  if (data) {
    if (url.length > DATA_FAVICON_MAX_CHARS) return null;
    let bytes: Buffer;
    try {
      bytes = data[1] ? Buffer.from(data[2], 'base64') : Buffer.from(decodeURIComponent(data[2]), 'utf8');
    } catch {
      return null;
    }
    return storableFavicon(bytes);
  }
  const icon = await fetchDeclaredFavicon((target, init) => session.fetch(target, init), url, pageUrl, { timeoutMs });
  return icon ? storableFavicon(icon) : null;
}

/** `TYPED_FIELDS` over the page and its frames; null when one of them cannot be
 *  read, as a frame that runs no script. Read through the frames: the page's
 *  own script calls wait for a load that may never stop. */
async function typedFields(guest: WebContents): Promise<number | null> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<null>((resolve) => {
    timer = setTimeout(() => resolve(null), FIELDS_TIMEOUT_MS);
  });
  const page = guest.mainFrame;
  const read = async (frame: WebFrameMain): Promise<number | null> => {
    try {
      const found = await Promise.race([frame.executeJavaScript(TYPED_FIELDS), late]);
      if (typeof found === 'number') return found;
    } catch {
      // Told below from a frame that went away.
    }
    return frame !== page && (frame.isDestroyed() || frame.detached) ? 0 : null;
  };
  const found = await Promise.all(page.framesInSubtree.map(read)).finally(() => clearTimeout(timer));
  return found.includes(null) ? null : Math.max(...(found as number[]));
}

/** Whether anything is typed into the page; true when it cannot be told. */
export async function browserPageTyped(guest: WebContents): Promise<boolean> {
  return (await typedFields(guest)) !== 0;
}

/** Whether a password is filled in on the page, or cannot be ruled out. */
async function mayHoldPassword(guest: WebContents): Promise<boolean> {
  const fields = await typedFields(guest);
  return fields === null || fields === 2;
}

/** The top of the page at the card's aspect, as a JPEG data URL; null when the
 *  page has not painted, false when it is not to be pictured: a password is
 *  typed into it, or that cannot be ruled out. */
export async function captureBrowserPageThumbnail(guest: WebContents): Promise<string | null | false> {
  if (guestTearingDown(guest) || !browserPageInWindow(guest)) return null;
  const deadline = performance.now() + CAPTURE_TIMEOUT_MS;
  if (!(await browserPageDrawnWithin(browserPageDrawn(guest), CAPTURE_TIMEOUT_MS))) return null;
  if (guestTearingDown(guest)) return null;
  if (await mayHoldPassword(guest)) return false;
  if (guestTearingDown(guest) || !browserPageInWindow(guest)) return null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const image = await Promise.race([
    guest.capturePage(undefined, { stayHidden: true }),
    new Promise<null>((resolve) => {
      timer = setTimeout(() => resolve(null), deadline - performance.now());
    }),
  ]).finally(() => clearTimeout(timer));
  if (!image || image.isEmpty()) return null;
  return (await mayHoldPassword(guest)) ? false : cardThumbnail(image, 'top');
}

function thumbnailCropRect(width: number, height: number, anchor: 'top' | 'center') {
  const aspect = PAGE_THUMBNAIL_SIZE.width / PAGE_THUMBNAIL_SIZE.height;
  const cropHeight = Math.min(height, Math.round(width / aspect));
  const cropWidth = Math.min(width, Math.round(cropHeight * aspect));
  if (cropWidth < 1 || cropHeight < 1) return null;
  const x = anchor === 'center' ? Math.floor((width - cropWidth) / 2) : 0;
  const y = anchor === 'center' ? Math.floor((height - cropHeight) / 2) : 0;
  return { x, y, width: cropWidth, height: cropHeight };
}

/** `image` cut to the card's aspect (from its top, or around its center) and
 *  scaled to the card thumbnail, as a JPEG data URL. */
async function cardThumbnail(image: NativeImage, anchor: 'top' | 'center'): Promise<string | null> {
  const { width, height } = image.getSize();
  const crop = thumbnailCropRect(width, height, anchor);
  if (!crop) return null;
  if (typeof image.toBitmap === 'function') {
    try {
      const encoded = await encodeBitmapOffThread({
        bitmap: image.toBitmap(),
        width,
        height,
        crop,
        resize: { ...PAGE_THUMBNAIL_SIZE, kernel: 'cubic' },
        format: 'jpeg',
        quality: 72,
        transfer: isRealNativeImage(image),
      });
      return encoded ? `data:image/jpeg;base64,${encoded.bytes.toString('base64')}` : null;
    } catch {
      // The worker has no sharp to load, or died: encoded here instead.
    }
  }
  const thumbnail = image.crop(crop).resize({ ...PAGE_THUMBNAIL_SIZE, quality: 'good' });
  return `data:image/jpeg;base64,${thumbnail.toJPEG(72).toString('base64')}`;
}

async function readPreviewThumbnail(
  fetch: Parameters<typeof fetchDeclaredFavicon>[0],
  imageUrl: string,
  pageUrl: string
): Promise<string | null> {
  const bytes = await fetchDeclaredFavicon(fetch, imageUrl, pageUrl, { maxBytes: PREVIEW_IMAGE_MAX_BYTES });
  if (!bytes) return null;
  if (looksLikeEncodedImage(bytes)) {
    try {
      const size = await probeImageSizeOffThread(bytes);
      const crop = size ? thumbnailCropRect(size.width, size.height, 'center') : null;
      if (crop) {
        const encoded = await encodeBufferOffThread({
          bytes,
          crop,
          resize: { ...PAGE_THUMBNAIL_SIZE, kernel: 'cubic' },
          format: 'jpeg',
          quality: 72,
        });
        if (encoded) return `data:image/jpeg;base64,${encoded.bytes.toString('base64')}`;
      }
    } catch {
      // Fall through to nativeImage for non-sharp formats.
    }
  }
  const image = nativeImage.createFromBuffer(bytes);
  return !image.isEmpty() ? cardThumbnail(image, 'center') : null;
}

export async function readBrowserPagePreview(
  session: Electron.Session,
  url: string,
  known: DesktopBrowserPageIdentity | null
): Promise<BrowserPageIdentityPatch | null> {
  const fetch = (target: string, init: RequestInit) => session.fetch(target, init);
  const markup = await fetchPagePreviewMarkup(fetch, url);
  if (!markup) return null;
  const [thumbnail, favicon] = await Promise.all([
    markup.image ? readPreviewThumbnail(fetch, markup.image, markup.url) : null,
    markup.icon && !known?.favicon ? readBrowserFavicon(session, markup.icon, markup.url) : null,
  ]);
  const title = known?.title ? undefined : markup.title;
  if (!thumbnail && !favicon && !title) return null;
  return { ...(thumbnail ? { thumbnail } : {}), ...(favicon ? { favicon } : {}), ...(title ? { title } : {}) };
}

/** Viewport capture engines; full documents are assembled from painted tiles. */
import { nativeImage, type WebContents } from 'electron';

import {
  encodeBitmapOffThread,
  isRealNativeImage,
  looksLikeEncodedImage,
  validateEncodedImageOffThread,
} from '../capture-image-worker';
import type { BrowserCdpPort } from './cdp';
import { guestTearingDown } from './guest-teardown';
import { type EncodedBrowserScreenshot, type ScreenshotCropInput, validatedScreenshot } from './screenshot-image';
import {
  browserScreenshotBytesFitBudget,
  MAX_SCREENSHOT_BYTES,
  type BrowserScreenshotOptions,
} from './screenshot-policy';

const PNG_MAGIC = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

/** An encoded image as a screenshot, or null when there is none or it is past the byte budget. */
export function screenshotWithinBudget(
  encoded: { bytes: Buffer; width: number; height: number } | null,
  options: BrowserScreenshotOptions
): EncodedBrowserScreenshot | null {
  if (!encoded || !browserScreenshotBytesFitBudget(encoded.bytes.length)) return null;
  return {
    bytes: encoded.bytes,
    width: encoded.width,
    height: encoded.height,
    mimeType: options.format === 'png' ? 'image/png' : 'image/jpeg',
    fullPage: options.fullPage,
  };
}

export async function encodeRawBitmap(
  bitmap: Buffer,
  width: number,
  height: number,
  options: BrowserScreenshotOptions,
  signal?: AbortSignal,
  transfer = false
): Promise<EncodedBrowserScreenshot | null> {
  if (width < 1 || height < 1) return null;
  if (bitmap.length !== width * height * 4) return null;
  const encoded = await encodeBitmapOffThread({
    bitmap,
    width,
    height,
    format: options.format,
    quality: options.quality,
    maxBytes: MAX_SCREENSHOT_BYTES,
    transfer,
    signal,
  });
  return screenshotWithinBudget(encoded, options);
}

export async function encodeImage(
  image: Electron.NativeImage,
  options: BrowserScreenshotOptions,
  signal?: AbortSignal
): Promise<EncodedBrowserScreenshot | null> {
  const size = image.getSize();
  if (size.width < 1 || size.height < 1) return null;
  if (typeof image.toBitmap === 'function') {
    const bitmap = image.toBitmap();
    if (bitmap.length === size.width * size.height * 4) {
      return encodeRawBitmap(bitmap, size.width, size.height, options, signal, isRealNativeImage(image));
    }
  }
  const bytes = options.format === 'png' ? image.toPNG() : image.toJPEG(options.quality);
  return screenshotWithinBudget({ bytes, width: size.width, height: size.height }, options);
}

/** A failed rollback is terminal: a different capture engine cannot repair it. */
export class BrowserScreenshotRestoreError extends AggregateError {
  constructor(surface: 'viewport' | 'layout' | 'scroll', failures: unknown[]) {
    super(
      failures,
      `full-page screenshot ${surface} restoration failed; ` +
        failures.map((failure) => (failure instanceof Error ? failure.message : String(failure))).join('; ')
    );
    this.name = 'BrowserScreenshotRestoreError';
  }
}

export async function captureViaCdp(
  cdp: BrowserCdpPort,
  slow: { timeoutMs: number },
  guest: WebContents,
  options: BrowserScreenshotOptions,
  signal?: AbortSignal,
  retainCropSource = false
): Promise<ScreenshotCropInput | null> {
  const shot = await cdp.call<{ data?: string }>(
    guest,
    'Page.captureScreenshot',
    {
      format: options.format,
      ...(options.format === 'jpeg' ? { quality: options.quality } : {}),
    },
    signal,
    slow
  );
  if (!shot.data) return null;
  if (!browserScreenshotBytesFitBudget(Math.floor((shot.data.length * 3) / 4))) return null;
  const bytes = Buffer.from(shot.data, 'base64');
  if (looksLikeEncodedImage(bytes)) {
    const isPng = bytes.subarray(0, 8).equals(PNG_MAGIC);
    const isJpeg =
      bytes.length >= 4 &&
      bytes[0] === 255 &&
      bytes[1] === 216 &&
      bytes[bytes.length - 2] === 255 &&
      bytes[bytes.length - 1] === 217;
    if (options.format === 'png' ? !isPng : !isJpeg) return null;
    const size = await validateEncodedImageOffThread(bytes, options.format, signal);
    if (!size) return null;
    return {
      bytes,
      base64: shot.data,
      width: size.width,
      height: size.height,
      mimeType: options.format === 'png' ? 'image/png' : 'image/jpeg',
      fullPage: options.fullPage,
    };
  }
  return validatedScreenshot(shot.data, options, (decoded) => nativeImage.createFromBuffer(decoded), retainCropSource);
}

/** `capturePage` (of `area`, in the view's DIPs, or the whole viewport)
 *  bounded by a timeout and the caller's abort signal. */
export async function captureViewportImage(
  guest: WebContents,
  timeoutMs: number,
  signal?: AbortSignal,
  area?: Electron.Rectangle
): Promise<Electron.NativeImage> {
  if (guestTearingDown(guest)) throw new Error('browser page is unavailable');
  let timeout: ReturnType<typeof setTimeout> | undefined;
  let abort: (() => void) | undefined;
  const cancelled = new Promise<never>((_resolve, reject) => {
    abort = () => reject(signal?.reason || new Error('browser screenshot cancelled'));
    if (signal?.aborted) abort();
    else signal?.addEventListener('abort', abort, { once: true });
  });
  return Promise.race([
    area ? guest.capturePage(area) : guest.capturePage(),
    cancelled,
    new Promise<never>((_resolve, reject) => {
      timeout = setTimeout(() => reject(new Error('capturePage timed out')), timeoutMs);
    }),
  ]).finally(() => {
    if (timeout) clearTimeout(timeout);
    if (abort) signal?.removeEventListener('abort', abort);
  });
}

export async function captureViaNative(
  guest: WebContents,
  options: BrowserScreenshotOptions,
  timeoutMs: number,
  signal?: AbortSignal
): Promise<EncodedBrowserScreenshot | null> {
  if (options.fullPage) return null;
  signal?.throwIfAborted();
  return encodeImage(await captureViewportImage(guest, timeoutMs, signal), options, signal);
}

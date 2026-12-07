import type { NativeImage } from 'electron';
import { encodeDisplayPngOffThread, isRealNativeImage } from '../capture-image-worker';
import { browserScreenshotBytesFitBudget } from './screenshot-policy';

/** Electron's desktop bitmap is premultiplied BGRA, normalised to sRGB since
 * Electron 43 whatever the source's colour profile; the PNG is tagged sRGB to
 * match. Keep every pixel, alpha and HiDPI representation, running both pixel
 * unpremultiplication and zlib compression off the main thread. */
export async function encodeBrowserDisplayPng(image: NativeImage): Promise<Buffer> {
  const scaleFactor = Math.max(1, ...image.getScaleFactors());
  const { width, height } = image.getSize(scaleFactor);
  if (!width || !height) throw new Error('Browser display frame is not ready.');
  const stride = width * 4;
  const length = (stride + 1) * height;
  if (!browserScreenshotBytesFitBudget(length)) throw new Error('Browser display frame is too large.');
  const bitmap = image.toBitmap({ scaleFactor });
  if (bitmap.length !== stride * height) throw new Error('Browser display bitmap dimensions changed.');
  return encodeDisplayPngOffThread(bitmap, width, height, { transfer: isRealNativeImage(image) });
}

/** Fitting a capture to the budget the core asked for and encoding it. Pure: the image is any object shaped like Electron's
 *  NativeImage, so nothing here loads Electron. */
import { computerCaptureSize } from '../../../shared/core-src/runtime/computer-bridge/capture-size.mjs';
import { encodeBitmapOffThread, isRealNativeImage, type ImageRect } from '../../capture-image-worker';

export interface Size {
  width: number;
  height: number;
}

export interface PixelImage {
  getSize(): Size;
  isEmpty(): boolean;
  resize(options: { width: number; height: number; quality?: 'good' | 'better' | 'best' }): PixelImage;
  crop(rect: { x: number; y: number; width: number; height: number }): PixelImage;
  toJPEG(quality: number): Buffer;
  toPNG(): Buffer;
  toBitmap?(): Buffer;
}

export type PixelFormat = 'jpeg' | 'png';

const DEFERRED_PLAN = Symbol('deferredPixelPlan');

interface DeferredPixelPlan {
  source: PixelImage;
  crop?: ImageRect;
  resize?: Size;
}

interface DeferredPixelImage extends PixelImage {
  [DEFERRED_PLAN]?: DeferredPixelPlan;
}

/** The size a `width` x `height` capture is delivered at: the encoder budget of `computerCaptureSize` for `maxWidth`, then
 *  scaled down further, keeping the shape, when `maxHeight` is smaller than the result. */
export function fitSize(size: Size, maxWidth: number, maxHeight?: number): Size {
  const fitted = computerCaptureSize(size.width, size.height, maxWidth) as Size;
  if (maxHeight === undefined || fitted.height <= maxHeight) return fitted;
  const scale = maxHeight / fitted.height;
  return {
    width: Math.max(1, Math.floor(fitted.width * scale)),
    height: Math.max(1, maxHeight),
  };
}

function makeDeferredImage(plan: DeferredPixelPlan, outSize: Size): PixelImage {
  const materialize = (): PixelImage => {
    let img = plan.crop ? plan.source.crop(plan.crop) : plan.source;
    if (plan.resize) {
      const cur = img.getSize();
      if (cur.width !== plan.resize.width || cur.height !== plan.resize.height) {
        img = img.resize({ ...plan.resize, quality: 'best' });
      }
    }
    return img;
  };
  const wrapper: DeferredPixelImage = {
    [DEFERRED_PLAN]: plan,
    getSize: () => outSize,
    isEmpty: () => outSize.width < 1 || outSize.height < 1 || plan.source.isEmpty(),
    crop(rect) {
      if (plan.resize) return materialize().crop(rect);
      const base = plan.crop;
      const merged: ImageRect = base
        ? { x: base.x + rect.x, y: base.y + rect.y, width: rect.width, height: rect.height }
        : rect;
      return makeDeferredImage({ source: plan.source, crop: merged }, { width: merged.width, height: merged.height });
    },
    resize(options) {
      return makeDeferredImage(
        { source: plan.source, crop: plan.crop, resize: { width: options.width, height: options.height } },
        { width: options.width, height: options.height }
      );
    },
    toBitmap: () => {
      const materialized = materialize();
      if (typeof materialized.toBitmap !== 'function') {
        throw new Error('Deferred pixel image source does not support toBitmap()');
      }
      return materialized.toBitmap();
    },
    toJPEG: (quality) => materialize().toJPEG(quality),
    toPNG: () => materialize().toPNG(),
  };
  return wrapper;
}

/** Defers crop for bitmap-backed images so crop + resize + encode execute together off the main thread. */
export function cropImage(image: PixelImage, rect: ImageRect): PixelImage {
  if (typeof image.toBitmap === 'function') {
    const existing = (image as DeferredPixelImage)[DEFERRED_PLAN];
    if (existing) return image.crop(rect);
    return makeDeferredImage({ source: image, crop: rect }, { width: rect.width, height: rect.height });
  }
  return image.crop(rect);
}

export function fitImage(image: PixelImage, maxWidth: number, maxHeight?: number): PixelImage {
  const size = image.getSize();
  const fitted = fitSize(size, maxWidth, maxHeight);
  if (size.width === fitted.width && size.height === fitted.height) return image;
  if (typeof image.toBitmap === 'function') {
    const existing = (image as DeferredPixelImage)[DEFERRED_PLAN];
    if (existing) {
      return makeDeferredImage({ source: existing.source, crop: existing.crop, resize: fitted }, fitted);
    }
    return makeDeferredImage({ source: image, resize: fitted }, fitted);
  }
  return image.resize({ ...fitted, quality: 'best' });
}

export interface EncodedImage {
  bytes: Uint8Array;
  mimeType: 'image/jpeg' | 'image/png';
}

/** The image as the format's bytes; `quality` (1..100) applies to JPEG only. */
export function encodeImage(image: PixelImage, format: PixelFormat, quality: number): EncodedImage {
  const bytes = format === 'png' ? image.toPNG() : image.toJPEG(quality);
  if (bytes.byteLength === 0) throw new Error('empty_frame: the capture encoded to no bytes');
  return { bytes, mimeType: format === 'png' ? 'image/png' : 'image/jpeg' };
}

/** Off-main-thread crop, resize, and encode for bitmap-backed images; falls back to `encodeImage` for test doubles without `toBitmap`. */
export async function encodeImageAsync(
  image: PixelImage,
  format: PixelFormat,
  quality: number,
  signal?: AbortSignal
): Promise<EncodedImage> {
  signal?.throwIfAborted();
  const plan = (image as DeferredPixelImage)[DEFERRED_PLAN];
  const source = plan?.source ?? image;
  if (typeof source.toBitmap === 'function') {
    const sourceSize = source.getSize();
    if (sourceSize.width > 0 && sourceSize.height > 0 && !source.isEmpty()) {
      const bitmap = source.toBitmap();
      if (bitmap.length === sourceSize.width * sourceSize.height * 4) {
        const cropW = plan?.crop?.width ?? sourceSize.width;
        const cropH = plan?.crop?.height ?? sourceSize.height;
        const resize =
          plan?.resize && (plan.resize.width !== cropW || plan.resize.height !== cropH)
            ? { width: plan.resize.width, height: plan.resize.height, kernel: 'lanczos3' as const }
            : undefined;
        const encoded = await encodeBitmapOffThread({
          bitmap,
          width: sourceSize.width,
          height: sourceSize.height,
          ...(plan?.crop ? { crop: plan.crop } : {}),
          ...(resize ? { resize } : {}),
          format,
          quality,
          transfer: isRealNativeImage(source),
          signal,
        });
        if (!encoded || encoded.bytes.byteLength === 0) {
          throw new Error('empty_frame: the capture encoded to no bytes');
        }
        return { bytes: encoded.bytes, mimeType: format === 'png' ? 'image/png' : 'image/jpeg' };
      }
    }
  }
  return encodeImage(image, format, quality);
}

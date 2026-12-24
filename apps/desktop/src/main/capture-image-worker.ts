import { createRequire } from 'node:module';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { Worker } from 'node:worker_threads';
import type { NativeImage } from 'electron';

export interface ImageRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ImageSize {
  width: number;
  height: number;
}

type ImageResizeKernel = 'lanczos3' | 'cubic';

interface ImageResizeSpec {
  width: number;
  height: number;
  kernel?: ImageResizeKernel;
}

interface EncodedBufferResult {
  bytes: Buffer;
  width: number;
  height: number;
}

interface DecodedBitmapResult {
  bitmap: Buffer;
  width: number;
  height: number;
}

const PNG_MAGIC = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

/** True when `bytes` starts with a PNG, JPEG, or WebP container header that sharp can decode. */
export function looksLikeEncodedImage(bytes: Uint8Array): boolean {
  if (bytes.byteLength >= 24 && PNG_MAGIC.equals(bytes.subarray(0, 8))) return true;
  if (
    bytes.byteLength >= 16 &&
    bytes[0] === 0xff &&
    bytes[1] === 0xd8 &&
    bytes[2] === 0xff &&
    bytes[bytes.byteLength - 2] === 0xff &&
    bytes[bytes.byteLength - 1] === 0xd9
  ) {
    return true;
  }
  if (
    bytes.byteLength >= 16 &&
    bytes[0] === 0x52 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x46 &&
    bytes[8] === 0x57 &&
    bytes[9] === 0x45 &&
    bytes[10] === 0x42 &&
    bytes[11] === 0x50
  ) {
    return true;
  }
  return false;
}

/** True for real Electron NativeImage instances (whose `toBitmap()` returns a fresh, owned buffer safe to transfer). */
export function isRealNativeImage(image: unknown): boolean {
  if (!image || typeof image !== 'object') return false;
  const proto = Object.getPrototypeOf(image);
  return proto !== null && proto !== Object.prototype;
}

/** Lightweight NativeImage-compatible view over an off-thread decoded BGRA bitmap. */
interface DecodedBitmapImage extends NativeImage {
  readonly __decodedBitmap: true;
  readonly __encodedPng?: Buffer;
}

export function isDecodedBitmapImage(image: unknown): image is DecodedBitmapImage {
  return Boolean(image && typeof image === 'object' && (image as { __decodedBitmap?: unknown }).__decodedBitmap);
}

export function createBitmapNativeImage(input: {
  bitmap: Buffer;
  width: number;
  height: number;
  encodedPng?: Buffer;
}): DecodedBitmapImage {
  const { bitmap, width, height, encodedPng } = input;
  const image = {
    __decodedBitmap: true as const,
    ...(encodedPng ? { __encodedPng: encodedPng } : {}),
    getSize: () => ({ width, height }),
    getScaleFactors: () => [1],
    isEmpty: () => width < 1 || height < 1 || bitmap.byteLength < width * height * 4,
    toBitmap: () => bitmap,
    crop(rect: ImageRect) {
      if (width < 1 || height < 1) return createBitmapNativeImage({ bitmap: Buffer.alloc(0), width: 0, height: 0 });
      const rx = Number.isFinite(rect.x) ? Math.trunc(rect.x) : 0;
      const ry = Number.isFinite(rect.y) ? Math.trunc(rect.y) : 0;
      const rw = Number.isFinite(rect.width) ? Math.trunc(rect.width) : 0;
      const rh = Number.isFinite(rect.height) ? Math.trunc(rect.height) : 0;
      const cx = Math.max(0, Math.min(width, rx));
      const cy = Math.max(0, Math.min(height, ry));
      const cw = Math.max(0, Math.min(width - cx, rw));
      const ch = Math.max(0, Math.min(height - cy, rh));
      if (cw < 1 || ch < 1) return createBitmapNativeImage({ bitmap: Buffer.alloc(0), width: 0, height: 0 });
      const cropped = Buffer.allocUnsafe(cw * ch * 4);
      const srcStride = width * 4;
      const dstStride = cw * 4;
      for (let row = 0; row < ch; row++) {
        const start = (cy + row) * srcStride + cx * 4;
        bitmap.copy(cropped, row * dstStride, start, start + dstStride);
      }
      return createBitmapNativeImage({ bitmap: cropped, width: cw, height: ch });
    },
    resize(options: { width?: number; height?: number }) {
      if (width < 1 || height < 1) return createBitmapNativeImage({ bitmap: Buffer.alloc(0), width: 0, height: 0 });
      const rawW = options.width !== undefined ? Math.round(Number(options.width)) : undefined;
      const rawH = options.height !== undefined ? Math.round(Number(options.height)) : undefined;
      const targetW = rawW ?? Math.max(1, Math.round((width * (rawH ?? height)) / height));
      const targetH = rawH ?? Math.max(1, Math.round((height * targetW) / width));
      if (!Number.isFinite(targetW) || !Number.isFinite(targetH) || targetW < 1 || targetH < 1) {
        return createBitmapNativeImage({ bitmap: Buffer.alloc(0), width: 0, height: 0 });
      }
      if (targetW === width && targetH === height) return image;
      const out = Buffer.allocUnsafe(targetW * targetH * 4);
      for (let y = 0; y < targetH; y++) {
        const sy = Math.min(height - 1, Math.floor((y * height) / targetH));
        for (let x = 0; x < targetW; x++) {
          const sx = Math.min(width - 1, Math.floor((x * width) / targetW));
          const srcOff = (sy * width + sx) * 4;
          const dstOff = (y * targetW + x) * 4;
          out[dstOff] = bitmap[srcOff];
          out[dstOff + 1] = bitmap[srcOff + 1];
          out[dstOff + 2] = bitmap[srcOff + 2];
          out[dstOff + 3] = bitmap[srcOff + 3];
        }
      }
      return createBitmapNativeImage({ bitmap: out, width: targetW, height: targetH });
    },
    toPNG: () => {
      throw new Error('DecodedBitmapImage must be encoded off the main thread');
    },
    toJPEG: () => {
      throw new Error('DecodedBitmapImage must be encoded off the main thread');
    },
  };
  return image as unknown as DecodedBitmapImage;
}

const WORKER_SCRIPT = `'use strict';
const { parentPort, workerData } = require('node:worker_threads');
const { registerHooks } = require('node:module');
const { promisify } = require('node:util');
const { crc32, deflate } = require('node:zlib');

const compress = promisify(deflate);
const PNG_SIGNATURE = Buffer.from('89504e470d0a1a0a', 'hex');

// Electron's Linux binary links system GLib, which breaks sharp's native addon;
// match src/runtime/shared/sharp-electron-linux.mjs before sharp is imported.
if (process.versions.electron && process.platform === 'linux' && typeof registerHooks === 'function') {
  const NATIVE_SHARP = /^@img\\/sharp-linux(?:musl)?-[^/]+\\/sharp\\.node$/;
  registerHooks({
    resolve(specifier, context, nextResolve) {
      return nextResolve(NATIVE_SHARP.test(specifier) ? '@img/sharp-wasm32/sharp.node' : specifier, context);
    },
  });
}

let sharpPromise;
function loadSharp() {
  if (!sharpPromise) {
    sharpPromise = (async () => {
      const target = workerData.sharpEntryUrl;
      const mod = await import(target);
      const sharp = mod.default || mod;
      if (typeof sharp.cache === 'function') sharp.cache(false);
      return sharp;
    })().catch((err) => {
      sharpPromise = undefined;
      throw err;
    });
  }
  return sharpPromise;
}

function asUint8Array(buf) {
  if (buf instanceof ArrayBuffer) return new Uint8Array(buf);
  if (ArrayBuffer.isView(buf)) return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
  return new Uint8Array(buf);
}

function copyToTransferableArrayBuffer(buf) {
  return buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength);
}

const SHARP_MAX_DIMENSION = 100_000_000;

function finiteTrunc(value) {
  const n = Number(value);
  return Number.isFinite(n) ? Math.trunc(n) : 0;
}

// Callers and core option normalisers accept JPEG quality 0..100 (matching Electron);
// sharp requires an integer in 1..100, so map at the encoder boundary.
function normalizeJpegQuality(quality) {
  if (quality === undefined || quality === null) return 75;
  const n = Number(quality);
  if (!Number.isFinite(n)) return 75;
  return Math.max(1, Math.min(100, Math.round(n)));
}

function normalizePngCompressionLevel(level) {
  if (level === undefined || level === null) return 6;
  const n = Number(level);
  if (!Number.isFinite(n)) return 6;
  return Math.max(0, Math.min(9, Math.round(n)));
}

function normalizeResize(resize) {
  if (!resize) return null;
  const width = Number.isFinite(resize.width) ? Math.round(resize.width) : 0;
  const height = Number.isFinite(resize.height) ? Math.round(resize.height) : 0;
  if (width < 1 || height < 1 || width > SHARP_MAX_DIMENSION || height > SHARP_MAX_DIMENSION) {
    return { empty: true, width: 0, height: 0, kernel: 'lanczos3' };
  }
  return {
    empty: false,
    width,
    height,
    kernel: resize.kernel === 'cubic' ? 'cubic' : 'lanczos3',
  };
}

function exceedsMaxBytes(byteLength, maxBytes) {
  return typeof maxBytes === 'number' && !Number.isNaN(maxBytes) && byteLength > maxBytes;
}

function pngChunk(type, data) {
  const result = Buffer.allocUnsafe(data.length + 12);
  result.writeUInt32BE(data.length, 0);
  result.write(type, 4, 4, 'ascii');
  data.copy(result, 8);
  result.writeUInt32BE(crc32(result.subarray(4, -4)), result.length - 4);
  return result;
}

async function handleDisplayPng(msg) {
  const width = finiteTrunc(msg.width);
  const height = finiteTrunc(msg.height);
  const bitmap = asUint8Array(msg.bitmap);
  if (width < 1 || height < 1 || bitmap.byteLength < width * height * 4) {
    const empty = new ArrayBuffer(0);
    return { result: { bytes: empty, width: 0, height: 0 }, transfer: [empty] };
  }
  const stride = width * 4;
  const rows = Buffer.allocUnsafe((stride + 1) * height);
  for (let y = 0; y < height; y++) {
    const row = y * (stride + 1);
    rows[row] = 0;
    const srcRow = y * stride;
    for (let x = 0; x < stride; x += 4) {
      const source = srcRow + x;
      const target = row + 1 + x;
      const alpha = bitmap[source + 3];
      if (alpha === 255) {
        rows[target] = bitmap[source + 2];
        rows[target + 1] = bitmap[source + 1];
        rows[target + 2] = bitmap[source];
      } else {
        const factor = alpha ? 255 / alpha : 0;
        rows[target] = Math.min(255, Math.round(bitmap[source + 2] * factor));
        rows[target + 1] = Math.min(255, Math.round(bitmap[source + 1] * factor));
        rows[target + 2] = Math.min(255, Math.round(bitmap[source] * factor));
      }
      rows[target + 3] = alpha;
    }
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8;
  header[9] = 6;
  const pixels = await compress(rows, { level: 1 });
  const parts = [
    PNG_SIGNATURE,
    pngChunk('IHDR', header),
    pngChunk('sRGB', Buffer.from([0])),
    pngChunk('IDAT', pixels),
    pngChunk('IEND', Buffer.alloc(0)),
  ];
  let total = 0;
  for (const part of parts) total += part.length;
  const ab = new ArrayBuffer(total);
  const out = Buffer.from(ab);
  let offset = 0;
  for (const part of parts) {
    part.copy(out, offset);
    offset += part.length;
  }
  return { result: { bytes: ab, width, height }, transfer: [ab] };
}

function isCropOpaque(bitmap, srcWidth, x0, y0, w, h) {
  const srcStride = srcWidth * 4;
  for (let y = 0; y < h; y++) {
    let off = (y0 + y) * srcStride + x0 * 4 + 3;
    const end = off + w * 4;
    for (; off < end; off += 4) {
      if (bitmap[off] !== 255) return false;
    }
  }
  return true;
}

// Emits 3-channel RGB when every pixel in the crop is opaque (matching Chromium/Skia PNG colorType 2),
// avoiding a redundant alpha channel that inflates PNG output by ~12%.
function unpremultiplyBgraToPixels(bitmap, srcWidth, srcHeight, crop) {
  const sw = finiteTrunc(srcWidth);
  const sh = finiteTrunc(srcHeight);
  if (sw < 1 || sh < 1 || sw > SHARP_MAX_DIMENSION || sh > SHARP_MAX_DIMENSION || bitmap.byteLength < sw * sh * 4) {
    return { pixels: Buffer.alloc(0), channels: 3, width: 0, height: 0 };
  }
  const x0 = crop ? Math.max(0, Math.min(sw, finiteTrunc(crop.x))) : 0;
  const y0 = crop ? Math.max(0, Math.min(sh, finiteTrunc(crop.y))) : 0;
  const w = crop ? Math.max(0, Math.min(sw - x0, finiteTrunc(crop.width))) : sw;
  const h = crop ? Math.max(0, Math.min(sh - y0, finiteTrunc(crop.height))) : sh;
  if (w < 1 || h < 1) return { pixels: Buffer.alloc(0), channels: 3, width: 0, height: 0 };
  const srcStride = sw * 4;
  if (isCropOpaque(bitmap, sw, x0, y0, w, h)) {
    const rgb = Buffer.allocUnsafe(w * h * 3);
    const dstStride = w * 3;
    for (let y = 0; y < h; y++) {
      let s = (y0 + y) * srcStride + x0 * 4;
      let d = y * dstStride;
      const end = d + dstStride;
      for (; d < end; s += 4, d += 3) {
        rgb[d] = bitmap[s + 2];
        rgb[d + 1] = bitmap[s + 1];
        rgb[d + 2] = bitmap[s];
      }
    }
    return { pixels: rgb, channels: 3, width: w, height: h };
  }
  const rgba = Buffer.allocUnsafe(w * h * 4);
  const dstStride = w * 4;
  for (let y = 0; y < h; y++) {
    const srcRow = (y0 + y) * srcStride + x0 * 4;
    const dstRow = y * dstStride;
    for (let x = 0; x < dstStride; x += 4) {
      const s = srcRow + x;
      const d = dstRow + x;
      const alpha = bitmap[s + 3];
      if (alpha === 255) {
        rgba[d] = bitmap[s + 2];
        rgba[d + 1] = bitmap[s + 1];
        rgba[d + 2] = bitmap[s];
      } else {
        const factor = alpha ? 255 / alpha : 0;
        rgba[d] = Math.min(255, Math.round(bitmap[s + 2] * factor));
        rgba[d + 1] = Math.min(255, Math.round(bitmap[s + 1] * factor));
        rgba[d + 2] = Math.min(255, Math.round(bitmap[s] * factor));
      }
      rgba[d + 3] = alpha;
    }
  }
  return { pixels: rgba, channels: 4, width: w, height: h };
}

function stripOpaqueRgba(rgba) {
  for (let i = 3; i < rgba.length; i += 4) {
    if (rgba[i] !== 255) return null;
  }
  const rgb = Buffer.allocUnsafe((rgba.length >>> 2) * 3);
  for (let s = 0, d = 0; s < rgba.length; s += 4, d += 3) {
    rgb[d] = rgba[s];
    rgb[d + 1] = rgba[s + 1];
    rgb[d + 2] = rgba[s + 2];
  }
  return rgb;
}

function premultiplyRgbaToBgra(rgba) {
  const ab = new ArrayBuffer(rgba.length);
  const bgra = Buffer.from(ab);
  for (let i = 0; i < rgba.length; i += 4) {
    const alpha = rgba[i + 3];
    if (alpha === 255) {
      bgra[i] = rgba[i + 2];
      bgra[i + 1] = rgba[i + 1];
      bgra[i + 2] = rgba[i];
    } else if (alpha === 0) {
      bgra[i] = 0;
      bgra[i + 1] = 0;
      bgra[i + 2] = 0;
    } else {
      const factor = alpha / 255;
      bgra[i] = Math.round(rgba[i + 2] * factor);
      bgra[i + 1] = Math.round(rgba[i + 1] * factor);
      bgra[i + 2] = Math.round(rgba[i] * factor);
    }
    bgra[i + 3] = alpha;
  }
  return ab;
}

async function encodeSharpPipeline(pipe, outWidth, outHeight, msg) {
  const resize = normalizeResize(msg.resize);
  if (resize?.empty) {
    return { result: { empty: true, width: 0, height: 0 }, transfer: [] };
  }
  if (resize && (resize.width !== outWidth || resize.height !== outHeight)) {
    pipe = pipe.resize({
      width: resize.width,
      height: resize.height,
      fit: 'fill',
      kernel: resize.kernel,
    });
    outWidth = resize.width;
    outHeight = resize.height;
  }
  const encoded =
    msg.format === 'png'
      ? await pipe
          .png({
            compressionLevel: normalizePngCompressionLevel(msg.pngCompressionLevel),
            adaptiveFiltering: msg.pngAdaptiveFiltering === undefined ? true : Boolean(msg.pngAdaptiveFiltering),
          })
          .toBuffer()
      : await pipe.jpeg({ quality: normalizeJpegQuality(msg.quality) }).toBuffer();
  if (exceedsMaxBytes(encoded.byteLength, msg.maxBytes)) {
    return { result: { tooLarge: true, width: outWidth, height: outHeight }, transfer: [] };
  }
  // sharp().toBuffer() returns an N-API external Buffer whose backing ArrayBuffer is not transferable.
  const ab = copyToTransferableArrayBuffer(encoded);
  return { result: { bytes: ab, width: outWidth, height: outHeight }, transfer: [ab] };
}

async function handleEncodeBitmap(msg) {
  const sharp = await loadSharp();
  const bitmap = asUint8Array(msg.bitmap);
  const { pixels, channels, width, height } = unpremultiplyBgraToPixels(bitmap, msg.width, msg.height, msg.crop);
  if (width < 1 || height < 1) {
    return { result: { empty: true, width: 0, height: 0 }, transfer: [] };
  }
  const pipe = sharp(pixels, { raw: { width, height, channels }, limitInputPixels: false });
  return encodeSharpPipeline(pipe, width, height, msg);
}

async function handleResizeBitmap(msg) {
  const sharp = await loadSharp();
  const bitmap = asUint8Array(msg.bitmap);
  const { pixels, channels, width, height } = unpremultiplyBgraToPixels(bitmap, msg.width, msg.height, msg.crop);
  const resize = normalizeResize(msg.resize);
  if (width < 1 || height < 1 || resize?.empty) {
    const empty = new ArrayBuffer(0);
    return { result: { bitmap: empty, width: 0, height: 0 }, transfer: [empty] };
  }
  let pipe = sharp(pixels, { raw: { width, height, channels }, limitInputPixels: false });
  let outW = width;
  let outH = height;
  if (resize && (resize.width !== width || resize.height !== height)) {
    pipe = pipe.resize({
      width: resize.width,
      height: resize.height,
      fit: 'fill',
      kernel: resize.kernel,
    });
    outW = resize.width;
    outH = resize.height;
  }
  const raw = await pipe.ensureAlpha().raw().toBuffer();
  const ab = premultiplyRgbaToBgra(raw);
  return { result: { bitmap: ab, width: outW, height: outH }, transfer: [ab] };
}

async function handleEncodeBuffer(msg) {
  const sharp = await loadSharp();
  const input = Buffer.from(asUint8Array(msg.bytes));
  if (input.byteLength === 0) {
    return { result: { empty: true, width: 0, height: 0 }, transfer: [] };
  }
  const resize = normalizeResize(msg.resize);
  if (resize?.empty) {
    return { result: { empty: true, width: 0, height: 0 }, transfer: [] };
  }
  const meta = await sharp(input, { limitInputPixels: false }).metadata();
  const srcWidth = meta.width || 0;
  const srcHeight = meta.height || 0;
  if (srcWidth < 1 || srcHeight < 1 || srcWidth > SHARP_MAX_DIMENSION || srcHeight > SHARP_MAX_DIMENSION) {
    return { result: { empty: true, width: 0, height: 0 }, transfer: [] };
  }
  let pipe = sharp(input, { limitInputPixels: false });
  let outWidth = srcWidth;
  let outHeight = srcHeight;
  if (msg.crop) {
    const left = Math.max(0, Math.min(srcWidth, finiteTrunc(msg.crop.x)));
    const top = Math.max(0, Math.min(srcHeight, finiteTrunc(msg.crop.y)));
    const width = Math.max(0, Math.min(srcWidth - left, finiteTrunc(msg.crop.width)));
    const height = Math.max(0, Math.min(srcHeight - top, finiteTrunc(msg.crop.height)));
    if (width < 1 || height < 1) {
      return { result: { empty: true, width: 0, height: 0 }, transfer: [] };
    }
    if (left !== 0 || top !== 0 || width !== srcWidth || height !== srcHeight) {
      pipe = pipe.extract({ left, top, width, height });
    }
    outWidth = width;
    outHeight = height;
  }
  if (msg.format === 'png' && meta.hasAlpha) {
    if (resize && (resize.width !== outWidth || resize.height !== outHeight)) {
      pipe = pipe.resize({
        width: resize.width,
        height: resize.height,
        fit: 'fill',
        kernel: resize.kernel,
      });
      outWidth = resize.width;
      outHeight = resize.height;
    }
    const { data, info } = await pipe.raw().toBuffer({ resolveWithObject: true });
    const rgb = info.channels === 4 ? stripOpaqueRgba(data) : null;
    const rawPipe = sharp(rgb ?? data, {
      raw: { width: info.width, height: info.height, channels: rgb ? 3 : info.channels },
      limitInputPixels: false,
    });
    return encodeSharpPipeline(rawPipe, info.width, info.height, { ...msg, resize: undefined });
  }
  return encodeSharpPipeline(pipe, outWidth, outHeight, msg);
}

async function handleValidateBuffer(msg) {
  const sharp = await loadSharp();
  const input = Buffer.from(asUint8Array(msg.bytes));
  if (input.byteLength === 0) return { result: { valid: false }, transfer: [] };
  try {
    const { info } = await sharp(input, { limitInputPixels: false })
      .raw()
      .toBuffer({ resolveWithObject: true });
    if (msg.format === 'png' && info.channels < 1) return { result: { valid: false }, transfer: [] };
    if (!Number.isSafeInteger(info.width) || !Number.isSafeInteger(info.height) || info.width < 1 || info.height < 1) {
      return { result: { valid: false }, transfer: [] };
    }
    return { result: { valid: true, width: info.width, height: info.height }, transfer: [] };
  } catch {
    return { result: { valid: false }, transfer: [] };
  }
}

async function handleDecodeBuffer(msg) {
  const sharp = await loadSharp();
  const input = Buffer.from(asUint8Array(msg.bytes));
  const resize = normalizeResize(msg.resize);
  if (input.byteLength === 0 || resize?.empty) {
    const empty = new ArrayBuffer(0);
    return { result: { bitmap: empty, width: 0, height: 0 }, transfer: [empty] };
  }
  try {
    let pipe = sharp(input, { limitInputPixels: false }).ensureAlpha();
    if (resize) {
      const meta = await sharp(input, { limitInputPixels: false }).metadata();
      if (!meta.width || !meta.height) {
        const empty = new ArrayBuffer(0);
        return { result: { bitmap: empty, width: 0, height: 0 }, transfer: [empty] };
      }
      if (meta.width !== resize.width || meta.height !== resize.height) {
        pipe = pipe.resize({
          width: resize.width,
          height: resize.height,
          fit: 'fill',
          kernel: resize.kernel,
        });
      }
    }
    const { data, info } = await pipe.raw().toBuffer({ resolveWithObject: true });
    const ab = premultiplyRgbaToBgra(data);
    return { result: { bitmap: ab, width: info.width, height: info.height }, transfer: [ab] };
  } catch {
    const empty = new ArrayBuffer(0);
    return { result: { bitmap: empty, width: 0, height: 0 }, transfer: [empty] };
  }
}

async function handleProbeBuffer(msg) {
  const sharp = await loadSharp();
  const input = Buffer.from(asUint8Array(msg.bytes));
  try {
    const meta = await sharp(input, { limitInputPixels: false }).metadata();
    if (!Number.isSafeInteger(meta.width) || !Number.isSafeInteger(meta.height) || meta.width < 1 || meta.height < 1) {
      return { result: { valid: false }, transfer: [] };
    }
    return { result: { valid: true, width: meta.width, height: meta.height }, transfer: [] };
  } catch {
    return { result: { valid: false }, transfer: [] };
  }
}

parentPort.on('message', async (msg) => {
  try {
    let out;
    if (msg.op === 'display-png') out = await handleDisplayPng(msg);
    else if (msg.op === 'encode-bitmap') out = await handleEncodeBitmap(msg);
    else if (msg.op === 'resize-bitmap') out = await handleResizeBitmap(msg);
    else if (msg.op === 'encode-buffer') out = await handleEncodeBuffer(msg);
    else if (msg.op === 'validate-buffer') out = await handleValidateBuffer(msg);
    else if (msg.op === 'probe-buffer') out = await handleProbeBuffer(msg);
    else if (msg.op === 'decode-buffer') out = await handleDecodeBuffer(msg);
    else throw new Error('Unknown capture image worker op: ' + String(msg.op));
    parentPort.postMessage({ id: msg.id, ok: true, ...out.result }, out.transfer);
  } catch (error) {
    parentPort.postMessage({
      id: msg.id,
      ok: false,
      error: error instanceof Error ? error.message : String(error),
    });
  }
});
`;

function resolveSharpEntryUrl(): string {
  if (process.versions.electron && !process.defaultApp && process.resourcesPath) {
    try {
      const unpackedDir = join(process.resourcesPath, 'runtime.asar.unpacked', 'node_modules');
      const req = createRequire(join(unpackedDir, '_resolve.cjs'));
      return pathToFileURL(req.resolve('sharp')).href;
    } catch {
      // Fall through to standard module resolution (e.g. dev or unpackaged test Electron).
    }
  }
  const req = createRequire(import.meta.url);
  return pathToFileURL(req.resolve('sharp')).href;
}

/** On Windows libvips leaves its TLS slots behind each time it unloads, and a process that has none left aborts (#699):
 *  the worker that loaded it stays. */
const DEFAULT_WORKER_IDLE_MS = process.platform === 'win32' ? Number.POSITIVE_INFINITY : 60_000;

export interface CaptureImageWorkerLike {
  readonly threadId: number;
  on(
    event: 'message',
    listener: (msg: { id: number; ok: boolean; error?: string } & Record<string, unknown>) => void
  ): unknown;
  on(event: 'error', listener: (error: unknown) => void): unknown;
  on(event: 'exit', listener: (code: number) => void): unknown;
  postMessage(value: unknown, transferList?: ReadonlyArray<ArrayBuffer>): void;
  terminate(): Promise<number>;
  unref(): void;
}

type IdleTimerHandle = ReturnType<typeof setTimeout>;

interface WorkerRuntimeConfig {
  idleMs: number;
  createWorker: () => CaptureImageWorkerLike;
  setTimeout: (fn: () => void, ms: number) => IdleTimerHandle;
  clearTimeout: (timer: IdleTimerHandle) => void;
}

const defaultCreateWorker = (): CaptureImageWorkerLike =>
  new Worker(WORKER_SCRIPT, {
    eval: true,
    workerData: { sharpEntryUrl: resolveSharpEntryUrl() },
  });

const defaultWorkerConfig = (): WorkerRuntimeConfig => ({
  idleMs: DEFAULT_WORKER_IDLE_MS,
  createWorker: defaultCreateWorker,
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (timer) => globalThis.clearTimeout(timer),
});

let workerConfig: WorkerRuntimeConfig = defaultWorkerConfig();

/** Test hook to configure idle timeout, clock, or worker factory without sleeping. */
export function configureCaptureImageWorkerForTesting(overrides?: Partial<WorkerRuntimeConfig>): () => void {
  const previous = { ...workerConfig };
  workerConfig = overrides ? { ...workerConfig, ...overrides } : defaultWorkerConfig();
  return () => {
    workerConfig = previous;
  };
}

/** Test hook returning current active slot state. */
export function getCaptureImageWorkerStateForTesting(): {
  active: boolean;
  threadId: number | null;
  inFlight: number;
  pending: number;
  hasIdleTimer: boolean;
} {
  return {
    active: activeSlot !== null,
    threadId: activeSlot ? activeSlot.worker.threadId : null,
    inFlight: activeSlot ? activeSlot.inFlight : 0,
    pending: activeSlot ? activeSlot.pending.size : 0,
    hasIdleTimer: activeSlot ? activeSlot.idleTimer !== null : false,
  };
}

interface PendingJob {
  resolve: (value: Record<string, unknown>) => void;
  reject: (error: Error) => void;
  cleanup?: () => void;
}

interface WorkerSlot {
  worker: CaptureImageWorkerLike;
  pending: Map<number, PendingJob>;
  inFlight: number;
  idleTimer: IdleTimerHandle | null;
}

let activeSlot: WorkerSlot | null = null;
let nextId = 1;

function clearIdleTimer(slot: WorkerSlot): void {
  if (slot.idleTimer === null) return;
  const timer = slot.idleTimer;
  slot.idleTimer = null;
  workerConfig.clearTimeout(timer);
}

function armIdleTimer(slot: WorkerSlot): void {
  clearIdleTimer(slot);
  if (activeSlot !== slot || slot.inFlight !== 0) return;
  if (!Number.isFinite(workerConfig.idleMs) || workerConfig.idleMs < 0) return;
  const timer = workerConfig.setTimeout(() => {
    if (slot.idleTimer === timer) slot.idleTimer = null;
    if (activeSlot !== slot || slot.inFlight !== 0) return;
    activeSlot = null;
    void slot.worker.terminate().catch(() => {});
  }, workerConfig.idleMs);
  if (timer && typeof (timer as { unref?: () => void }).unref === 'function') {
    (timer as { unref: () => void }).unref();
  }
  slot.idleTimer = timer;
}

function rejectPending(slot: WorkerSlot, error: Error): void {
  const entries = [...slot.pending.values()];
  slot.pending.clear();
  for (const job of entries) {
    job.cleanup?.();
    job.reject(error);
  }
}

function getWorkerSlot(): WorkerSlot {
  if (activeSlot) return activeSlot;
  const instance = workerConfig.createWorker();
  instance.unref();
  const slot: WorkerSlot = { worker: instance, pending: new Map(), inFlight: 0, idleTimer: null };
  instance.on('message', (msg: { id: number; ok: boolean; error?: string } & Record<string, unknown>) => {
    slot.inFlight = Math.max(0, slot.inFlight - 1);
    const job = slot.pending.get(msg.id);
    if (job) {
      slot.pending.delete(msg.id);
      job.cleanup?.();
    }
    if (slot.inFlight === 0) armIdleTimer(slot);
    if (!job) return;
    if (msg.ok) job.resolve(msg);
    else job.reject(new Error(msg.error || 'Image encoding worker failed'));
  });
  instance.on('error', (error) => {
    clearIdleTimer(slot);
    slot.inFlight = 0;
    if (activeSlot === slot) activeSlot = null;
    rejectPending(slot, error instanceof Error ? error : new Error(String(error)));
  });
  instance.on('exit', (code) => {
    clearIdleTimer(slot);
    slot.inFlight = 0;
    if (activeSlot === slot) activeSlot = null;
    if (slot.pending.size > 0) {
      rejectPending(slot, new Error(`Image encoding worker exited unexpectedly (code ${code})`));
    }
  });
  activeSlot = slot;
  return slot;
}

export async function shutdownCaptureImageWorker(): Promise<void> {
  const slot = activeSlot;
  activeSlot = null;
  if (!slot) return;
  clearIdleTimer(slot);
  rejectPending(slot, new Error('Image encoding worker shut down'));
  await slot.worker.terminate();
}

function transferableOf(
  buffer: Uint8Array,
  allowTransfer: boolean
): { payload: Uint8Array | ArrayBuffer; transfer: ArrayBuffer[] } {
  if (
    allowTransfer &&
    buffer.byteOffset === 0 &&
    buffer.byteLength === buffer.buffer.byteLength &&
    buffer.buffer instanceof ArrayBuffer
  ) {
    return { payload: buffer.buffer, transfer: [buffer.buffer] };
  }
  return { payload: buffer, transfer: [] };
}

function runWorkerJob(
  message: Record<string, unknown>,
  transfer: ArrayBuffer[],
  signal?: AbortSignal
): Promise<Record<string, unknown>> {
  signal?.throwIfAborted();
  const id = nextId++;
  const slot = getWorkerSlot();
  return new Promise<Record<string, unknown>>((resolve, reject) => {
    let onAbort: (() => void) | undefined;
    const cleanup = () => {
      if (onAbort && signal) signal.removeEventListener('abort', onAbort);
    };
    if (signal) {
      const aborted = () =>
        signal.reason instanceof Error ? signal.reason : new Error(String(signal.reason || 'Image encoding cancelled'));
      onAbort = () => {
        if (!slot.pending.delete(id)) return;
        cleanup();
        reject(aborted());
      };
      if (signal.aborted) {
        reject(aborted());
        return;
      }
      signal.addEventListener('abort', onAbort, { once: true });
    }
    slot.inFlight += 1;
    clearIdleTimer(slot);
    slot.pending.set(id, { resolve, reject, cleanup });
    try {
      slot.worker.postMessage({ ...message, id }, transfer);
    } catch (error) {
      slot.pending.delete(id);
      cleanup();
      slot.inFlight = Math.max(0, slot.inFlight - 1);
      if (slot.inFlight === 0) armIdleTimer(slot);
      reject(error instanceof Error ? error : new Error(String(error)));
    }
  });
}

export async function encodeDisplayPngOffThread(
  bitmap: Buffer,
  width: number,
  height: number,
  options: { transfer?: boolean; signal?: AbortSignal } = {}
): Promise<Buffer> {
  const { payload, transfer } = transferableOf(bitmap, options.transfer === true);
  const reply = await runWorkerJob({ op: 'display-png', bitmap: payload, width, height }, transfer, options.signal);
  return Buffer.from(reply.bytes as ArrayBuffer);
}

export async function encodeBitmapOffThread(input: {
  bitmap: Buffer;
  width: number;
  height: number;
  crop?: ImageRect;
  resize?: ImageResizeSpec;
  format: 'png' | 'jpeg';
  quality?: number;
  pngCompressionLevel?: number;
  pngAdaptiveFiltering?: boolean;
  maxBytes?: number;
  transfer?: boolean;
  signal?: AbortSignal;
}): Promise<EncodedBufferResult | null> {
  const { payload, transfer } = transferableOf(input.bitmap, input.transfer === true);
  const reply = await runWorkerJob(
    {
      op: 'encode-bitmap',
      bitmap: payload,
      width: input.width,
      height: input.height,
      ...(input.crop ? { crop: input.crop } : {}),
      ...(input.resize ? { resize: input.resize } : {}),
      format: input.format,
      ...(input.quality !== undefined ? { quality: input.quality } : {}),
      ...(input.pngCompressionLevel !== undefined ? { pngCompressionLevel: input.pngCompressionLevel } : {}),
      ...(input.pngAdaptiveFiltering !== undefined ? { pngAdaptiveFiltering: input.pngAdaptiveFiltering } : {}),
      ...(input.maxBytes !== undefined ? { maxBytes: input.maxBytes } : {}),
    },
    transfer,
    input.signal
  );
  if (reply.empty || reply.tooLarge) return null;
  return {
    bytes: Buffer.from(reply.bytes as ArrayBuffer),
    width: reply.width as number,
    height: reply.height as number,
  };
}

export async function resizeBitmapOffThread(input: {
  bitmap: Buffer;
  width: number;
  height: number;
  crop?: ImageRect;
  resize?: ImageResizeSpec;
  transfer?: boolean;
  signal?: AbortSignal;
}): Promise<DecodedBitmapResult> {
  const { payload, transfer } = transferableOf(input.bitmap, input.transfer === true);
  const reply = await runWorkerJob(
    {
      op: 'resize-bitmap',
      bitmap: payload,
      width: input.width,
      height: input.height,
      ...(input.crop ? { crop: input.crop } : {}),
      ...(input.resize ? { resize: input.resize } : {}),
    },
    transfer,
    input.signal
  );
  return {
    bitmap: Buffer.from(reply.bitmap as ArrayBuffer),
    width: reply.width as number,
    height: reply.height as number,
  };
}

export async function encodeBufferOffThread(input: {
  bytes: Uint8Array;
  crop?: ImageRect;
  resize?: ImageResizeSpec;
  format: 'png' | 'jpeg';
  quality?: number;
  pngCompressionLevel?: number;
  pngAdaptiveFiltering?: boolean;
  maxBytes?: number;
  signal?: AbortSignal;
}): Promise<EncodedBufferResult | null> {
  const reply = await runWorkerJob(
    {
      op: 'encode-buffer',
      bytes: input.bytes,
      ...(input.crop ? { crop: input.crop } : {}),
      ...(input.resize ? { resize: input.resize } : {}),
      format: input.format,
      ...(input.quality !== undefined ? { quality: input.quality } : {}),
      ...(input.pngCompressionLevel !== undefined ? { pngCompressionLevel: input.pngCompressionLevel } : {}),
      ...(input.pngAdaptiveFiltering !== undefined ? { pngAdaptiveFiltering: input.pngAdaptiveFiltering } : {}),
      ...(input.maxBytes !== undefined ? { maxBytes: input.maxBytes } : {}),
    },
    [],
    input.signal
  );
  if (reply.empty || reply.tooLarge) return null;
  return {
    bytes: Buffer.from(reply.bytes as ArrayBuffer),
    width: reply.width as number,
    height: reply.height as number,
  };
}

export async function validateEncodedImageOffThread(
  bytes: Uint8Array,
  format: 'png' | 'jpeg',
  signal?: AbortSignal
): Promise<ImageSize | null> {
  const reply = await runWorkerJob({ op: 'validate-buffer', bytes, format }, [], signal);
  if (!reply.valid) return null;
  return { width: reply.width as number, height: reply.height as number };
}

export async function probeImageSizeOffThread(bytes: Uint8Array, signal?: AbortSignal): Promise<ImageSize | null> {
  const parsed = parseEncodedImageDimensions(bytes);
  if (parsed) return parsed;
  const reply = await runWorkerJob({ op: 'probe-buffer', bytes }, [], signal);
  if (!reply.valid) return null;
  return { width: reply.width as number, height: reply.height as number };
}

export async function decodeBufferToBitmapOffThread(input: {
  bytes: Uint8Array;
  resize?: ImageResizeSpec;
  signal?: AbortSignal;
}): Promise<DecodedBitmapResult> {
  const reply = await runWorkerJob(
    {
      op: 'decode-buffer',
      bytes: input.bytes,
      ...(input.resize ? { resize: input.resize } : {}),
    },
    [],
    input.signal
  );
  return {
    bitmap: Buffer.from(reply.bitmap as ArrayBuffer),
    width: reply.width as number,
    height: reply.height as number,
  };
}

/** Fast, zero-decode header dimension reader for PNG and JPEG (falls back to worker metadata when needed). */
export function parseEncodedImageDimensions(bytes: Uint8Array): ImageSize | null {
  if (bytes.byteLength >= 24 && PNG_MAGIC.equals(bytes.subarray(0, 8))) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const width = view.getUint32(16, false);
    const height = view.getUint32(20, false);
    return width > 0 && height > 0 ? { width, height } : null;
  }
  if (bytes.byteLength >= 16 && bytes[0] === 0xff && bytes[1] === 0xd8) {
    let offset = 2;
    while (offset + 4 <= bytes.byteLength) {
      if (bytes[offset] !== 0xff) return null;
      while (offset < bytes.byteLength && bytes[offset] === 0xff) offset++;
      if (offset >= bytes.byteLength) return null;
      const marker = bytes[offset++];
      if (marker === 0xd9 || marker === 0xda) return null;
      if (marker >= 0xd0 && marker <= 0xd8) continue;
      if (offset + 2 > bytes.byteLength) return null;
      const len = (bytes[offset] << 8) | bytes[offset + 1];
      if (len < 2 || offset + len > bytes.byteLength) return null;
      // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
      if (
        (marker >= 0xc0 && marker <= 0xc3) ||
        (marker >= 0xc5 && marker <= 0xc7) ||
        (marker >= 0xc9 && marker <= 0xcb) ||
        (marker >= 0xcd && marker <= 0xcf)
      ) {
        if (len < 7) return null;
        const height = (bytes[offset + 3] << 8) | bytes[offset + 4];
        const width = (bytes[offset + 5] << 8) | bytes[offset + 6];
        return width > 0 && height > 0 ? { width, height } : null;
      }
      offset += len;
    }
  }
  return null;
}

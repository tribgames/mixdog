import assert from 'node:assert/strict';
import test from 'node:test';
import { promisify } from 'node:util';
import { crc32, deflate } from 'node:zlib';
import sharp from 'sharp';

import { encodeBrowserDisplayPng } from './browser/display-png.ts';
import {
  configureCaptureImageWorkerForTesting,
  decodeBufferToBitmapOffThread,
  encodeBitmapOffThread,
  encodeBufferOffThread,
  getCaptureImageWorkerStateForTesting,
  parseEncodedImageDimensions,
  probeImageSizeOffThread,
  resizeBitmapOffThread,
  shutdownCaptureImageWorker,
  validateEncodedImageOffThread,
} from './capture-image-worker.ts';
import { frameQualityIssue, frameQualityIssueFromBitmap } from './computer/observation/frame-quality.ts';
import { cropImage, encodeImageAsync, fitImage } from './computer/pixels/encode.ts';

const compress = promisify(deflate);
const PNG_SIGNATURE = Buffer.from('89504e470d0a1a0a', 'hex');

function pngChunk(type, data) {
  const result = Buffer.allocUnsafe(data.length + 12);
  result.writeUInt32BE(data.length, 0);
  result.write(type, 4, 4, 'ascii');
  data.copy(result, 8);
  result.writeUInt32BE(crc32(result.subarray(4, -4)), result.length - 4);
  return result;
}

/** Reference main-thread display PNG encoder before off-thread offload. */
async function legacyEncodeBrowserDisplayPng(bitmap, width, height) {
  const stride = width * 4;
  const rows = Buffer.allocUnsafe((stride + 1) * height);
  for (let y = 0; y < height; y++) {
    const row = y * (stride + 1);
    rows[row] = 0;
    for (let x = 0; x < stride; x += 4) {
      const source = y * stride + x;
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
  return Buffer.concat([
    PNG_SIGNATURE,
    pngChunk('IHDR', header),
    pngChunk('sRGB', Buffer.from([0])),
    pngChunk('IDAT', pixels),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

function makePremultipliedBgra(width, height) {
  const bitmap = Buffer.allocUnsafe(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const off = (y * width + x) * 4;
      const alpha = (x + y) % 5 === 0 ? 128 : (x + y) % 11 === 0 ? 0 : 255;
      const r = (x * 7 + y * 3) & 255;
      const g = (y * 11 + 40) & 255;
      const b = (255 - ((x * 5) & 255)) & 255;
      const factor = alpha / 255;
      bitmap[off] = Math.round(b * factor);
      bitmap[off + 1] = Math.round(g * factor);
      bitmap[off + 2] = Math.round(r * factor);
      bitmap[off + 3] = alpha;
    }
  }
  return bitmap;
}

test('encodeBrowserDisplayPng produces byte-identical PNG output off the main thread', async () => {
  const width = 48;
  const height = 32;
  const bitmap = makePremultipliedBgra(width, height);
  const expected = await legacyEncodeBrowserDisplayPng(bitmap, width, height);
  const actual = await encodeBrowserDisplayPng({
    getScaleFactors: () => [1, 2],
    getSize: (scale) => (scale === 2 ? { width, height } : { width: width / 2, height: height / 2 }),
    toBitmap: ({ scaleFactor }) => {
      assert.equal(scaleFactor, 2);
      return bitmap;
    },
  });
  assert.deepEqual(actual, expected);
});

test('off-thread PNG and JPEG bitmap encoding preserves pixels, dimensions, format, and byte limits', async () => {
  const width = 64;
  const height = 40;
  const bitmap = makePremultipliedBgra(width, height);

  const png = await encodeBitmapOffThread({ bitmap, width, height, format: 'png' });
  assert.ok(png);
  assert.equal(png.width, width);
  assert.equal(png.height, height);
  assert.ok(png.bytes.subarray(0, 8).equals(PNG_SIGNATURE));
  assert.deepEqual(parseEncodedImageDimensions(png.bytes), { width, height });

  // Round-trip decode must reproduce every premultiplied BGRA pixel after unpremultiply -> premultiply.
  const decoded = await decodeBufferToBitmapOffThread({ bytes: png.bytes });
  assert.equal(decoded.width, width);
  assert.equal(decoded.height, height);
  for (let i = 0; i < bitmap.length; i += 4) {
    assert.equal(decoded.bitmap[i + 3], bitmap[i + 3], `alpha mismatch at pixel ${i / 4}`);
    for (let c = 0; c < 3; c++) {
      assert.ok(
        Math.abs(decoded.bitmap[i + c] - bitmap[i + c]) <= 1,
        `channel ${c} mismatch at pixel ${i / 4}: ${decoded.bitmap[i + c]} vs ${bitmap[i + c]}`
      );
    }
  }

  // JPEG crop + resize produces valid JPEG with exact target dimensions.
  const jpeg = await encodeBitmapOffThread({
    bitmap,
    width,
    height,
    crop: { x: 8, y: 4, width: 40, height: 24 },
    resize: { width: 20, height: 12, kernel: 'lanczos3' },
    format: 'jpeg',
    quality: 80,
  });
  assert.ok(jpeg);
  assert.equal(jpeg.width, 20);
  assert.equal(jpeg.height, 12);
  assert.equal(jpeg.bytes[0], 0xff);
  assert.equal(jpeg.bytes[1], 0xd8);
  assert.equal(jpeg.bytes[jpeg.bytes.length - 2], 0xff);
  assert.equal(jpeg.bytes[jpeg.bytes.length - 1], 0xd9);
  assert.deepEqual(parseEncodedImageDimensions(jpeg.bytes), { width: 20, height: 12 });

  // Budget limit returns null instead of overflowing.
  const capped = await encodeBitmapOffThread({ bitmap, width, height, format: 'png', maxBytes: 16 });
  assert.equal(capped, null);
});

test('opaque PNG encoding drops redundant alpha channel to stay compact while translucent PNG preserves alpha', async () => {
  const width = 256;
  const height = 192;
  const opaqueBgra = Buffer.allocUnsafe(width * height * 4);
  const opaqueRgba = Buffer.allocUnsafe(width * height * 4);
  let seed = 0x12345678;
  for (let i = 0; i < opaqueBgra.length; i += 4) {
    seed = (Math.imul(seed, 1664525) + 1013904223) | 0;
    const b = (seed >>> 24) & 255;
    const g = (seed >>> 16) & 255;
    const r = (seed >>> 8) & 255;
    opaqueBgra[i] = b;
    opaqueBgra[i + 1] = g;
    opaqueBgra[i + 2] = r;
    opaqueBgra[i + 3] = 255;
    opaqueRgba[i] = r;
    opaqueRgba[i + 1] = g;
    opaqueRgba[i + 2] = b;
    opaqueRgba[i + 3] = 255;
  }

  const encodedOpaque = await encodeBitmapOffThread({ bitmap: opaqueBgra, width, height, format: 'png' });
  assert.ok(encodedOpaque);
  // IHDR color type at byte 25: 2 = RGB (no redundant alpha channel), 6 = RGBA.
  assert.equal(encodedOpaque.bytes[25], 2, 'opaque bitmap must encode as RGB PNG (color type 2)');
  const naiveRgbaPng = await sharp(opaqueRgba, { raw: { width, height, channels: 4 } })
    .png({ compressionLevel: 6, adaptiveFiltering: true })
    .toBuffer();
  assert.ok(
    encodedOpaque.bytes.byteLength < naiveRgbaPng.byteLength,
    `opaque RGB PNG (${encodedOpaque.bytes.byteLength}) should be smaller than 4-channel RGBA PNG (${naiveRgbaPng.byteLength})`
  );
  const decodedOpaque = await decodeBufferToBitmapOffThread({ bytes: encodedOpaque.bytes });
  assert.deepEqual(decodedOpaque.bitmap, opaqueBgra);

  // Re-encoding an opaque 4-channel RGBA PNG buffer also strips the redundant alpha channel.
  const reencodedOpaque = await encodeBufferOffThread({
    bytes: naiveRgbaPng,
    crop: { x: 16, y: 16, width: 128, height: 96 },
    format: 'png',
  });
  assert.ok(reencodedOpaque);
  assert.equal(reencodedOpaque.bytes[25], 2, 'cropped opaque RGBA PNG buffer must encode as RGB PNG (color type 2)');

  // Translucent bitmap keeps RGBA (color type 6) and preserves alpha.
  const translucentBgra = makePremultipliedBgra(64, 48);
  const encodedTranslucent = await encodeBitmapOffThread({
    bitmap: translucentBgra,
    width: 64,
    height: 48,
    format: 'png',
  });
  assert.ok(encodedTranslucent);
  assert.equal(encodedTranslucent.bytes[25], 6, 'translucent bitmap must preserve alpha as RGBA PNG (color type 6)');
});

test('old worker exit after shutdown never rejects jobs submitted to a replacement worker', async () => {
  const smallBitmap = makePremultipliedBgra(32, 32);
  const largeBitmap = makePremultipliedBgra(512, 384);

  // Ensure worker A is started and warm.
  const warmup = await encodeBitmapOffThread({ bitmap: smallBitmap, width: 32, height: 32, format: 'png' });
  assert.ok(warmup);

  // Start a job on worker A, initiate shutdown without awaiting terminate(), then immediately submit a job
  // to replacement worker B so worker A's exit event fires while worker B's job is still in flight.
  const cancelledJob = encodeBitmapOffThread({ bitmap: largeBitmap, width: 512, height: 384, format: 'png' });
  const shutdownPromise = shutdownCaptureImageWorker();
  const replacementJob = encodeBitmapOffThread({ bitmap: largeBitmap, width: 512, height: 384, format: 'png' });

  await assert.rejects(cancelledJob, /Image encoding worker shut down/);
  await shutdownPromise;
  const replacementResult = await replacementJob;
  assert.ok(replacementResult);
  assert.equal(replacementResult.width, 512);
  assert.equal(replacementResult.height, 384);
  assert.deepEqual(parseEncodedImageDimensions(replacementResult.bytes), { width: 512, height: 384 });
});

test('off-thread buffer validation, probing, cropping, and resizing handle valid and corrupt inputs', async () => {
  const pngBytes = await sharp({
    create: { width: 32, height: 20, channels: 4, background: { r: 20, g: 140, b: 220, alpha: 1 } },
  })
    .png()
    .toBuffer();

  assert.deepEqual(await validateEncodedImageOffThread(pngBytes, 'png'), { width: 32, height: 20 });
  assert.deepEqual(await probeImageSizeOffThread(pngBytes), { width: 32, height: 20 });
  assert.equal(await validateEncodedImageOffThread(Buffer.from('not an image'), 'png'), null);

  const badDecode = await decodeBufferToBitmapOffThread({ bytes: Buffer.from('corrupt') });
  assert.equal(badDecode.width, 0);
  assert.equal(badDecode.height, 0);

  const cropped = await encodeBufferOffThread({
    bytes: pngBytes,
    crop: { x: 4, y: 2, width: 16, height: 10 },
    resize: { width: 8, height: 5, kernel: 'cubic' },
    format: 'jpeg',
    quality: 75,
  });
  assert.ok(cropped);
  assert.equal(cropped.width, 8);
  assert.equal(cropped.height, 5);
  assert.deepEqual(parseEncodedImageDimensions(cropped.bytes), { width: 8, height: 5 });

  const resized = await resizeBitmapOffThread({
    bitmap: makePremultipliedBgra(20, 10),
    width: 20,
    height: 10,
    resize: { width: 10, height: 5, kernel: 'lanczos3' },
  });
  assert.equal(resized.width, 10);
  assert.equal(resized.height, 5);
  assert.equal(resized.bitmap.length, 10 * 5 * 4);
});

test('deferred computer pixel crop + fit + encodeImageAsync preserves ordering and cancellation', async () => {
  const width = 40;
  const height = 20;
  const bitmap = makePremultipliedBgra(width, height);
  const source = {
    getSize: () => ({ width, height }),
    isEmpty: () => false,
    toBitmap: () => bitmap,
    crop: () => {
      throw new Error('deferred crop should not run synchronously on the main thread');
    },
    resize: () => {
      throw new Error('deferred resize should not run synchronously on the main thread');
    },
    toJPEG: () => {
      throw new Error('deferred encode should not call sync toJPEG');
    },
    toPNG: () => {
      throw new Error('deferred encode should not call sync toPNG');
    },
  };

  const cropped = cropImage(source, { x: 4, y: 2, width: 32, height: 16 });
  const fitted = fitImage(cropped, 16);
  assert.deepEqual(fitted.getSize(), { width: 16, height: 8 });

  // Pre-aborted signal cancels immediately without throwing off subsequent jobs.
  const aborted = new AbortController();
  aborted.abort(new Error('cancelled capture'));
  await assert.rejects(encodeImageAsync(fitted, 'jpeg', 75, aborted.signal), /cancelled capture/);

  // Concurrent requests each resolve with their own format and dimensions in order.
  const [jpeg, png] = await Promise.all([encodeImageAsync(fitted, 'jpeg', 75), encodeImageAsync(cropped, 'png', 75)]);
  assert.equal(jpeg.mimeType, 'image/jpeg');
  assert.deepEqual(parseEncodedImageDimensions(jpeg.bytes), { width: 16, height: 8 });
  assert.equal(png.mimeType, 'image/png');
  assert.deepEqual(parseEncodedImageDimensions(png.bytes), { width: 32, height: 16 });
});

test('frameQualityIssueFromBitmap matches frameQualityIssue across blank, aspect, and valid frames', () => {
  const mk = (bitmap, width, height) => ({
    getSize: () => ({ width, height }),
    isEmpty: () => false,
    toBitmap: () => bitmap,
  });
  const usable = makePremultipliedBgra(100, 80);
  const black = Buffer.alloc(100 * 80 * 4, 0);
  const white = Buffer.alloc(100 * 80 * 4, 255);

  assert.deepEqual(
    frameQualityIssueFromBitmap(usable, { width: 100, height: 80 }, 100, 80),
    frameQualityIssue(mk(usable, 100, 80), 100, 80)
  );
  assert.deepEqual(
    frameQualityIssueFromBitmap(black, { width: 100, height: 80 }, 100, 80),
    frameQualityIssue(mk(black, 100, 80), 100, 80)
  );
  assert.deepEqual(
    frameQualityIssueFromBitmap(white, { width: 100, height: 80 }, 100, 80),
    frameQualityIssue(mk(white, 100, 80), 100, 80)
  );
  assert.deepEqual(
    frameQualityIssueFromBitmap(usable, { width: 100, height: 80 }, 200, 80),
    frameQualityIssue(mk(usable, 100, 80), 200, 80)
  );
});

test('worker normalizes JPEG quality 0, PNG compression levels, zero/fractional dimensions, pixel limits, and maxBytes', async () => {
  const bitmap = makePremultipliedBgra(24, 16);
  const pngSeed = await encodeBitmapOffThread({ bitmap, width: 24, height: 16, format: 'png' });
  assert.ok(pngSeed);

  // JPEG quality 0 (accepted by core/option normalisers and Electron) maps to valid sharp quality instead of throwing.
  for (const quality of [0, -5, 1, 75.6, 100, 150]) {
    const fromBitmap = await encodeBitmapOffThread({ bitmap, width: 24, height: 16, format: 'jpeg', quality });
    assert.ok(fromBitmap, `encodeBitmapOffThread must succeed for quality=${quality}`);
    assert.deepEqual(parseEncodedImageDimensions(fromBitmap.bytes), { width: 24, height: 16 });

    const fromBuffer = await encodeBufferOffThread({ bytes: pngSeed.bytes, format: 'jpeg', quality });
    assert.ok(fromBuffer, `encodeBufferOffThread must succeed for quality=${quality}`);
    assert.deepEqual(parseEncodedImageDimensions(fromBuffer.bytes), { width: 24, height: 16 });
  }

  // Computer pixel encodeImageAsync with quality 0 also produces a valid JPEG.
  const source = {
    getSize: () => ({ width: 24, height: 16 }),
    isEmpty: () => false,
    toBitmap: () => bitmap,
    crop: () => {
      throw new Error('should not crop synchronously');
    },
    resize: () => {
      throw new Error('should not resize synchronously');
    },
    toJPEG: () => {
      throw new Error('should not encode synchronously');
    },
    toPNG: () => {
      throw new Error('should not encode synchronously');
    },
  };
  const lowQualityShot = await encodeImageAsync(source, 'jpeg', 0);
  assert.equal(lowQualityShot.mimeType, 'image/jpeg');
  assert.deepEqual(parseEncodedImageDimensions(lowQualityShot.bytes), { width: 24, height: 16 });

  // PNG compression levels outside 0..9 or fractional clamp cleanly instead of throwing.
  for (const pngCompressionLevel of [-2, 0, 6.4, 9, 15]) {
    const encoded = await encodeBitmapOffThread({
      bitmap,
      width: 24,
      height: 16,
      format: 'png',
      pngCompressionLevel,
    });
    assert.ok(encoded, `PNG encode must succeed for compressionLevel=${pngCompressionLevel}`);
    assert.deepEqual(parseEncodedImageDimensions(encoded.bytes), { width: 24, height: 16 });
  }

  // Zero, negative, or over-limit dimensions return empty/null rather than throwing sharp range errors.
  assert.equal(await encodeBitmapOffThread({ bitmap: Buffer.alloc(0), width: 0, height: 16, format: 'png' }), null);
  assert.equal(
    await encodeBitmapOffThread({
      bitmap,
      width: 24,
      height: 16,
      crop: { x: 0, y: 0, width: 0, height: 16 },
      format: 'png',
    }),
    null
  );
  assert.equal(
    await encodeBitmapOffThread({
      bitmap,
      width: 24,
      height: 16,
      resize: { width: 0, height: 16 },
      format: 'jpeg',
      quality: 75,
    }),
    null
  );
  assert.equal(
    await encodeBitmapOffThread({
      bitmap,
      width: 24,
      height: 16,
      resize: { width: 100_000_001, height: 16 },
      format: 'png',
    }),
    null
  );
  assert.equal(await encodeBufferOffThread({ bytes: Buffer.alloc(0), format: 'png' }), null);
  assert.equal(
    await encodeBufferOffThread({
      bytes: pngSeed.bytes,
      crop: { x: 0, y: 0, width: 0, height: 16 },
      format: 'png',
    }),
    null
  );
  assert.equal(
    await encodeBufferOffThread({
      bytes: pngSeed.bytes,
      crop: { x: 40, y: 0, width: 10, height: 10 },
      format: 'png',
    }),
    null
  );
  assert.equal(
    await encodeBufferOffThread({
      bytes: pngSeed.bytes,
      resize: { width: 12, height: 0 },
      format: 'jpeg',
      quality: 0,
    }),
    null
  );
  const zeroResizeBitmap = await resizeBitmapOffThread({
    bitmap,
    width: 24,
    height: 16,
    resize: { width: 0, height: 8 },
  });
  assert.equal(zeroResizeBitmap.width, 0);
  assert.equal(zeroResizeBitmap.height, 0);
  assert.equal(zeroResizeBitmap.bitmap.length, 0);

  const zeroDecode = await decodeBufferToBitmapOffThread({
    bytes: pngSeed.bytes,
    resize: { width: 8, height: 0 },
  });
  assert.equal(zeroDecode.width, 0);
  assert.equal(zeroDecode.height, 0);
  assert.equal(zeroDecode.bitmap.length, 0);

  // Fractional resize dimensions round to valid integers.
  const rounded = await encodeBitmapOffThread({
    bitmap,
    width: 24,
    height: 16,
    resize: { width: 11.6, height: 7.4 },
    format: 'png',
  });
  assert.ok(rounded);
  assert.deepEqual(parseEncodedImageDimensions(rounded.bytes), { width: 12, height: 7 });

  // Very large maxBytes (MAX_SAFE_INTEGER, Infinity) succeed; maxBytes 0 rejects non-empty output.
  for (const maxBytes of [Number.MAX_SAFE_INTEGER, Number.POSITIVE_INFINITY]) {
    const ok = await encodeBitmapOffThread({ bitmap, width: 24, height: 16, format: 'png', maxBytes });
    assert.ok(ok, `encode must succeed for maxBytes=${maxBytes}`);
  }
  assert.equal(await encodeBitmapOffThread({ bitmap, width: 24, height: 16, format: 'png', maxBytes: 0 }), null);

  // Images above sharp's default pixel limit (0x3FFF^2 = 268,402,689) still probe and encode without throwing.
  const overLimitPng = await sharp({
    create: { width: 16384, height: 16384, channels: 3, background: { r: 12, g: 34, b: 56 } },
    limitInputPixels: false,
  })
    .png({ compressionLevel: 1 })
    .toBuffer();
  assert.deepEqual(await probeImageSizeOffThread(overLimitPng), { width: 16384, height: 16384 });
  const croppedOverLimit = await encodeBufferOffThread({
    bytes: overLimitPng,
    crop: { x: 0, y: 0, width: 8, height: 8 },
    format: 'jpeg',
    quality: 0,
  });
  assert.ok(croppedOverLimit);
  assert.deepEqual(parseEncodedImageDimensions(croppedOverLimit.bytes), { width: 8, height: 8 });
});

function createControlledTimers() {
  let nextTimerId = 1;
  const scheduled = new Map();
  return {
    scheduled,
    setTimeout(fn, ms) {
      const id = nextTimerId++;
      const handle = {
        id,
        ms,
        fn,
        unreffed: false,
        unref() {
          this.unreffed = true;
          return this;
        },
      };
      scheduled.set(id, handle);
      return handle;
    },
    clearTimeout(handle) {
      if (handle && typeof handle === 'object') scheduled.delete(handle.id);
    },
    fireAll() {
      const entries = [...scheduled.values()];
      scheduled.clear();
      for (const entry of entries) entry.fn();
    },
  };
}

function createFakeWorker(threadId) {
  const listeners = new Map();
  const posted = [];
  let terminated = 0;
  let unreffed = false;
  return {
    threadId,
    posted,
    get terminated() {
      return terminated;
    },
    get unreffed() {
      return unreffed;
    },
    on(event, listener) {
      const list = listeners.get(event) ?? [];
      list.push(listener);
      listeners.set(event, list);
    },
    emit(event, payload) {
      for (const listener of [...(listeners.get(event) ?? [])]) listener(payload);
    },
    postMessage(msg) {
      posted.push(msg);
    },
    terminate() {
      terminated += 1;
      return Promise.resolve(0);
    },
    unref() {
      unreffed = true;
    },
  };
}

test('capture image worker terminates after idle timeout and transparently respawns on the next job', async (t) => {
  await shutdownCaptureImageWorker();
  const timers = createControlledTimers();
  const restore = configureCaptureImageWorkerForTesting({
    idleMs: 60_000,
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
  });
  t.after(async () => {
    restore();
    await shutdownCaptureImageWorker();
  });

  const bitmap = Buffer.alloc(4 * 4 * 4, 0xff);
  const first = await encodeBitmapOffThread({ bitmap, width: 4, height: 4, format: 'png' });
  assert.ok(first);
  const stateAfterFirst = getCaptureImageWorkerStateForTesting();
  assert.equal(stateAfterFirst.active, true);
  assert.equal(stateAfterFirst.inFlight, 0);
  assert.equal(stateAfterFirst.hasIdleTimer, true);
  assert.equal(timers.scheduled.size, 1);
  const [idleHandle] = [...timers.scheduled.values()];
  assert.equal(idleHandle.ms, 60_000);
  assert.equal(idleHandle.unreffed, true);

  timers.fireAll();
  const stateAfterIdle = getCaptureImageWorkerStateForTesting();
  assert.equal(stateAfterIdle.active, false);
  assert.equal(stateAfterIdle.threadId, null);

  const second = await encodeBitmapOffThread({ bitmap, width: 4, height: 4, format: 'png' });
  assert.ok(second);
  assert.deepEqual(parseEncodedImageDimensions(second.bytes), { width: 4, height: 4 });
  const stateAfterRespawn = getCaptureImageWorkerStateForTesting();
  assert.equal(stateAfterRespawn.active, true);
  assert.notEqual(stateAfterRespawn.threadId, stateAfterFirst.threadId);
});

test('left idle, the worker is kept on Windows, where unloading libvips leaks, and ends elsewhere (#699)', async (t) => {
  await shutdownCaptureImageWorker();
  const timers = createControlledTimers();
  const restore = configureCaptureImageWorkerForTesting({
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
  });
  t.after(async () => {
    restore();
    await shutdownCaptureImageWorker();
  });

  const bitmap = Buffer.alloc(4 * 4 * 4, 0xff);
  assert.ok(await encodeBitmapOffThread({ bitmap, width: 4, height: 4, format: 'png' }));
  const { threadId } = getCaptureImageWorkerStateForTesting();
  timers.fireAll();
  assert.ok(await encodeBitmapOffThread({ bitmap, width: 4, height: 4, format: 'png' }));
  assert.equal(getCaptureImageWorkerStateForTesting().threadId === threadId, process.platform === 'win32');
});

test('aborting the last job does not retire the worker while its native operation is still in flight', async (t) => {
  await shutdownCaptureImageWorker();
  const timers = createControlledTimers();
  const workers = [];
  const restore = configureCaptureImageWorkerForTesting({
    idleMs: 60_000,
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
    createWorker: () => {
      const worker = createFakeWorker(100 + workers.length);
      workers.push(worker);
      return worker;
    },
  });
  t.after(async () => {
    restore();
    await shutdownCaptureImageWorker();
  });

  const controller = new AbortController();
  const job = validateEncodedImageOffThread(Buffer.from([1, 2, 3]), 'png', controller.signal);
  assert.equal(workers.length, 1);
  const worker = workers[0];
  assert.equal(worker.posted.length, 1);
  assert.equal(timers.scheduled.size, 0);

  controller.abort(new Error('caller cancelled'));
  await assert.rejects(job, /caller cancelled/);

  // The native op in the worker has not answered yet, so the slot must stay alive and unscheduled.
  assert.equal(worker.terminated, 0);
  assert.equal(timers.scheduled.size, 0);
  const midState = getCaptureImageWorkerStateForTesting();
  assert.equal(midState.active, true);
  assert.equal(midState.pending, 0);
  assert.equal(midState.inFlight, 1);

  // Once the worker finally answers the cancelled job, inFlight returns to 0 and idle retirement arms.
  worker.emit('message', { id: worker.posted[0].id, ok: true, valid: true, width: 1, height: 1 });
  assert.equal(worker.terminated, 0);
  assert.equal(timers.scheduled.size, 1);
  assert.equal(getCaptureImageWorkerStateForTesting().inFlight, 0);

  timers.fireAll();
  assert.equal(worker.terminated, 1);
  assert.equal(getCaptureImageWorkerStateForTesting().active, false);
});

test('a new job at expiry cancels retirement or gets a fresh slot unaffected by a retired slot late exit', async (t) => {
  await shutdownCaptureImageWorker();
  const timers = createControlledTimers();
  const workers = [];
  const restore = configureCaptureImageWorkerForTesting({
    idleMs: 60_000,
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
    createWorker: () => {
      const worker = createFakeWorker(200 + workers.length);
      workers.push(worker);
      return worker;
    },
  });
  t.after(async () => {
    restore();
    await shutdownCaptureImageWorker();
  });

  // Part 1: A new job arriving before the idle timer fires cancels retirement and reuses the slot.
  const firstJob = validateEncodedImageOffThread(Buffer.from([1]), 'png');
  const firstWorker = workers[0];
  firstWorker.emit('message', { id: firstWorker.posted[0].id, ok: true, valid: true, width: 2, height: 2 });
  assert.deepEqual(await firstJob, { width: 2, height: 2 });
  assert.equal(timers.scheduled.size, 1);
  const [staleTimer] = [...timers.scheduled.values()];

  const secondJob = validateEncodedImageOffThread(Buffer.from([2]), 'png');
  assert.equal(workers.length, 1);
  assert.equal(timers.scheduled.size, 0);
  // Even if an already-queued timer callback runs after admission, inFlight > 0 blocks retirement.
  staleTimer.fn();
  assert.equal(firstWorker.terminated, 0);
  assert.equal(getCaptureImageWorkerStateForTesting().threadId, firstWorker.threadId);
  firstWorker.emit('message', { id: firstWorker.posted[1].id, ok: true, valid: true, width: 3, height: 3 });
  assert.deepEqual(await secondJob, { width: 3, height: 3 });
  assert.equal(timers.scheduled.size, 1);

  // Part 2: Idle timer retires firstWorker, a replacement slot starts, and firstWorker's late exit does not clobber it.
  timers.fireAll();
  assert.equal(firstWorker.terminated, 1);
  assert.equal(getCaptureImageWorkerStateForTesting().active, false);

  const thirdJob = validateEncodedImageOffThread(Buffer.from([3]), 'png');
  assert.equal(workers.length, 2);
  const secondWorker = workers[1];
  assert.equal(getCaptureImageWorkerStateForTesting().threadId, secondWorker.threadId);

  // Late exit from the retired slot must not detach or disturb secondWorker.
  firstWorker.emit('exit', 0);
  assert.equal(getCaptureImageWorkerStateForTesting().active, true);
  assert.equal(getCaptureImageWorkerStateForTesting().threadId, secondWorker.threadId);

  secondWorker.emit('message', { id: secondWorker.posted[0].id, ok: true, valid: true, width: 4, height: 4 });
  assert.deepEqual(await thirdJob, { width: 4, height: 4 });

  // A subsequent job still reuses secondWorker rather than spawning a third.
  const fourthJob = validateEncodedImageOffThread(Buffer.from([4]), 'png');
  assert.equal(workers.length, 2);
  secondWorker.emit('message', { id: secondWorker.posted[1].id, ok: true, valid: true, width: 5, height: 5 });
  assert.deepEqual(await fourthJob, { width: 5, height: 5 });

  // Explicit shutdown clears pending idle timer and terminates the active worker.
  assert.equal(timers.scheduled.size, 1);
  await shutdownCaptureImageWorker();
  assert.equal(timers.scheduled.size, 0);
  assert.equal(secondWorker.terminated, 1);
});

test.after(async () => {
  await shutdownCaptureImageWorker();
});

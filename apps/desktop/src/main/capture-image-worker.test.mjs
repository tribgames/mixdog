import assert from 'node:assert/strict';
import test from 'node:test';
import sharp from 'sharp';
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

test.after(async () => {
  await shutdownCaptureImageWorker();
});

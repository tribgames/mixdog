import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url:
            'data:text/javascript,' +
            encodeURIComponent(`
        export const BrowserWindow = { fromWebContents: guest => guest.owner };
        export const nativeImage = {
          createFromBuffer: () => globalThis.screenshotFixtureImage,
          createFromBitmap: (_bitmap, size) => ({
            ...globalThis.screenshotFixtureImage,
            getSize: () => size,
          }),
        };
      `),
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { createBrowserScreenshotService } = await import('./screenshot.ts');
const { FULL_PAGE_LAYOUT_PREPARE, FULL_PAGE_LAYOUT_RESTORE } = await import('./screenshot-policy.ts');
const { parseEncodedImageDimensions } = await import('../capture-image-worker.ts');

const isJpegBytes = (buf) =>
  Buffer.isBuffer(buf) &&
  buf.length >= 6 &&
  buf[0] === 0xff &&
  buf[1] === 0xd8 &&
  buf[buf.length - 2] === 0xff &&
  buf[buf.length - 1] === 0xd9;

const bytes = Buffer.from([255, 216, 1, 2, 255, 217]);
const image = {
  getSize: () => ({ width: 800, height: 600 }),
  toJPEG: () => bytes,
  toPNG: () => Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
  toBitmap: () => Buffer.alloc(800 * 600 * 4),
  crop: (rect) => ({
    getSize: () => ({ width: rect.width, height: rect.height }),
    toJPEG: () => bytes,
    toPNG: () => Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
  }),
};

test('agent visual checks run before capture and before a successful frame can leave the service', async () => {
  let captured = 0;
  const guest = {
    invalidate() {},
    capturePage: async () => {
      captured++;
      return image;
    },
  };
  const before = createBrowserScreenshotService({}, 100, 100, async () => {
    throw new Error('private before capture');
  });
  await assert.rejects(before.capture(guest, true), /private before capture/);
  assert.equal(captured, 0);
  const after = createBrowserScreenshotService({}, 100, 100, async () => async () => {
    throw new Error('private after capture');
  });
  await assert.rejects(after.capture(guest, true), /private after capture/);
  assert.equal(captured, 1);
});

function fixture({
  cdpCapture,
  nativeCapture,
  layout,
  layoutMetrics,
  resize,
  viewport = { width: 320, height: 240, clientWidth: 320, clientHeight: 240 },
} = {}) {
  globalThis.screenshotFixtureImage = image;
  const calls = [];
  const captureParams = [];
  let size = [320, 240];
  let scroll = { x: 0, y: 0 };
  const guest = {
    invalidate() {},
    getZoomFactor: () => 1,
    owner: {
      isDestroyed: () => false,
      getContentSize: () => size,
      setContentSize: (width, height) => {
        calls.push(`resize:${width}x${height}`);
        resize?.(width, height);
        size = [width, height];
      },
    },
    capturePage: async () => {
      calls.push('native');
      return nativeCapture ? nativeCapture() : image;
    },
  };
  const cdp = {
    call: async (_guest, method, params) => {
      if (method === 'Runtime.releaseObject') return {};
      if (method === 'Runtime.evaluate' && params.expression === 'window') {
        return { result: { objectId: 'document-window' } };
      }
      if (method === 'Runtime.callFunctionOn') {
        const position = params.arguments[0].value;
        const bounds = layoutMetrics || { width: 800, height: 600 };
        if (position)
          scroll = {
            x: Math.min(position.x, Math.max(0, bounds.width - viewport.width)),
            y: Math.min(position.y, Math.max(0, bounds.height - viewport.height)),
          };
        return { result: { value: { ...scroll, ...viewport } } };
      }
      if (method === 'Page.captureScreenshot') {
        calls.push('CDP');
        captureParams.push(params);
        return cdpCapture ? cdpCapture() : { data: bytes.toString('base64') };
      }
      if (method === 'Page.getLayoutMetrics') {
        return { cssContentSize: layoutMetrics || { width: 800, height: 600 } };
      }
      assert.equal(method, 'Runtime.evaluate');
      const phase = params.expression === FULL_PAGE_LAYOUT_PREPARE ? 'prepare' : 'restore';
      assert.ok([FULL_PAGE_LAYOUT_PREPARE, FULL_PAGE_LAYOUT_RESTORE].includes(params.expression));
      calls.push(phase);
      return layout ? layout(phase) : {};
    },
  };
  // The fakes answer at once and no test here exercises the full-page deadline,
  // which is wall-clock time: a busy machine must not turn it into a fallback.
  return {
    guest,
    calls,
    captureParams,
    size: () => size,
    service: createBrowserScreenshotService(cdp, Number.POSITIVE_INFINITY, 100),
  };
}

test('an element inside the window is cropped out of one viewport capture', async () => {
  const f = fixture();
  const shot = await f.service.captureElement(
    f.guest,
    false,
    {},
    { x: 100, y: 50, width: 100, height: 50 },
    { viewport: { width: 320, height: 240 }, scroll: { x: 0, y: 0 } }
  );
  assert.equal(shot.partial, false);
  // The image is 2.5x the CSS viewport, so the crop is scaled with it.
  assert.deepEqual({ width: shot.width, height: shot.height }, { width: 250, height: 125 });
  assert.deepEqual(f.calls, ['CDP']);
  assert.equal(f.captureParams[0].clip, undefined);
});

test('a background full-page screenshot stitches viewport pixels without resizing its owner', async () => {
  const f = fixture({
    resize: () => assert.fail('device emulation must not be overridden by a window resize'),
    cdpCapture: () => assert.fail('a full-size CDP bitmap can still contain blank offscreen pixels'),
  });
  const result = await f.service.capture(f.guest, true, { fullPage: true });
  assert.ok(isJpegBytes(result.bytes));
  assert.deepEqual(parseEncodedImageDimensions(result.bytes), { width: 2000, height: 1500 });
  assert.deepEqual([result.width, result.height], [2000, 1500]);
  assert.deepEqual(f.calls, ['prepare', ...Array(9).fill('native'), 'restore']);
  assert.deepEqual(f.size(), [320, 240]);
});

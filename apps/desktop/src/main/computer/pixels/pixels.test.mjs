import assert from 'node:assert/strict';
import test from 'node:test';
import { registerComputerPixels } from '../../host/computer-pixels.ts';
import { acquirePixels } from './acquire.ts';

/** An image that records what is done to it. */
function image(width, height, { empty = false, bytes = Buffer.from('pixels') } = {}) {
  const self = {
    ops: [],
    getSize: () => ({ width, height }),
    isEmpty: () => empty,
    resize(options) {
      const next = image(options.width, options.height, { bytes });
      next.ops = [...self.ops, ['resize', options.width, options.height]];
      return next;
    },
    crop(rect) {
      const next = image(rect.width, rect.height, { bytes });
      next.ops = [...self.ops, ['crop', rect.x, rect.y, rect.width, rect.height]];
      return next;
    },
    toJPEG: (quality) => Buffer.concat([Buffer.from(`jpeg${quality}:`), bytes]),
    toPNG: () => Buffer.concat([Buffer.from('png:'), bytes]),
  };
  return self;
}

const display = (id, index, x, primary = false) => ({
  id,
  index,
  primary,
  geometry: { x, y: 0, width: 2000, height: 1000 },
  scaleFactor: 1,
  pixelSize: { width: 2000, height: 1000 },
});

const ownedWindow = (capturePage) => ({
  geometry: { x: 10, y: 20, width: 800, height: 600 },
  scaleFactor: 1.5,
  pixelSize: { width: 800, height: 600 },
  capturePage,
});

function fakeSources(overrides = {}) {
  const calls = [];
  return {
    calls,
    displays: () => [display('11', 0, 0, true), display('12', 1, 2000)],
    ownedWindow: (id) => (id === 'hwnd:0x1' ? ownedWindow(async () => image(800, 600)) : null),
    displayPixels: async (d, size) => {
      calls.push(['display', d.id, size.width, size.height]);
      return image(size.width, size.height);
    },
    windowPixels: async (id, size) => {
      calls.push(['window', id, size.width, size.height]);
      return image(size.width, size.height);
    },
    screenAccess: () => undefined,
    ...overrides,
  };
}

const request = (extra = {}) => ({ target: { kind: 'display' }, backend: 'screen', maxWidth: 1000, ...extra });

test('a region is cut from the full-resolution capture and answered as the source', async () => {
  const sources = fakeSources();
  const region = { x: 2100, y: 100, width: 400, height: 300 };
  const got = await acquirePixels(
    sources,
    request({ target: { kind: 'display', displayId: '12' }, region, maxWidth: 3840 })
  );
  assert.deepEqual(sources.calls[0], ['display', '12', 2000, 1000]);
  assert.deepEqual(got.image.ops, [['crop', 100, 100, 400, 300]]);
  assert.deepEqual([got.source.x, got.source.y, got.source.width, got.source.height], [2100, 100, 400, 300]);
  await assert.rejects(
    acquirePixels(
      sources,
      request({ target: { kind: 'display', displayId: '12' }, region: { x: 0, y: 0, width: 10, height: 10 } })
    ),
    (error) => error.code === 'invalid_params'
  );
});

function host(sources, callCore) {
  const handlers = new Map();
  const scopes = { admit: (_params, signal) => ({ signal, commit() {} }) };
  registerComputerPixels({ handleRequest: (method, run) => handlers.set(method, run) }, { callCore, sources, scopes });
  return (params) => handlers.get('host/computer/pixels')(params, new AbortController().signal);
}

test('the host method uploads before it answers the blob reference', async () => {
  const puts = [];
  const ask = host(fakeSources(), async (_method, params) => {
    puts.push(params);
    return {};
  });
  const answer = await ask({
    target: { kind: 'display' },
    backend: 'screen',
    maxWidth: 1000,
    format: 'jpeg',
    quality: 60,
  });
  assert.equal(answer.blob.mimeType, 'image/jpeg');
  assert.equal(answer.blob.digest, puts[0].digest);
  assert.equal(answer.blob.byteLength, Buffer.from(puts[0].bytesB64, 'base64').length);
  assert.ok(answer.captureWidth <= 1000);
  assert.deepEqual(answer.source, {
    x: 0,
    y: 0,
    width: 2000,
    height: 1000,
    scaleFactor: 1,
    displayId: '11',
    windowId: null,
  });
  assert.deepEqual(answer.attempts, [{ backend: 'screen', ok: true }]);
  assert.equal(answer.backend, 'screen');
});

import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { attachmentFromFile } from './composer-attachments.ts';

const ORIGINAL_REF = 'a'.repeat(64);

/** `encodeAfterStage`: the resized copy is ready only once an original is on its way. */
function installBrowserImageHarness({
  supportsWebp = true,
  stage = 'ok',
  width = 4_000,
  encodeAfterStage = false,
} = {}) {
  const staged = [];
  const stages = [];
  const firstStage = Promise.withResolvers();
  const stageDeferred = stage === 'hold' ? Promise.withResolvers() : null;
  const dom = new JSDOM('<!doctype html><html><body></body></html>', {
    url: 'https://mixdog.example/',
  });
  const keys = ['window', 'document', 'navigator', 'FileReader', 'Image', 'URL'];
  const previous = new Map(keys.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  const drawCalls = [];
  const events = [];
  let capabilityCalls = 0;
  const originalCreateElement = dom.window.document.createElement.bind(dom.window.document);

  class TestImage {
    naturalWidth = width;
    naturalHeight = 1_000;

    set src(_value) {
      queueMicrotask(() => this.onload?.());
    }
  }

  Object.defineProperty(dom.window, 'mixdogDesktop', {
    configurable: true,
    value: {
      invokeCapability(request) {
        if (request.capability === 'stageAttachmentOriginal') {
          events.push('stage');
          staged.push(request.args[0]);
          firstStage.resolve();
          if (stage === 'each') {
            const answer = Promise.withResolvers();
            stages.push(() => answer.resolve({ value: { originalRef: ORIGINAL_REF } }));
            return answer.promise;
          }
          // A link that cannot carry the original refuses the call.
          if (stage === 'refuse') return Promise.reject(new Error('payload too large for the relay'));
          if (stageDeferred) return stageDeferred.promise;
          return Promise.resolve({ value: { originalRef: ORIGINAL_REF } });
        }
        capabilityCalls += 1;
        throw new Error('browser attachments must not use resizeImage RPC');
      },
    },
  });
  dom.window.document.createElement = (tagName, options) => {
    if (String(tagName).toLowerCase() !== 'canvas') {
      return originalCreateElement(tagName, options);
    }
    return {
      width: 0,
      height: 0,
      getContext: () => ({
        drawImage: (_image, x, y, width, height) => {
          drawCalls.push({ x, y, width, height });
        },
      }),
      toBlob(callback, mimeType) {
        // A browser without WebP encoding hands back another type instead.
        const type = mimeType === 'image/webp' && !supportsWebp ? 'image/png' : mimeType;
        const encoded = () => {
          events.push('encode');
          callback(new dom.window.Blob(['resized'], { type }));
        };
        if (encodeAfterStage) void firstStage.promise.then(encoded);
        else encoded();
      },
    };
  };

  const objectUrl = {
    createObjectURL: () => 'blob:test-image',
    revokeObjectURL: () => {},
  };
  Object.defineProperties(globalThis, {
    window: { configurable: true, value: dom.window },
    document: { configurable: true, value: dom.window.document },
    navigator: { configurable: true, value: dom.window.navigator },
    FileReader: { configurable: true, value: dom.window.FileReader },
    Image: { configurable: true, value: TestImage },
    URL: { configurable: true, value: objectUrl },
  });

  return {
    dom,
    drawCalls,
    events,
    capabilityCalls: () => capabilityCalls,
    staged,
    /** Answers the originals on their way ('each'), oldest first. */
    stages,
    resolveStage: (value = { value: { originalRef: ORIGINAL_REF } }) => stageDeferred?.resolve(value),
    rejectStage: (error) => stageDeferred?.reject(error),
    close() {
      dom.window.close();
      for (const [key, descriptor] of previous) {
        if (descriptor) Object.defineProperty(globalThis, key, descriptor);
        else delete globalThis[key];
      }
    },
  };
}

test('web image attachments resize locally before appearing in the draft', async () => {
  const harness = installBrowserImageHarness();
  try {
    const file = new harness.dom.window.File(['original'], 'mobile.png', {
      type: 'image/png',
    });
    const attachment = await attachmentFromFile(file, { id: 7 });

    assert.deepEqual(harness.drawCalls, [{ x: 0, y: 0, width: 1_568, height: 392 }]);
    assert.equal(harness.capabilityCalls(), 0);
    // Re-encoded as WebP: a lossless PNG screenshot is the largest thing a
    // phone can attach, and WebP keeps alpha at a fraction of the bytes.
    assert.equal(attachment?.mimeType, 'image/webp');
    assert.equal(attachment?.data, 'cmVzaXplZA==');
    assert.equal(
      attachment?.metadataText,
      '[Image: source: mobile.png, 4000x1000, displayed at 1568x392. ' +
        'Multiply coordinates by 2.55 to map to the original image.]'
    );
  } finally {
    harness.close();
  }
});

test('browser image returns immediately while original upload is pending and reports upload failure instead of dropping it', async () => {
  const held = installBrowserImageHarness({ stage: 'hold' });
  try {
    const file = new held.dom.window.File(['original'], 'phone.jpg', { type: 'image/jpeg' });
    const attachment = await attachmentFromFile(file, { id: 7 });
    assert.equal(attachment?.data, 'cmVzaXplZA==');
    assert.equal('originalRef' in attachment, false);
    assert.ok(attachment?.pendingOriginal, 'chip returns with pendingOriginal while upload is still in flight');
    held.resolveStage({ value: { originalRef: ORIGINAL_REF } });
    assert.deepEqual(await attachment.pendingOriginal, {
      originalRef: ORIGINAL_REF,
      originalMimeType: 'image/jpeg',
    });
  } finally {
    held.close();
  }

  const failing = installBrowserImageHarness({ stage: 'hold' });
  try {
    const file = new failing.dom.window.File(['original'], 'big.jpg', { type: 'image/jpeg' });
    const attachment = await attachmentFromFile(file, { id: 8 });
    failing.rejectStage(new Error('relay refused original'));
    assert.deepEqual(await attachment?.pendingOriginal, {
      error: 'big.jpg: relay refused original',
    });
  } finally {
    failing.close();
  }
});

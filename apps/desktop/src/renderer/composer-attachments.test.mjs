import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { attachmentFromFile, remoteAttachmentLimitBytes, remoteAttachmentSizeError } from './composer-attachments.ts';
import { createRelayPayloadLimits } from './remote-shim-payload-limit.ts';
import { relayUplinkCeilingFields } from '../shared/remote-payload-limit.ts';

const ORIGINAL_REF = 'a'.repeat(64);

function installBrowserImageHarness({ supportsWebp = true, stage = 'ok' } = {}) {
  const staged = [];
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
    naturalWidth = 4_000;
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
        events.push('encode');
        // A browser without WebP encoding hands back another type instead.
        const type = mimeType === 'image/webp' && !supportsWebp ? 'image/png' : mimeType;
        callback(new dom.window.Blob(['resized'], { type }));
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

test('a resized phone image also hands its original bytes to the PC once, for the named file', async () => {
  const harness = installBrowserImageHarness();
  try {
    const file = new harness.dom.window.File(['original'], 'KakaoTalk_1.jpg', { type: 'image/jpeg' });
    const attachment = await attachmentFromFile(file, { id: 7 });
    assert.equal(attachment?.data, 'cmVzaXplZA==', 'the model still gets the resized image');
    assert.deepEqual(harness.staged, [{ data: 'b3JpZ2luYWw=', mimeType: 'image/jpeg' }]);
    assert.equal(attachment?.originalRef, ORIGINAL_REF);
    assert.equal(attachment?.originalMimeType, 'image/jpeg');
  } finally {
    harness.close();
  }
});

test('the original of a phone image starts uploading before the resize has encoded', async () => {
  const harness = installBrowserImageHarness();
  try {
    const file = new harness.dom.window.File(['original'], 'KakaoTalk_1.jpg', { type: 'image/jpeg' });
    await attachmentFromFile(file, { id: 7 });
    assert.deepEqual(harness.events, ['stage', 'encode']);
  } finally {
    harness.close();
  }
});

test('an original the link cannot carry falls back to the resized copy without failing the attach', async () => {
  const harness = installBrowserImageHarness({ stage: 'refuse' });
  try {
    const file = new harness.dom.window.File(['original'], 'big.jpg', { type: 'image/jpeg' });
    const attachment = await attachmentFromFile(file, { id: 7 });
    assert.equal(attachment?.data, 'cmVzaXplZA==');
    assert.equal('originalRef' in attachment, false);
  } finally {
    harness.close();
  }
});

test('a browser without WebP encoding still attaches a usable image', async () => {
  const harness = installBrowserImageHarness({ supportsWebp: false });
  try {
    const file = new harness.dom.window.File(['original'], 'mobile.png', {
      type: 'image/png',
    });
    const attachment = await attachmentFromFile(file, { id: 7 });
    assert.equal(attachment?.mimeType, 'image/png');
    assert.equal(attachment?.data, 'cmVzaXplZA==');
  } finally {
    harness.close();
  }
});

test('remote attachment limit derives from the learned uplink ceiling', () => {
  assert.equal(remoteAttachmentLimitBytes(null), null);
  assert.equal(remoteAttachmentLimitBytes(8 * 1024 + 4000), 3000);
  assert.equal(remoteAttachmentSizeError('a.pdf', 1000, null), '');
  assert.equal(remoteAttachmentSizeError('a.pdf', 3000, 8 * 1024 + 4000), '');
  assert.match(remoteAttachmentSizeError('a.pdf', 3001, 8 * 1024 + 4000), /^a\.pdf: .*limit per attachment/);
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

test('a phone image whose original exceeds the relay ceiling attaches the resized copy silently without error', async () => {
  const harness = installBrowserImageHarness();
  const limits = createRelayPayloadLimits({ pending: new Map(), showToast() {} });
  try {
    harness.dom.window.mixdogRemoteServer = 'https://relay.example';
    // 16 KiB binary ceiling -> ~6 KiB raw limit; the 10 KiB original exceeds it,
    // while the 7-byte resized WebP fits easily.
    limits.learnRoutingCaps(relayUplinkCeilingFields({ capacity: 16_384, binary: 16_384, text: 16_384 }));
    const file = new harness.dom.window.File([new Uint8Array(10_000)], 'oversize-original.jpg', {
      type: 'image/jpeg',
    });
    const attachment = await attachmentFromFile(file, { id: 9 });
    assert.equal(attachment?.data, 'cmVzaXplZA==');
    assert.equal(attachment?.originalRef, undefined);
    assert.equal(harness.staged.length, 0, 'over-ceiling original is skipped before staging');
    const pendingOutcome = attachment?.pendingOriginal ? await attachment.pendingOriginal : {};
    assert.deepEqual(pendingOutcome, {}, 'relay ceiling skip stays silent with no error');
  } finally {
    limits.resetLearnedCaps();
    harness.close();
  }
});

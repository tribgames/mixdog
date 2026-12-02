// The RPC still fallback of a generated-media card: stills are revoked on
// replace/unmount, and video/audio clips never pull inline originals over RPC.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://relay.test/' },
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const created = [];
const revoked = [];
URL.createObjectURL = () => {
  const url = `blob:test/still-${created.length}`;
  created.push(url);
  return url;
};
URL.revokeObjectURL = (url) => revoked.push(url);

const { useGeneratedMediaFallback } = await import('./generated-media-fallback.ts');

const deferred = () => {
  let resolve;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
};

async function mountFallback(api, assetId = 'a1', kind = 'image', enabled = true) {
  const result = {};
  const Probe = ({ id, mediaKind, active }) => {
    result.current = useGeneratedMediaFallback(api, id, mediaKind, active);
    return null;
  };
  const root = createRoot(document.getElementById('root'));
  await act(async () => root.render(React.createElement(Probe, { id: assetId, mediaKind: kind, active: enabled })));
  return {
    result,
    root,
    rerender: (id, mediaKind = kind, active = enabled) =>
      act(async () => root.render(React.createElement(Probe, { id, mediaKind, active }))),
  };
}

const stillApi = {
  invokeCapability: async () => ({ value: { base64: 'AAAA', mime: 'image/webp' } }),
};

test('video and audio fallbacks never read original clips over readMediaAsset', async () => {
  created.length = 0;
  revoked.length = 0;
  const reads = [];
  const api = {
    invokeCapability: async ({ capability, args = [] }) => {
      reads.push([capability, args]);
      return { value: { base64: 'AAAA', mime: 'image/webp', downgraded: true } };
    },
  };
  const { result, root, rerender } = await mountFallback(api, 'v1', 'video', true);
  await act(async () => {});
  assert.deepEqual(reads, [['readMediaAsset', ['v1', { variant: 'thumb', allowOriginal: false }]]]);
  assert.equal(result.current.still, '', 'a downgraded reply is not shown as a video poster');
  assert.equal('loadClip' in result.current, false, 'no inline clip loader is exposed');

  reads.length = 0;
  await rerender('s1', 'audio', true);
  await act(async () => {});
  assert.deepEqual(reads, [], 'audio never calls readMediaAsset');
  assert.equal(result.current.still, '');
  await act(async () => root.unmount());
});

test('the still is an object URL over its bytes, revoked on replace and on unmount', async () => {
  created.length = 0;
  revoked.length = 0;
  const { result, root, rerender } = await mountFallback(stillApi);
  await act(async () => {});
  assert.equal(result.current.still, created[0]);
  assert.match(result.current.still, /^blob:/);
  await rerender('a2');
  await act(async () => {});
  assert.deepEqual(revoked, [created[0]]);
  assert.equal(result.current.still, created[1]);
  await act(async () => root.unmount());
  assert.deepEqual(revoked, [created[0], created[1]]);
});

test('a still read that lands after unmount is revoked at once', async () => {
  created.length = 0;
  revoked.length = 0;
  const release = deferred();
  const api = {
    invokeCapability: async () => {
      await release.promise;
      return { value: { base64: 'AAAA', mime: 'image/png' } };
    },
  };
  const { root } = await mountFallback(api);
  await act(async () => root.unmount());
  release.resolve();
  await new Promise((done) => setTimeout(done, 0));
  assert.equal(created.length, 1);
  assert.deepEqual(revoked, created);
});

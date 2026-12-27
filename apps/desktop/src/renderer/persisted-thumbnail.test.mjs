import assert from 'node:assert/strict';
import test from 'node:test';

import {
  createImagePreviewStore,
  deleteSessionImagePreviews,
  memoryPreviewBackend,
  previewKey,
} from './image-preview-store.ts';
import { rememberThumbnail, resetSavedThumbnails } from './persisted-thumbnail.ts';

const png = `data:image/png;base64,${'A'.repeat(40)}`;

test('the saved set is bounded and a deleted session is forgotten', async () => {
  resetSavedThumbnails();
  const store = createImagePreviewStore(memoryPreviewBackend());
  const url = `data:image/png;base64,${'Q'.repeat(100)}`;
  await rememberThumbnail('k', 's', url, { store });
  await store.deleteSession('s');
  await rememberThumbnail('k', 's', url, { store });
  assert.equal(await store.get('k'), undefined, 'already marked saved this run');
  deleteSessionImagePreviews('s');
  await rememberThumbnail('k', 's', url, { store });
  assert.equal(await store.get('k'), url, 'forgotten with its session, saved again');
  for (let i = 0; i < 700; i += 1) await rememberThumbnail(`b${i}`, 'big', `data:image/png;base64,${i}`, { store });
  await store.deleteSession('big');
  await rememberThumbnail('b699', 'big', 'data:image/png;base64,699', { store });
  assert.equal(await store.get('b699'), undefined, 'recent markers are kept');
  await rememberThumbnail('b0', 'big', 'data:image/png;base64,0', { store });
  assert.equal(await store.get('b0'), 'data:image/png;base64,0', 'oldest markers were dropped past the cap');
});

test('neither a downscale nor a file capture can save a thumbnail after session deletion', async () => {
  const { fileSnapshot } = await import('./persisted-thumbnail.ts');
  const backend = memoryPreviewBackend();
  const store = createImagePreviewStore(backend);
  const key = previewKey('gone', 'picture');
  const capture = Promise.withResolvers();
  const started = Promise.withResolvers();
  const small = rememberThumbnail(key, 'gone', 'blob:picture', { store, make: () => capture.promise });
  const page = fileSnapshot(
    'gone',
    { project: '/p', path: 'index.html' },
    {
      statProjectFile: async () => ({ mtimeMs: 1, size: 10 }),
      captureFileSnapshot: async () => {
        started.resolve();
        return { dataUrl: await capture.promise };
      },
    },
    store
  );
  await started.promise;
  deleteSessionImagePreviews('gone');
  capture.resolve(png);
  await Promise.all([small, page]);
  assert.deepEqual(await backend.removeSession('gone'), []);
});

import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, truncate, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  createImagePreviewStore,
  deleteSessionImagePreviews,
  memoryPreviewBackend,
  previewKey,
} from './image-preview-store.ts';
import { createFileSnapshotService } from '../main/file-snapshot.ts';
import { rememberThumbnail, resetSavedThumbnails } from './persisted-thumbnail.ts';

const png = `data:image/png;base64,${'A'.repeat(40)}`;

test('a captured snapshot is kept and restored by a fresh store after a restart', async () => {
  resetSavedThumbnails();
  const backend = memoryPreviewBackend();
  const key = previewKey('sess', 'file|design/mockups/pricing.html');
  await rememberThumbnail(key, 'sess', png, { store: createImagePreviewStore(backend) });
  const restarted = createImagePreviewStore(backend);
  assert.equal(await restarted.get(key), png);
  assert.equal(await restarted.get(previewKey('sess', 'file|other.html')), undefined);
});

test('a non-data source is downscaled before it is kept; a failed capture keeps nothing', async () => {
  resetSavedThumbnails();
  const store = createImagePreviewStore(memoryPreviewBackend());
  await rememberThumbnail('k1', 's', 'blob:x', { store, make: async () => 'data:image/webp;base64,BBBB' });
  assert.equal(await store.get('k1'), 'data:image/webp;base64,BBBB');
  await rememberThumbnail('k2', 's', 'blob:y', {
    store,
    make: async () => {
      throw new Error('tainted');
    },
  });
  assert.equal(await store.get('k2'), undefined);
});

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

test('a file snapshot is saved once per file version and reused; failures fall back quietly', async () => {
  const { fileSnapshot } = await import('./persisted-thumbnail.ts');
  resetSavedThumbnails();
  const store = createImagePreviewStore(memoryPreviewBackend());
  let captures = 0;
  let info = { mtimeMs: 1, size: 10 };
  const api = {
    statProjectFile: async () => info,
    captureFileSnapshot: async () => ({ dataUrl: `data:image/png;base64,S${++captures}`, ...info }),
  };
  const target = { project: '/p', path: 'design/index.html' };
  assert.equal(await fileSnapshot('s', target, api, store), 'data:image/png;base64,S1');
  assert.equal(await fileSnapshot('s', target, api, store), 'data:image/png;base64,S1');
  assert.equal(captures, 1, 'second read came from the store');
  info = { mtimeMs: 2, size: 12 };
  assert.equal(await fileSnapshot('s', target, api, store), 'data:image/png;base64,S2');
  // Unsupported host, wrong type, failing capture: nothing (the card keeps its monogram).
  assert.equal(await fileSnapshot('s', target, { statProjectFile: api.statProjectFile }, store), undefined);
  assert.equal(await fileSnapshot('s', { project: '/p', path: 'a.js' }, api, store), undefined);
  const failing = {
    ...api,
    captureFileSnapshot: async () => {
      throw new Error('This file is too large for a snapshot.');
    },
  };
  info = { mtimeMs: 3, size: 1 };
  assert.equal(await fileSnapshot('s', target, failing, store), undefined);
  assert.equal(await fileSnapshot('s', target, api, store), undefined, 'a refused version is not retried');
});

test('a capture that failed in passing is made on the next look at the same version', async () => {
  const { fileSnapshot } = await import('./persisted-thumbnail.ts');
  resetSavedThumbnails();
  const store = createImagePreviewStore(memoryPreviewBackend());
  const failures = ['The snapshot took too long to render.', 'The connection to the core was lost.'];
  const api = {
    statProjectFile: async () => ({ mtimeMs: 1, size: 10 }),
    captureFileSnapshot: async () => {
      const failure = failures.shift();
      if (failure) throw new Error(failure);
      return { dataUrl: png };
    },
  };
  const look = () => fileSnapshot('s', { project: '/p', path: 'slow.html' }, api, store);
  assert.equal(await look(), undefined);
  assert.equal(await look(), undefined);
  assert.equal(await look(), png);
});

test("the host's refusals of a file are final for that version", async (t) => {
  const { fileSnapshot } = await import('./persisted-thumbnail.ts');
  resetSavedThumbnails();
  const store = createImagePreviewStore(memoryPreviewBackend());
  const root = await mkdtemp(join(tmpdir(), 'thumbnail-refusal-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await writeFile(join(root, 'huge.html'), '');
  await truncate(join(root, 'huge.html'), 64 * 1024 * 1024);
  await mkdir(join(root, 'folder.html'));
  const service = createFileSnapshotService({ confine: join, render: async () => png });
  for (const path of ['huge.html', 'folder.html']) {
    let captures = 0;
    const api = {
      statProjectFile: async () => ({ mtimeMs: 1, size: 10 }),
      captureFileSnapshot: (project, rel) => {
        captures += 1;
        return service.capture(project, rel);
      },
    };
    for (let look = 0; look < 2; look += 1) {
      assert.equal(await fileSnapshot('s', { project: root, path }, api, store), undefined);
    }
    assert.equal(captures, 1, path);
  }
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

test('the failed-snapshot set is bounded: the oldest failure is retried once evicted', async () => {
  const { fileSnapshot } = await import('./persisted-thumbnail.ts');
  resetSavedThumbnails();
  const store = createImagePreviewStore(memoryPreviewBackend());
  let fail = true;
  let captures = 0;
  const api = {
    statProjectFile: async (_project, path) => ({ mtimeMs: 1, size: path.length }),
    captureFileSnapshot: async () => {
      captures += 1;
      if (fail) throw new Error('This file is too large for a snapshot.');
      return { dataUrl: 'data:image/png;base64,OK' };
    },
  };
  for (let index = 0; index <= 512; index += 1) {
    assert.equal(await fileSnapshot('s', { project: '/p', path: `f${index}.html` }, api, store), undefined);
  }
  fail = false;
  captures = 0;
  // The newest failure is still remembered, the oldest was evicted.
  assert.equal(await fileSnapshot('s', { project: '/p', path: 'f512.html' }, api, store), undefined);
  assert.equal(captures, 0);
  assert.equal(await fileSnapshot('s', { project: '/p', path: 'f0.html' }, api, store), 'data:image/png;base64,OK');
  assert.equal(captures, 1);
});

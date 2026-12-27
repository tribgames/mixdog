import assert from 'node:assert/strict';
import test from 'node:test';

import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

import {
  createImagePreviewStore,
  deleteSessionImagePreviews,
  memoryPreviewBackend,
  persistentImagePreviews,
  previewKey,
} from './image-preview-store.ts';
import { MarkdownSessionContext } from './MarkdownLink.tsx';
import { TranscriptRow, loadAttachmentThumbnail } from './transcript-row.tsx';
import { registerImagePreview } from './transcript-metrics.ts';

const url = (n, size = 10) => `data:image/webp;base64,${String(n).repeat(size)}`;

test('deleting a session removes only its entries', async () => {
  const backend = memoryPreviewBackend();
  const store = createImagePreviewStore(backend);
  await store.put('a|1', 'a', url('1'));
  await store.put('b|1', 'b', url('2'));
  await store.deleteSession('a');
  const restarted = createImagePreviewStore(backend);
  assert.equal(await restarted.get('a|1'), undefined);
  assert.equal(await restarted.get('b|1'), url('2'));
});

const renderRow = (session, item) =>
  renderToStaticMarkup(
    React.createElement(
      MarkdownSessionContext.Provider,
      { value: session },
      React.createElement(TranscriptRow, { item })
    )
  );

function stubHost(impl) {
  globalThis.window ??= {};
  const calls = [];
  globalThis.window.mixdogDesktop = {
    readAttachmentThumbnail: (ref) => {
      calls.push(ref);
      return impl(ref);
    },
  };
  return calls;
}

const asIs = async (dataUrl) => dataUrl;

test('a row with an attachmentRef and no live preview fetches the thumbnail and caches it', async () => {
  const calls = stubHost(async () => url('F'));
  const item = {
    kind: 'user',
    id: 'u-f',
    text: 'hi',
    images: [{ id: 1, bytes: 4, name: 'f.png', attachmentRef: 'ref-f' }],
  };
  assert.doesNotMatch(renderRow('chat-f', item), /<img/);
  assert.equal(await loadAttachmentThumbnail('chat-f', 'ref-f', asIs), url('F'));
  assert.deepEqual(calls, ['ref-f']);
  assert.equal(persistentImagePreviews.peek(previewKey('chat-f', 'attachment:ref-f')), url('F'));
  assert.match(renderRow('chat-f', item), new RegExp(`<img[^>]+src="${url('F')}"`));
});

test('a thumbnail arriving after deletion cannot put the picture back in storage', async () => {
  const requested = Promise.withResolvers();
  const pending = Promise.withResolvers();
  stubHost(() => {
    requested.resolve();
    return pending.promise;
  });
  const picture = loadAttachmentThumbnail('gone', 'pic', asIs);
  await requested.promise;
  deleteSessionImagePreviews('gone');
  pending.resolve(url('L'));
  await picture;
  assert.equal(await persistentImagePreviews.get(previewKey('gone', 'attachment:pic')), undefined);
});

test('a failed host call is retried once the host answers again', async () => {
  let down = true;
  const calls = stubHost(async () => {
    if (down) throw new Error('host unreachable');
    return url('R');
  });
  assert.equal(await loadAttachmentThumbnail('chat-r', 'ref-r', asIs), undefined);
  down = false;
  assert.equal(await loadAttachmentThumbnail('chat-r', 'ref-r', asIs), url('R'));
  assert.deepEqual(calls, ['ref-r', 'ref-r']);
});

test('eviction and session deletion see what other windows wrote', async () => {
  const entry = url('x').length;
  const backend = memoryPreviewBackend();
  const a = createImagePreviewStore(backend, entry * 2 + 1);
  const b = createImagePreviewStore(backend, entry * 2 + 1);
  await a.put('a1', 'sa', url('1'));
  await b.put('b1', 'sb', url('2'));
  await a.put('a2', 'sa', url('3'));
  const fresh = createImagePreviewStore(backend);
  assert.equal(await fresh.get('a1'), undefined, 'the shared cap evicted the oldest across windows');
  assert.equal(await fresh.get('b1'), url('2'));
  await a.deleteSession('sb');
  assert.equal(
    await createImagePreviewStore(backend).get('b1'),
    undefined,
    'a session delete reaches entries another window wrote'
  );
});

test('two chats whose first attachments share id 1 and size each show their own picture', () => {
  registerImagePreview('sub-a', 1, 4, 'data:image/png;base64,AAAA');
  registerImagePreview('sub-b', 1, 4, 'data:image/png;base64,BBBB');
  const markup = (session, id) =>
    renderToStaticMarkup(
      React.createElement(
        MarkdownSessionContext.Provider,
        { value: session },
        React.createElement(TranscriptRow, {
          item: { kind: 'user', id, text: 'hi', images: [{ id: 1, bytes: 4, name: 'p.png' }] },
        })
      )
    );
  globalThis.window ??= {};
  assert.match(markup('chat-a', 'sub-a'), /src="data:image\/png;base64,AAAA"/);
  assert.match(markup('chat-b', 'pending:sub-b'), /src="data:image\/png;base64,BBBB"/);
  assert.doesNotMatch(markup('chat-c', 'sub-c'), /<img/, 'an unrelated message resolves nothing');
});

test('deleting a session clears this window even when another window already deleted the records', async () => {
  const backend = memoryPreviewBackend();
  const a = createImagePreviewStore(backend);
  const b = createImagePreviewStore(backend);
  await a.put('s|1', 's', url('1'));
  await b.deleteSession('s');
  assert.equal(a.peek('s|1'), url('1'));
  await a.deleteSession('s');
  assert.equal(a.peek('s|1'), undefined);
  assert.equal(await a.get('s|1'), undefined);
});

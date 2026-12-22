// Pictures of a conversation that could not be had at first: which come back, on what, and which stay an icon.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { AttachmentCard } from './attachment-card.tsx';
import { MarkdownLocalImage } from './markdown-local-image.tsx';
import { MarkdownProjectContext, MarkdownSessionContext } from './MarkdownLink.tsx';
import { SurfaceActiveContext } from './surface-activity.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { ReturnedAttachments } from './transcript-attachments.tsx';
import { TranscriptArtifacts } from './transcript-artifacts-ui.tsx';

const PROJECT = 'C:/work';
const REF = 'a'.repeat(64);
const picture = 'data:image/webp;base64,AAAA';
const h = React.createElement;
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

/** A window on a core whose link and folder watch the test drives. `replays`: a new listener is told the link's state at
 *  once, as on a paired device. */
function host(t, api, { replays = false } = {}) {
  const view = installTestDom(t, { rootId: 'root', expose: ['navigator'] });
  // jsdom decodes nothing; a picture asked for here is one that decodes.
  const image = class {
    naturalWidth = 10;
    naturalHeight = 10;
    set src(_) {
      queueMicrotask(() => this.onload());
    }
  };
  const previous = globalThis.Image;
  globalThis.Image = image;
  t.after(() => {
    globalThis.Image = previous;
  });
  const pushes = new Set();
  let status = 'ready';
  const changes = new Set();
  const watches = new Map();
  view.window.mixdogDesktop = {
    sections: {
      core: async () => true,
      snapshot: async () => ({ status: 'ready', entries: [] }),
      subscribe: (listener) => {
        pushes.add(listener);
        if (replays) {
          listener({ kind: 'replace', stage: 'commit' });
          listener({ kind: 'status', status });
        }
        return () => pushes.delete(listener);
      },
      subscribeFsChanged: (listener) => {
        changes.add(listener);
        return () => changes.delete(listener);
      },
      call: async (method, params) => {
        if (method === 'fs/watch') watches.set(params.watchId, params.path);
        else watches.delete(params.watchId);
        return {};
      },
    },
    resolveLocalPaths: async ([absolutePath]) => [
      { absolutePath, dir: false, projectPath: PROJECT, relPath: absolutePath.slice(PROJECT.length + 1) },
    ],
    statProjectFile: async () => ({ mtimeMs: 1, size: 9 }),
    ...api,
  };
  let active = true;
  let node = null;
  const render = () =>
    act(async () =>
      view.root.render(
        h(
          SurfaceActiveContext.Provider,
          { value: active },
          h(
            MarkdownProjectContext.Provider,
            { value: PROJECT },
            h(MarkdownSessionContext.Provider, { value: t.name }, node)
          )
        )
      )
    );
  const push = (value) => {
    if (value.kind === 'status') status = value.status;
    for (const listener of [...pushes]) listener(value);
  };
  return {
    ...view,
    watches,
    show: async (next) => {
      node = next;
      await render();
      await settle();
    },
    reconnect: async () => {
      await act(async () => {
        push({ kind: 'status', status: 'reconnecting' });
        push({ kind: 'status', status: 'ready' });
        push({ kind: 'replace', stage: 'commit' });
        push({ kind: 'status', status: 'ready' });
      });
      await settle();
    },
    changed: async (...paths) => {
      await act(async () => {
        for (const watchId of watches.keys()) {
          for (const listener of [...changes])
            listener({ watchId, changedPaths: paths.map((path) => `${PROJECT}/${path}`), kind: 'changed' });
        }
      });
      await settle();
    },
    leaveAndReturn: async () => {
      active = false;
      await render();
      active = true;
      await render();
      await settle();
    },
    fail: (selector) =>
      act(async () => view.document.querySelector(selector).dispatchEvent(new view.window.Event('error'))),
    src: (selector) => view.document.querySelector(selector)?.getAttribute('src') ?? null,
  };
}

const lost = () => Object.assign(new Error('The connection to the core was lost.'), { code: 'CONNECTION_LOST' });
const attachment = { id: REF, attachmentRef: REF, kind: 'image', name: 'shot.png', mimeType: 'image/png', size: 9 };
const card = '.attachment-card img';

test('a sent picture whose read the lost connection cut off is read again when the connection is back', async (t) => {
  let down = true;
  let reads = 0;
  const f = host(t, {
    readAttachmentThumbnail: async () => {
      reads += 1;
      if (down) throw lost();
      return picture;
    },
  });
  await f.show(h(ReturnedAttachments, { records: [attachment] }));
  assert.equal(f.src(card), null);
  assert.equal(reads, 1);
  down = false;
  await f.reconnect();
  assert.equal(f.src(card), picture);
  assert.equal(reads, 2, 'one reconnect, one read');
  await f.reconnect();
  assert.equal(reads, 2, 'a shown picture is not read again');
});

test('a sent picture the core had no answer for is asked for again when its card is shown again, three times at most', async (t) => {
  let reads = 0;
  let answer = null;
  const f = host(t, {
    readAttachmentThumbnail: async () => {
      reads += 1;
      return answer;
    },
  });
  const cards = h(ReturnedAttachments, { records: [attachment] });
  await f.show(cards);
  answer = picture;
  await f.show(null);
  await f.show(cards);
  assert.equal(f.src(card), picture, 'its decoder was busy the first time');

  answer = null;
  reads = 0;
  const gone = h(ReturnedAttachments, { records: [{ ...attachment, id: 'b'.repeat(64) }] });
  for (let visit = 0; visit < 5; visit += 1) {
    await f.show(null);
    await f.show(gone);
  }
  assert.equal(reads, 3);
  assert.ok(f.document.querySelector('.attachment-card.image .attachment-card-body'), 'it stays an icon');
});

test('an attached picture that does not decode is an icon card, and the next one is drawn', async (t) => {
  const f = host(t, {});
  const of = (imageUrl) => h(AttachmentCard, { kind: 'image', name: 'odd.png', imageUrl, onOpen() {} });
  await f.show(of('data:image/png;base64,ODD'));
  await f.fail(card);
  assert.equal(f.src(card), null);
  assert.ok(f.document.querySelector('.attachment-card.image:not(.thumb) .attachment-card-body svg'));
  await f.show(of(picture));
  assert.equal(f.src(card), picture);
});

const generated = (assetId, kind, output) => ({
  kind: 'tool',
  name: 'media',
  args: { action: 'generate', kind },
  result: { ok: true, assetId, output },
});
const frame = '.transcript-artifact-frame img';

test('a generated picture the core could not serve is asked for again when the connection is back', async (t) => {
  const f = host(t, { mediaUrl: (id, variant) => `mixdog-media://asset/${id}?variant=${variant}` });
  await f.show(h(TranscriptArtifacts, { items: [generated('pic-1', 'image', 'C:/media/pic.png')] }));
  assert.equal(f.src(frame), 'mixdog-media://asset/pic-1?variant=display');
  await f.fail(frame);
  assert.equal(f.src(frame), 'mixdog-media://asset/pic-1?variant=original');
  await f.fail(frame);
  assert.equal(f.src(frame), null);
  await f.reconnect();
  assert.equal(f.src(frame), 'mixdog-media://asset/pic-1?variant=display');
});

test('a generated clip shown before its poster was made gets the poster once the core has made it', async (t) => {
  const { createObjectURL, revokeObjectURL } = URL;
  URL.createObjectURL = () => 'blob:poster';
  URL.revokeObjectURL = () => undefined;
  t.after(() => Object.assign(URL, { createObjectURL, revokeObjectURL }));
  const made = Promise.withResolvers();
  const asked = [];
  const f = host(t, {
    mediaUrl: (id, variant) => `mixdog-media://asset/${id}?variant=${variant}`,
    invokeCapability: async (request) => {
      asked.push(request);
      return made.promise;
    },
  });
  await f.show(h(TranscriptArtifacts, { items: [generated('clip-1', 'video', 'C:/media/clip.mp4')] }));
  assert.deepEqual(asked, [], 'a poster that is there costs no read');
  await f.fail(frame);
  assert.equal(f.src(frame), null);
  assert.equal(asked.length, 1);
  made.resolve({ value: { base64: 'AAAA', mime: 'image/webp' } });
  await settle();
  assert.equal(f.src(frame), 'blob:poster');
});

const written = (path) => ({
  kind: 'tool',
  name: 'office',
  args: { action: 'create' },
  result: { ok: true, artifacts: [{ path, operation: 'create' }] },
});
const page = '.transcript-artifact-thumb img';

test("a document's first page is asked for again after a reconnect, a change of that file and a return to the conversation", async (t) => {
  const { createObjectURL, revokeObjectURL } = URL;
  URL.createObjectURL = () => 'blob:page';
  URL.revokeObjectURL = () => undefined;
  t.after(() => Object.assign(URL, { createObjectURL, revokeObjectURL }));
  let fails = true;
  let asks = 0;
  const f = host(t, {
    previewDocumentPages: async () => {
      asks += 1;
      if (fails) throw lost();
      return { pageCount: 1, pages: [{ page: 1, mime: 'image/png', base64: 'AAAA' }] };
    },
  });
  const recoveries = {
    reconnect: () => f.reconnect(),
    'its file changed': () => f.changed('out/deck.pptx'),
    'shown again': () => f.leaveAndReturn(),
  };
  for (const [name, recover] of Object.entries(recoveries)) {
    fails = true;
    asks = 0;
    await f.show(null);
    await f.show(h(TranscriptArtifacts, { items: [written('C:/work/out/deck.pptx')] }));
    assert.equal(f.src(page), null, name);
    await f.changed('out/other.txt');
    assert.equal(asks, 1, `${name}: another file's change asks nothing`);
    fails = false;
    await recover();
    assert.equal(f.src(page), 'blob:page', name);
    assert.equal(asks, 2, name);
    assert.equal(f.watches.size, 0, `${name}: a shown page watches nothing`);
  }
});

test('a deleted document stays quiet through a look for it that finds nothing', async (t) => {
  const f = host(t, { resolveLocalPaths: async () => [] });
  await f.show(h(TranscriptArtifacts, { items: [written('C:/work/gone.pdf')] }));
  const text = () => f.document.querySelector('.transcript-artifact-file').textContent;
  const before = text();
  assert.equal(f.document.querySelector('.transcript-artifact-thumb').dataset.thumb, 'missing');
  const seen = [];
  const observer = new f.window.MutationObserver(() => seen.push(text()));
  observer.observe(f.document.body, { childList: true, subtree: true, characterData: true });
  await f.reconnect();
  observer.disconnect();
  assert.equal(text(), before);
  assert.deepEqual(seen, []);
});

test('an image a reply shows before its file is written appears once the file is there', async (t) => {
  let there = false;
  const f = host(t, {
    listProjects: async () => [],
    searchProjectFiles: async () => [],
    resolveLocalPaths: async () => [],
    statProjectFile: async () => {
      if (!there) throw Object.assign(new Error('ENOENT'), { code: 'ENOENT' });
      return { mtimeMs: 1, size: 9 };
    },
    previewProjectFile: async (_project, path) => ({ url: `mixdog-media://preview/1/${path}`, kind: 'image' }),
  });
  await f.show(h(MarkdownLocalImage, { 'data-src': 'out/chart.png' }, h('a', { href: 'out/chart.png' }, 'chart')));
  assert.ok(f.document.querySelector('a'), 'its link stands there');
  there = true;
  await f.changed('out/chart.png');
  assert.equal(f.src('.markdown-local-image img'), 'mixdog-media://preview/1/out/chart.png');
});

test('a picture that broke while its file was half written is read again under its next version', async (t) => {
  let version = 1;
  const f = host(t, {
    previewProjectFile: async (_project, path) => ({ url: `mixdog-media://preview/${version}/${path}`, kind: 'image' }),
  });
  const patch = '*** Begin Patch\n*** Update File: out/logo.svg\n*** End Patch';
  await f.show(
    h(
      'div',
      null,
      h(MarkdownLocalImage, { 'data-src': 'out/chart.png' }, h('a', null, 'chart')),
      h(TranscriptArtifacts, { items: [{ kind: 'tool', name: 'apply_patch', args: { patch }, result: 'ok' }] })
    )
  );
  const inline = '.markdown-local-image img';
  assert.equal(f.src(frame), 'mixdog-media://preview/1/out/logo.svg');
  await f.fail(inline);
  await f.fail(frame);
  assert.deepEqual([f.src(inline), f.src(frame)], [null, null]);
  version = 2;
  await f.changed('out/chart.png', 'out/logo.svg');
  assert.equal(f.src(inline), 'mixdog-media://preview/2/out/chart.png');
  assert.equal(f.src(frame), 'mixdog-media://preview/2/out/logo.svg');
});

// A paired device tells a new listener the link's state at once: where it stands, not a return.
test('a sent picture that failed on a paired device waits for a real return of the connection', async (t) => {
  let reads = 0;
  const readAttachmentThumbnail = async () => {
    reads += 1;
    throw lost();
  };
  const f = host(t, { readAttachmentThumbnail }, { replays: true });
  await f.show(h(ReturnedAttachments, { records: [{ ...attachment, id: 'c'.repeat(64) }] }));
  assert.equal(reads, 1);
  await f.reconnect();
  assert.equal(reads, 2);
});

test('a broken generated picture on a paired device stays an icon until a real return of the connection', async (t) => {
  const mediaUrl = (id, variant) => `mixdog-media://asset/${id}?variant=${variant}`;
  const f = host(t, { mediaUrl }, { replays: true });
  await f.show(h(TranscriptArtifacts, { items: [generated('pic-2', 'image', 'C:/media/pic.png')] }));
  await f.fail(frame);
  await f.fail(frame);
  await settle();
  assert.equal(f.src(frame), null);
  await f.reconnect();
  assert.equal(f.src(frame), 'mixdog-media://asset/pic-2?variant=display');
});

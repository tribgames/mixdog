// Pictures of a conversation that could not be had at first: which come back, on what, and which stay an icon.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { MarkdownLocalImage } from './markdown-local-image.tsx';
import { MarkdownProjectContext, MarkdownSessionContext } from './MarkdownLink.tsx';
import { SurfaceActiveContext } from './surface-activity.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { ReturnedAttachments } from './transcript-attachments.tsx';

const PROJECT = 'C:/work';
const REF = 'a'.repeat(64);
const picture = 'data:image/webp;base64,AAAA';
const h = React.createElement;
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

/** A window on a core whose link and folder watch the test drives. `replays`: a new listener is told the link's state at
 *  once, as on a paired device. */
function host(t, api, { replays = false } = {}) {
  const view = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator'],
    globals: {
      // jsdom decodes nothing; a picture asked for here is one that decodes.
      Image: class {
        naturalWidth = 10;
        naturalHeight = 10;
        set src(_) {
          queueMicrotask(() => this.onload());
        }
      },
    },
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

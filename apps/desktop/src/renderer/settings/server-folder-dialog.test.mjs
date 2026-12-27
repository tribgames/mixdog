import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { footButton } from '../test-support/parts.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { ServerFolderDialog } from './connection-dialogs.tsx';

const DOM = { rootId: 'root', expose: ['HTMLElement', 'Node', 'KeyboardEvent', 'Event'] };

const TREE = {
  '/home/me': {
    entries: [
      { name: 'demo', git: true },
      { name: 'notes', git: false },
    ],
  },
  '/home/me/demo': { entries: [{ name: 'src', git: false }] },
  '/home/me/notes': { entries: [] },
  '/home': { entries: [{ name: 'me', git: false }] },
  '/': { entries: [{ name: 'home', git: false }] },
};

/** A server whose listing is TREE; '' is the home. Every request is recorded. */
function fakeServer() {
  const asked = [];
  const list = async (path) => {
    asked.push(path);
    const at = path === '' ? '/home/me' : path;
    if (!TREE[at]) throw new Error('ENOENT');
    return { path: at, entries: TREE[at].entries, truncated: false };
  };
  return { asked, list };
}

const settle = () =>
  act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
const rows = (document) => [...document.querySelectorAll('.conn-list .conn-row')];
const rowNamed = (document, name) => rows(document).find((row) => row.querySelector('b').textContent === name);
const pathField = (document) => document.querySelector('.mx-dialog-card input');

async function mountPicker(t, extra = {}) {
  const dom = installTestDom(t, DOM);
  const server = fakeServer();
  const selected = [];
  const closed = [];
  await act(async () =>
    dom.root.render(
      React.createElement(ServerFolderDialog, {
        serverName: 'My VPS',
        list: server.list,
        onSelect: (path) => selected.push(path),
        onClose: () => closed.push(true),
        ...extra,
      })
    )
  );
  await settle();
  return { ...dom, ...server, selected, closed };
}

test('D1: a folder row enters it, ".." goes up, and Choose returns the listed server path', async (t) => {
  const { document, asked, selected } = await mountPicker(t);
  await act(async () => rowNamed(document, 'demo').click());
  await settle();
  assert.deepEqual(asked, ['', '/home/me/demo']);
  assert.equal(pathField(document).value, '/home/me/demo');
  await act(async () => rowNamed(document, '..').click());
  await settle();
  assert.equal(pathField(document).value, '/home/me');
  await act(async () => rowNamed(document, 'notes').click());
  await settle();
  assert.equal(document.querySelector('.conn-field-msg').textContent, 'No folders');
  await act(async () => footButton('Choose').click());
  assert.deepEqual(selected, ['/home/me/notes']);
});

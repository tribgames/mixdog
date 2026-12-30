import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { dialogTitled, rowTitled } from './test-support/parts.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: ['HTMLElement', 'Element', 'Node', 'navigator'],
});
test.after(restore);
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);

const { createRoot } = await import('react-dom/client');
const { ProjectListSection } = await import('./ProjectListSection.tsx');

const { ProjectAddDialogHost } = await import('./ProjectAddDialogHost.tsx');

// The Projects panel action and the host are wired like the app shell does.
function Harness({ onChooseFolder, onCreateProject }) {
  const ref = React.useRef(null);
  return React.createElement(
    React.Fragment,
    null,
    React.createElement(ProjectListSection, {
      projects: [],
      selectedProjectPath: '',
      onAddProject: () => ref.current.open(),
      onRename() {},
      onRemove() {},
    }),
    React.createElement(ProjectAddDialogHost, { ref, projects: [], onChooseFolder, onCreateProject })
  );
}

const button = (name) => [...document.querySelectorAll('button')].find((b) => b.textContent.trim() === name);

async function addFlow(t, connection) {
  const chosen = [];
  const created = [];
  const listed = [];
  window.mixdogDesktop = {
    ...(connection ? { connection } : {}),
    listServerDirectories: async (path) => {
      listed.push(path);
      return path === ''
        ? { path: '/root', entries: [{ name: 'demo', git: true }], truncated: false }
        : { path, entries: [], truncated: false };
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  await act(async () =>
    root.render(
      React.createElement(Harness, {
        onChooseFolder: async () => {
          chosen.push(true);
          return '/c/native';
        },
        onCreateProject: async (path, name) => created.push([path, name]),
      })
    )
  );
  await act(async () => document.querySelector('.projects-add').click());
  await waitFor(() => button('Browse…'));
  return { chosen, created, listed };
}

test('Add project in a server window picks the folder on the server, not with the native chooser', async (t) => {
  const { chosen, created, listed } = await addFlow(t, { id: 'vps', kind: 'ssh', name: 'My VPS' });
  await act(async () => button('Browse…').click());
  await waitFor(() => document.querySelector('.conn-list .conn-row'));
  assert.deepEqual(chosen, [], 'the native chooser is never opened');
  assert.deepEqual(listed, ['']);
  assert.equal(
    dialogTitled('Choose a Mixdog project folder').querySelector('.mx-dialog-text').textContent,
    'These folders are on My VPS.'
  );
  const demo = [...document.querySelectorAll('.conn-list .conn-row')].find((row) => row.textContent.startsWith('demo'));
  await act(async () => demo.click());
  await waitFor(() => listed.length === 2 && button('Choose') && !button('Choose').disabled);
  await act(async () => button('Choose').click());
  assert.equal(dialogTitled('Choose a Mixdog project folder'), null, 'the server dialog closes once chosen');
  assert.equal(rowTitled('Folder', dialogTitled('Add project')).querySelector('input').value, '/root/demo');
  await act(async () => button('Add').click());
  await waitFor(() => created.length > 0);
  assert.deepEqual(created, [['/root/demo', 'demo']]);
});

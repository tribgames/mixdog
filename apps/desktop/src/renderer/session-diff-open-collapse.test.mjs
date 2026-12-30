import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { SessionDiffPane } from './SessionDiffPane.tsx';
import { PHONE_UA } from './test-support/phone-pane-dom.mjs';

const h = React.createElement;
const OUTSIDE = 'C:/Temp/outside/outside-note.txt';
const patchFor = (path) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-a\n+b\n`;

const FILES = [
  { path: 'note.txt', status: 'M', additions: 1, deletions: 1 },
  { path: 'gone.txt', status: 'D', additions: 0, deletions: 1 },
  { path: OUTSIDE, status: 'A', additions: 1, deletions: 0 },
];

/** `listed()`: the files the session's diff answers with at each read. */
async function mount(t, sessionId, extra = {}, { phone = false, listed = () => FILES } = {}) {
  const { dom, document, root } = installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent'],
    rootId: 'root',
  });
  if (phone) {
    Object.defineProperty(dom.window.navigator, 'userAgent', { configurable: true, get: () => PHONE_UA });
    document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  }
  dom.window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request.capability !== 'getSessionReviewDiff') return { value: null };
      const files = listed();
      return {
        value: {
          supported: true,
          authoritative: true,
          complete: true,
          files,
          patch: files.map((file) => patchFor(file.path)).join(''),
        },
      };
    },
  };
  await act(async () => root.render(h(SessionDiffPane, { sessionId, active: true, onClose() {}, ...extra })));
  await waitFor(() => document.querySelectorAll('.session-diff-section .session-diff-open').length === listed().length);
  const section = (path) =>
    [...document.querySelectorAll('.session-diff-section')].find((s) => s.dataset.sessionDiffPath === path);
  return { document, section };
}

test('the open button opens in-project and outside files; deleted files are disabled', async (t) => {
  const opened = [];
  const view = await mount(t, 'sd-open', { onOpenFile: (path) => opened.push(path) });
  assert.equal(view.document.querySelector('.side-file-status-row'), null, 'the Changes view draws no editor footer');
  const click = (el) => act(async () => el.click());
  await click(view.section('note.txt').querySelector('.session-diff-open'));
  await click(view.section(OUTSIDE).querySelector('.session-diff-open'));
  assert.deepEqual(opened, ['note.txt', OUTSIDE]);
  const gone = view.section('gone.txt');
  assert.equal(gone.querySelector('.session-diff-open').disabled, true);
  assert.equal(gone.querySelector('.session-diff-open').dataset.tooltip, 'Deleted files cannot be opened');
  await click(gone.querySelector('.session-diff-open'));
  assert.equal(opened.length, 2);
});

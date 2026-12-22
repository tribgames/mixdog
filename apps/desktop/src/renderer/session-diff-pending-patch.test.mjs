import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { SessionDiffPane } from './SessionDiffPane.tsx';

const h = React.createElement;
const patchFor = (path, body) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n${body}`;
// Landed file patches are announced in one batch per 100ms.
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 150)));

test('the list is drawn while the files’ patches are read; each diff lands in its own section', async (t) => {
  const { dom, document, root } = installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent'],
    rootId: 'root',
  });
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const reply = {
    supported: true,
    authoritative: true,
    complete: true,
    files: [
      { path: 'first.txt', status: 'M', additions: 40, deletions: 1, patchOmitted: true, reason: 'too_large' },
      { path: 'second.txt', status: 'M', additions: 40, deletions: 1, patchOmitted: true, reason: 'too_large' },
    ],
    patch: '',
  };
  dom.window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request.capability === 'getSessionReviewDiff') return { value: reply };
      if (request.capability === 'getSessionReviewFilePatch') {
        await gate;
        const [file] = request.args;
        return { value: { supported: true, path: file, patch: patchFor(file, `-a\n+lazy ${file}\n`) } };
      }
      return { value: null };
    },
  };
  await act(async () => root.render(h(SessionDiffPane, { sessionId: 'sd-hold', active: true, onClose() {} })));
  await settle();
  await settle();
  // Reads are in flight: the list is already there, each file saying so.
  assert.equal(document.querySelector('.initial-surface'), null);
  const pending = [...document.querySelectorAll('.session-diff-section')];
  assert.deepEqual(
    pending.map((section) => section.dataset.sessionDiffPath),
    ['first.txt', 'second.txt']
  );
  for (const section of pending) assert.match(section.textContent, /Loading diff…/);
  // Each holds the room of its header, its 41 changed lines and the unchanged ones around them.
  for (const section of pending) assert.equal(section.style.minHeight, `${34 + (41 + 6) * 19}px`);
  release();
  await settle();
  await settle();
  const sections = [...document.querySelectorAll('.session-diff-section')];
  assert.equal(sections.length, 2);
  for (const section of sections) {
    assert.match(section.textContent, /lazy /);
    assert.equal(section.textContent.includes('Loading diff…'), false);
    assert.equal(section.style.minHeight, '', 'the diff has its own height');
  }
});

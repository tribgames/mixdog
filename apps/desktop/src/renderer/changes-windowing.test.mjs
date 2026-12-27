import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { SessionDiffPane } from './SessionDiffPane.tsx';
import { setSessionChangesSource } from './session-changes-store.ts';

const h = React.createElement;
const patchFor = (path) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-a\n+b\n`;
// Landed file patches are announced in one batch per 100ms.
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 150)));
const dom = (t) =>
  installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent', 'KeyboardEvent'],
    rootId: 'root',
  });
const spacerHeight = (scope) =>
  [...scope.querySelectorAll('[data-scm-spacer]')].reduce(
    (sum, spacer) => sum + Number.parseFloat(spacer.style.height),
    0
  );

// ── The Changes dock ────────────────────────────────────────────────────

async function mountPane(t, count, sessionId) {
  const view = dom(t);
  const cwd = `C:/${sessionId}`;
  const paths = Array.from({ length: count }, (_, index) => `src/f${index}.ts`);
  const batches = [];
  view.window.mixdogDesktop = {
    gitReview: async () => ({
      repository: true,
      root: cwd,
      base: 'HEAD',
      files: paths.map((path) => ({ path, status: 'M', additions: 1, deletions: 1, untracked: false })),
    }),
    gitReviewDiffs: async (_cwd, files) => {
      batches.push(files.map((file) => file.path));
      return { patches: files.map((file) => ({ path: file.path, patch: patchFor(file.path) })), omitted: [] };
    },
    invokeCapability: async () => ({ value: null }),
  };
  setSessionChangesSource('uncommitted');
  await act(async () => view.root.render(h(SessionDiffPane, { sessionId, cwd, active: true, onClose() {} })));
  await settle();
  const stack = () => view.document.querySelector('.session-diff-stack');
  const sections = () => [...view.document.querySelectorAll('.session-diff-section')];
  const scrollTo = (top) =>
    act(() => {
      stack().scrollTop = top;
      stack().dispatchEvent(new view.window.Event('scroll'));
    });
  return { view, paths, batches, stack, sections, scrollTo };
}

test('the Changes stack mounts only the sections near its viewport, whatever the file count', async (t) => {
  const mounted = [];
  for (const count of [300, 9000]) {
    await t.test(`${count} files`, async (st) => {
      const { stack, sections } = await mountPane(st, count, `stack-${count}`);
      mounted.push(sections().length);
      assert.ok(sections().length < 100, `${count} files mount a window, not every section`);
      assert.equal(stack().getAttribute('role'), 'list');
      assert.equal(sections()[0].getAttribute('aria-setsize'), String(count));
      // The unmounted files keep their height: the scroll extent covers the list.
      assert.ok(spacerHeight(stack()) >= (count - sections().length) * 34);
    });
  }
  assert.equal(mounted[0], mounted[1], 'the mounted sections do not grow with the file count');
});

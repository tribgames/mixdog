// While the diff loads, the pane shows its own Loading shell with working
// controls and exactly one header: no readiness cover, no second header row in
// the dock.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { ReadyGitDiffPane } from './app-shell-components.tsx';

const h = React.createElement;

test('an oversized diff collapses behind Show anyway and resets when another file is selected', async (t) => {
  const { dom, root } = installTestDom(t, {
    html: '<!doctype html><body><main id="root"></main></body>',
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent'],
    rootId: 'root',
  });
  const longLinePatch = `diff --git a/big.js b/big.js\n--- a/big.js\n+++ b/big.js\n@@ -1,1 +1,1 @@\n-old\n+${'x'.repeat(1_048_577)}\n`;
  const manyLinesPatch = `diff --git a/many.js b/many.js\n--- a/many.js\n+++ b/many.js\n@@ -0,0 +1,15001 @@\n${'+line\n'.repeat(15_001)}`;
  dom.window.mixdogDesktop = {
    gitDiff: async (_cwd, rel) => (rel === 'many.js' ? manyLinesPatch : longLinePatch),
  };
  const firstSelection = { kind: 'diff', project: 'C:/proj', source: 'unstaged', rel: 'big.js' };
  await act(async () => root.render(h(ReadyGitDiffPane, { selection: firstSelection, active: true, onClose() {} })));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

  const container = dom.window.document.getElementById('root');
  const collapsed = container.querySelector('.session-diff-too-large');
  assert.ok(collapsed, 'oversized diff renders collapsed notice');
  assert.match(collapsed.textContent, /This diff is too large to display by default\./);
  assert.equal(container.querySelectorAll('.workspace-git-diff-hunk').length, 0);

  const showAnyway = [...container.querySelectorAll('button')].find((button) =>
    button.textContent.includes('Show anyway')
  );
  assert.ok(showAnyway, 'Show anyway action is present');
  await act(async () => showAnyway.click());
  assert.equal(container.querySelector('.session-diff-too-large'), null);
  assert.equal(container.querySelectorAll('.workspace-git-diff-hunk').length, 1);

  const secondSelection = { kind: 'diff', project: 'C:/proj', source: 'unstaged', rel: 'many.js' };
  await act(async () => root.render(h(ReadyGitDiffPane, { selection: secondSelection, active: true, onClose() {} })));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.ok(container.querySelector('.session-diff-too-large'), 'switching to another large file collapses again');
  assert.equal(container.querySelectorAll('.workspace-git-diff-hunk').length, 0);
});

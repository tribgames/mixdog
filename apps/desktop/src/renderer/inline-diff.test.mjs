import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { SessionDiffPane } from './SessionDiffPane.tsx';
import { defaultSessionLaneStore } from './session-lane-store.ts';
const { overrideConfirmAction } = await import('./app-confirm.tsx');

const h = React.createElement;

const HUNK = [
  '@@ -17,9 +17,10 @@',
  ' a17',
  ' a18',
  ' a19',
  ' a20',
  ' a21',
  ' a22',
  '-old23',
  '+new23',
  '+new24',
  ' a25',
  ' a26',
  ' a27',
].join('\n');

const PATCH = `diff --git a/src/cart.js b/src/cart.js\n--- a/src/cart.js\n+++ b/src/cart.js\n${HUNK}\n`;

async function mount(element, setup) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><body><main id="root"></main></body>',
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent'],
  });
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  setup?.(dom.window);
  const container = dom.window.document.getElementById('root');
  const root = createRoot(container);
  await act(async () => root.render(element));
  return {
    container,
    rerender: (next) => act(async () => root.render(next)),
    click: (node) =>
      act(async () => {
        node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
      }),
    done: async () => {
      await act(async () => root.unmount());
      restore();
    },
  };
}

test('the pane stacks every changed file with its diff in one scroll, with no list level', async () => {
  const view = await mount(h(SessionDiffPane, { sessionId: 'sd-stack', active: true, onClose() {} }), (win) => {
    win.mixdogDesktop = {
      invokeCapability: async () => ({
        value: {
          supported: true,
          files: [
            { path: 'src/cart.js', status: 'M', additions: 2, deletions: 1, binary: false },
            { path: 'src/receipt.js', status: 'M', additions: 2, deletions: 1, binary: false },
          ],
          patch: PATCH + PATCH.replaceAll('cart', 'receipt'),
        },
      }),
    };
  });
  try {
    await waitFor(() => view.container.querySelectorAll('.session-diff-section .inline-diff').length === 2);
    const q = (selector) => view.container.querySelector(selector);
    const sections = [...view.container.querySelectorAll('.session-diff-section')];
    assert.equal(sections.length, 2);
    assert.deepEqual(
      sections.map((section) => section.dataset.sessionDiffPath),
      ['src/cart.js', 'src/receipt.js']
    );
    // Each section carries its own sticky header and its own diff.
    for (const section of sections) {
      assert.ok(section.querySelector('.session-diff-section-head'));
      assert.ok(section.querySelector('.inline-diff'));
    }
    assert.match(sections[0].querySelector('.session-diff-section-head').textContent, /src\/.*cart\.js.*\+2.*\u22121/);
    assert.equal(sections[0].querySelector('.session-diff-section-title').title, 'src/cart.js');
    assert.equal(q('.session-diff-files'), null);
    assert.match(q('.session-diff-summary-line .session-diff-scope').title, /2 files changed/);
  } finally {
    await view.done();
  }
});

test('revert sends the turn checkpoint and is disabled while the session is busy', async () => {
  const sessionId = 'sd-revert';
  const calls = [];
  const view = await mount(h(SessionDiffPane, { sessionId, active: true, onClose() {} }), (win) => {
    overrideConfirmAction(() => true);
    win.mixdogDesktop = {
      invokeCapability: async (request) => {
        calls.push(request);
        if (request.capability === 'getTurnReviewDiff') {
          return { value: { checkpointId: 'cp-1', files: [{ path: 'src/cart.js' }] } };
        }
        return {
          value: {
            supported: true,
            files: [{ path: 'src/cart.js', status: 'M', additions: 2, deletions: 1, binary: false }],
            patch: PATCH,
          },
        };
      },
    };
  });
  try {
    const revert = () => view.container.querySelector('[aria-label="Revert src/cart.js"]');
    await waitFor(() => revert()?.disabled === false);
    assert.equal(revert().disabled, false);
    await view.click(revert());
    await waitFor(() => calls.some((call) => call.capability === 'revertTurnReviewFile'));
    const sent = calls.find((call) => call.capability === 'revertTurnReviewFile');
    assert.deepEqual(sent.args, ['src/cart.js', 'cp-1']);
    assert.equal(sent.sessionId, sessionId);
    const before = calls.filter((call) => call.capability === 'revertTurnReviewFile').length;
    await act(async () => {
      defaultSessionLaneStore.apply({
        sessionId,
        frameSource: 'live',
        snapshot: { sessionId, items: [], busy: true, contentRevision: 1 },
      });
    });
    await waitFor(() => revert()?.disabled === true);
    assert.equal(revert().disabled, true);
    await view.click(revert());
    assert.equal(calls.filter((call) => call.capability === 'revertTurnReviewFile').length, before);
  } finally {
    await view.done();
  }
});

test('a revert the core left untouched shows its reason instead of passing as done', async () => {
  const sessionId = 'sd-revert-left-alone';
  const view = await mount(h(SessionDiffPane, { sessionId, active: true, onClose() {} }), (win) => {
    overrideConfirmAction(() => true);
    win.mixdogDesktop = {
      invokeCapability: async (request) => {
        if (request.capability === 'getTurnReviewDiff') {
          return { value: { checkpointId: 'cp-1', files: [{ path: 'src/cart.js' }] } };
        }
        if (request.capability === 'revertTurnReviewFile') {
          return {
            value: {
              checkpointId: 'cp-1',
              files: [{ path: 'src/cart.js', status: 'A' }],
              undoResult: {
                status: 'unchanged',
                outcomes: [
                  {
                    path: 'src/cart.js',
                    status: 'left_untouched_conflict',
                    detail: 'src/Cart.js existed at turn start',
                  },
                ],
                notCoveredScopes: [],
              },
            },
          };
        }
        return {
          value: {
            supported: true,
            files: [{ path: 'src/cart.js', status: 'M', additions: 2, deletions: 1, binary: false }],
            patch: PATCH,
          },
        };
      },
    };
  });
  try {
    await waitFor(() => view.container.querySelector('[aria-label="Revert src/cart.js"]')?.disabled === false);
    await view.click(view.container.querySelector('[aria-label="Revert src/cart.js"]'));
    await waitFor(() => view.container.querySelector('.session-diff-notice'));
    const notice = view.container.querySelector('.session-diff-notice');
    assert.ok(notice, 'the left-alone file is reported');
    assert.match(notice.textContent, /src\/cart\.js/);
    assert.match(notice.textContent, /conflicts with a later change/);
  } finally {
    await view.done();
  }
});

import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window', 'MouseEvent', 'MutationObserver'],
});
window.HTMLElement.prototype.scrollIntoView = () => {};
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.mixdogDesktop = { visualizeCommand: async () => ({}) };

const { VisualizePane } = await import('./VisualizePane.tsx');
const { applyVisualizeEvent } = await import('./visualize-store.ts');
const { SessionPanelSlot, SideFileEditorPortals } = await import('./side-file-editor-portals.tsx');
const { UNSEEN_PAGE_MS } = await import('../shared/unseen-time.ts');

test('a conversation’s pages wait out of sight as they were, go after their time, and stay when something was typed in them', async (t) => {
  const closed = [];
  for (const id of ['s1', 's2']) {
    const tab = {
      id: `${id}-tab`,
      label: id,
      revision: 0,
      panes: [{ kind: 'html', label: id, target: `${id}.html`, url: `http://127.0.0.1:1/tok/${id}.html` }],
    };
    applyVisualizeEvent({ sessionId: id, state: { sessionId: id, tabs: [tab], active: tab.id } });
  }
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const watching = new Set();
  const Observer = window.MutationObserver;
  t.after(() => {
    window.MutationObserver = Observer;
  });
  window.MutationObserver = class extends Observer {
    observe(node, options) {
      if (node === document.documentElement && options.childList) watching.add(this);
      super.observe(node, options);
    }
    disconnect() {
      watching.delete(this);
      super.disconnect();
    }
  };
  const root = createRoot(document.getElementById('root'));
  t.after(() => act(async () => root.unmount()));
  const show = async (sessionId) => {
    await act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(
            'section',
            null,
            React.createElement(
              SessionPanelSlot,
              { key: sessionId, panelKey: sessionId, leafId: 'L1', kept: () => true, onFocusPane() {} },
              React.createElement(VisualizePane, { sessionId, active: true, onClose: () => closed.push(sessionId) })
            )
          ),
          React.createElement(SideFileEditorPortals, { kept: () => false })
        )
      )
    );
    await act(async () => t.mock.timers.tick(0));
  };
  const page = (id) => document.querySelector(`iframe[src$="/${id}.html"]`);
  const say = (id, message) =>
    act(async () =>
      window.dispatchEvent(
        new window.MessageEvent('message', {
          data: { __mixdogVisualize: 1, ...message },
          source: page(id).contentWindow,
        })
      )
    );

  await show('s1');
  await say('s1', { type: 'ready' });
  const first = page('s1');
  assert.ok(first.closest('section'));
  await show('s2');
  assert.equal(page('s1'), first, 'the same frame, never out of the document');
  assert.ok(first.closest('#parked-surfaces'));
  assert.equal(watching.size, 0, 'nothing watches the document for its slot');
  await show('s1');
  assert.equal(page('s1'), first);
  assert.ok(first.closest('section'), 'back in its pane');

  await show('s2');
  await act(async () => t.mock.timers.tick(UNSEEN_PAGE_MS));
  assert.equal(page('s1'), null);
  assert.equal(document.querySelector('#parked-surfaces .visualize-pane'), null, 'and with it the panel');

  await show('s1');
  const again = page('s1');
  await say('s1', { type: 'ready' });
  await say('s1', { type: 'used', fields: [] });
  await show('s2');
  await act(async () => t.mock.timers.tick(60 * 60_000));
  assert.equal(page('s1'), again);

  await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [], active: null } }));
  assert.equal(page('s1'), null, 'its tab closed');
  assert.deepEqual(closed, [], 'the panel of the conversation on screen stays open');
});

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
const { ParkedSurfaceContext, SessionPanelSlot, SideFileEditorPortals, SideFileEditorSlot } = await import(
  './side-file-editor-portals.tsx'
);
const { UNSEEN_VIEWER_MS, useInFront, useUnseenRelease } = await import('./unseen.ts');
const { UNSEEN_PAGE_MS } = await import('../shared/unseen-time.ts');

/** Closes the files a test opened, whose editors outlive its page. */
const closeFiles = async (root, settle) => {
  await act(async () => root.render(React.createElement(SideFileEditorPortals, { kept: () => false })));
  await act(settle);
  assert.equal(document.querySelector('[data-editor]'), null);
};

test('an editor off screen is not drawn as its dock draws again, and takes what it missed as it is shown', async (t) => {
  const draws = {};
  function Editor({ name, active, round }) {
    draws[name] = (draws[name] ?? 0) + 1;
    return React.createElement('i', { 'data-editor': name, 'data-active': String(active), 'data-round': round });
  }
  const host = document.createElement('section');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const show = (shown, round, open = true) =>
    act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          ['a', 'b'].map((name) => {
            const active = open && name === shown;
            return React.createElement(
              SideFileEditorSlot,
              { key: name, editorKey: name, slotId: `slot:${name}`, shown: name === shown, active },
              React.createElement(Editor, { name, active, round })
            );
          }),
          React.createElement(SideFileEditorPortals, { kept: () => false })
        )
      )
    );
  const editor = (name) => document.querySelector(`[data-editor="${name}"]`).dataset;
  await show('b', 0);
  await show('a', 0);
  const behind = draws.b;
  for (let round = 1; round <= 5; round += 1) await show('a', round);
  assert.equal(draws.b, behind);
  assert.equal(editor('a').round, '5');

  await show('a', 6, false);
  assert.equal(editor('a').active, 'false');
  const closed = draws.a;
  for (let round = 7; round <= 11; round += 1) await show('a', round, false);
  assert.deepEqual([draws.a, draws.b], [closed, behind]);

  await show('b', 12);
  assert.deepEqual([editor('b').active, editor('b').round], ['true', '12']);
  await closeFiles(root, () => new Promise((resolve) => setTimeout(resolve, 5)));
});

test('in the shown conversation a preview is there from when it is first shown and goes after its time out of sight, an editor as long as its tab is', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const scrolled = new Set();
  const reads = [];
  function Editor({ name, active }) {
    const letGo = React.useContext(ParkedSurfaceContext);
    React.useEffect(() => void reads.push(name), [name]);
    useUnseenRelease({
      seen: useInFront(active) || !letGo,
      after: UNSEEN_VIEWER_MS,
      held: () => scrolled.has(name),
      once: true,
      release: () => letGo?.(),
    });
    return React.createElement('i', { 'data-editor': name });
  }
  const host = document.createElement('section');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  /** The dock's previews and its editor `e`, with `front` in front; null: the dock is closed or shows another panel. */
  const show = async (front, drawn = true) => {
    const slots = ['a', 'b', 'c', 'e'].map((name) => {
      const active = name === front;
      return React.createElement(
        SideFileEditorSlot,
        { key: name, editorKey: name, slotId: `slot:${name}`, shown: active, active, onlySeen: name !== 'e' },
        React.createElement(Editor, { name, active })
      );
    });
    await act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          drawn ? slots : null,
          React.createElement(SideFileEditorPortals, { kept: () => true })
        )
      )
    );
    await act(async () => t.mock.timers.tick(0));
  };
  const wait = (ms) => act(async () => t.mock.timers.tick(ms));
  const there = () => [...document.querySelectorAll('[data-editor]')].map((editor) => editor.dataset.editor).sort();

  await show('a');
  assert.deepEqual(there(), ['a', 'e'], 'the previews behind it wait until they are shown');
  await show('b');
  await show('c');
  await wait(UNSEEN_VIEWER_MS - 1);
  assert.deepEqual(there(), ['a', 'b', 'c', 'e']);
  scrolled.add('b');
  await wait(1);
  assert.deepEqual(there(), ['b', 'c', 'e'], 'behind another tab');

  await show(null);
  await wait(UNSEEN_VIEWER_MS);
  await show(null);
  assert.deepEqual(there(), ['b', 'e'], 'behind another panel or the closed dock');

  // Another conversation, and back.
  await show(null, false);
  reads.length = 0;
  await show('a');
  assert.deepEqual(there(), ['a', 'b', 'e']);
  assert.deepEqual(reads, ['a'], 'only the one shown is read again');
  await closeFiles(root, async () => t.mock.timers.tick(0));
});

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
              { key: sessionId, panelKey: sessionId, leafId: 'L1', active: true, kept: () => true, onFocusPane() {} },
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

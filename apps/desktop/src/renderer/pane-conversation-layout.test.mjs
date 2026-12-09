import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import React, { act, useLayoutEffect } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import { installTestDom } from './test-support/test-dom.mjs';

test('a split-pane conversation portal fills its slot so the composer stays at the bottom', async () => {
  const css = await readFile(new URL('./pane-layout.css', import.meta.url), 'utf8');
  const dom = new JSDOM(`
    <style>${css}</style>
    <div class="pane-conversation-slot">
      <div class="persistent-pane-surface conversation-persistent-surface">
        <div class="workspace"></div>
      </div>
    </div>
  `);
  const host = dom.window.document.querySelector('.conversation-persistent-surface');
  const workspace = dom.window.document.querySelector('.workspace');

  assert.ok(host);
  assert.ok(workspace);
  const rules = [...dom.window.document.styleSheets[0].cssRules];
  const ruleFor = (selector) => rules.find((rule) => rule.selectorText === selector);
  const hostRule = ruleFor('.pane-conversation-slot > .conversation-persistent-surface');
  assert.ok(hostRule);
  assert.equal(hostRule.style.position, 'absolute');
  assert.equal(hostRule.style.inset, '0');
  assert.equal(hostRule.style.display, 'flex');
  assert.equal(hostRule.style.flexDirection, 'column');

  const workspaceRule = ruleFor('.pane-conversation-slot > .conversation-persistent-surface > .workspace');
  assert.ok(workspaceRule);
  assert.equal(workspaceRule.style.width, '100%');
  assert.equal(workspaceRule.style.height, '100%');
  assert.equal(workspaceRule.style.flex, '1 1 0%');
  // The cascade, not just the dedicated rule's text: a later shared
  // `.workspace` rule must not put the flex basis back on `auto`.
  assert.equal(dom.window.getComputedStyle(workspace).flex, '1 1 0%');
});

test('transcript content rows retain their shared width and turn spacing', async () => {
  const css = await readFile(new URL('./desktop/12-transcript.css', import.meta.url), 'utf8');
  const dom = new JSDOM(`<!doctype html><style>${css}</style><main></main>`);
  try {
    const parts = ['AssistantPart', 'ToolActivity', 'Error'];
    for (const tag of ['UserMessage', 'AssistantPart', 'ToolActivity', 'Thinking', 'Error']) {
      for (const turnEnd of [false, true]) {
        const row = dom.window.document.createElement('div');
        row.className = 'transcript-virtual-row-content';
        row.dataset.tag = tag;
        if (turnEnd) row.dataset.turnEnd = 'true';
        dom.window.document.querySelector('main').append(row);
        const style = dom.window.getComputedStyle(row);
        let padding = tag === 'UserMessage' ? '36px' : '8px';
        // A part's step lives on the row after it (data-step-before; checked
        // in a real browser by compact-chrome-layout), so appending that row
        // never resizes the part. A prompt that ends its turn keeps its room.
        if ((turnEnd && tag !== 'UserMessage') || parts.includes(tag)) padding = '0px';
        assert.equal(style.width, '100%', `${tag}: shared reading width`);
        assert.equal(style.paddingBottom, padding, `${tag}: turnEnd=${turnEnd}`);
      }
    }
  } finally {
    dom.window.close();
  }
});

test('a persistent pane portal mounts layout-sensitive children after its target appears', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement'],
  });

  const measurements = [];
  const { PersistentPanePortal } = await import('./PaneSurfaceGate.tsx');
  function LayoutProbe() {
    useLayoutEffect(() => {
      const probe = document.getElementById('layout-probe');
      measurements.push({
        connected: probe.isConnected,
        targetId: probe.parentElement?.parentElement?.id,
      });
    }, []);
    return React.createElement('div', { id: 'layout-probe' });
  }
  function Harness() {
    return React.createElement(
      PersistentPanePortal,
      {
        targetId: 'pane-target',
        className: 'conversation-persistent-surface',
      },
      React.createElement(LayoutProbe)
    );
  }

  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () => root.render(React.createElement(Harness)));
    assert.deepEqual(measurements, []);
    await act(async () => {
      const target = document.createElement('div');
      target.id = 'pane-target';
      document.getElementById('root').append(target);
      await new Promise((resolve) => dom.window.setTimeout(resolve, 0));
    });
    assert.deepEqual(measurements, [{ connected: true, targetId: 'pane-target' }]);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a persistent pane portal reads scroll offsets once per frame and restores them after a mid-scroll move', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main><div id="slots"><div id="pane-target"></div></div></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement'],
  });
  dom.window.requestAnimationFrame = (callback) => dom.window.setTimeout(() => callback(Date.now()), 0);
  dom.window.cancelAnimationFrame = (id) => dom.window.clearTimeout(id);
  const { PersistentPanePortal } = await import('./PaneSurfaceGate.tsx');
  const root = createRoot(document.getElementById('root'));
  const render = (revision) =>
    root.render(
      React.createElement(
        PersistentPanePortal,
        { targetId: 'pane-target' },
        React.createElement('div', { id: 'scroller', 'data-revision': revision })
      )
    );
  try {
    await act(async () => render(0));
    const scroller = document.getElementById('scroller');
    let top = 0;
    let reads = 0;
    Object.defineProperty(scroller, 'scrollTop', {
      configurable: true,
      get: () => {
        reads += 1;
        return top;
      },
      set: (value) => {
        top = value;
      },
    });
    top = 120;
    for (let frame = 0; frame < 5; frame += 1) scroller.dispatchEvent(new dom.window.Event('scroll'));
    assert.equal(reads, 0, 'a scroll event never reads layout back');
    await new Promise((resolve) => dom.window.requestAnimationFrame(() => resolve()));
    assert.equal(reads, 1, 'the frame reads the offset once');
    // Still scrolling (no scrollend) when the slot is replaced: the
    // detached scroller reads 0, so the frame's read is what restores.
    await act(async () => {
      document.getElementById('pane-target').remove();
      top = 0;
      const target = document.createElement('div');
      target.id = 'pane-target';
      document.getElementById('slots').append(target);
      // The pane layout commit that produced the new slot re-runs the attach.
      render(1);
    });
    assert.equal(scroller.isConnected, true);
    assert.equal(scroller.parentElement?.parentElement?.id, 'pane-target');
    assert.equal(top, 120);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a newly opened Studio mounts its gallery and composer in the tab-switch commit', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement'],
  });
  dom.window.matchMedia = () => ({
    matches: false,
    addEventListener() {},
    removeEventListener() {},
  });
  let nextFrame = 1;
  const pendingFrames = new Map();
  dom.window.requestAnimationFrame = (callback) => {
    const frame = nextFrame++;
    pendingFrames.set(frame, callback);
    return frame;
  };
  dom.window.cancelAnimationFrame = (frame) => pendingFrames.delete(frame);

  const [{ PaneWorkspace }, { PersistentPanePortal }] = await Promise.all([
    import('./PaneWorkspace.tsx'),
    import('./PaneSurfaceGate.tsx'),
  ]);
  const studioA = { kind: 'studio', id: 'studio-a' };
  const studioB = { kind: 'studio', id: 'studio-b' };
  const leafA = {
    type: 'leaf',
    id: 'pane-1',
    tabs: [studioA],
    activeKey: 'studio:studio-a',
  };
  const leafB = {
    ...leafA,
    tabs: [studioA, studioB],
    activeKey: 'studio:studio-b',
  };
  const noop = () => {};
  const workspaceFor = (leaf) => ({
    layout: leaf,
    restoredFromStorage: true,
    leaves: [leaf],
    focusedLeaf: leaf,
    focusedLeafId: leaf.id,
    focusLeaf: noop,
    openInFocused: noop,
    openInLeaf: noop,
    promoteInLeaf: noop,
    pinTab: noop,
    pinTabByKey: noop,
    activateTab: noop,
    reorderTab: noop,
    closeTab: noop,
    closeTabByKey: noop,
    splitFocused: noop,
    splitLeafAt: noop,
    moveTab: noop,
    mergeGroup: noop,
    moveGroupAt: noop,
    moveGroupToRootEdge: noop,
    moveGroupToNodeEdge: noop,
    moveTabToRootEdge: noop,
    moveTabToNodeEdge: noop,
    closeLeaf: noop,
    setRatio: noop,
  });
  const renderUtilityTabs = (leaf) =>
    leaf.tabs.map((selection) =>
      React.createElement('div', {
        key: selection.id,
        id: `studio-slot:${selection.id}`,
        'data-studio-slot': selection.id,
        'data-surface-active': leaf.activeKey === `studio:${selection.id}` ? 'true' : 'false',
      })
    );
  const render = (leaf) =>
    React.createElement(
      React.Fragment,
      null,
      React.createElement(PaneWorkspace, {
        workspace: workspaceFor(leaf),
        renderActive: () => null,
        renderUtilityTabs,
        onFocusSelection: noop,
      }),
      ...leaf.tabs.map((selection) =>
        React.createElement(
          PersistentPanePortal,
          {
            key: selection.id,
            targetId: `studio-slot:${selection.id}`,
          },
          React.createElement(
            'section',
            {
              'data-studio-frame': selection.id,
            },
            React.createElement('div', { 'data-studio-thumbnails': selection.id }),
            React.createElement('form', { 'data-studio-composer': selection.id })
          )
        )
      )
    );

  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () => root.render(render(leafA)));
    await act(async () => root.render(render(leafB)));
    assert.ok(
      document.querySelector('[data-studio-frame="studio-b"] [data-studio-thumbnails="studio-b"]'),
      'the destination Studio gallery must mount without waiting for a handoff frame'
    );
    assert.ok(
      document.querySelector('[data-studio-frame="studio-b"] [data-studio-composer="studio-b"]'),
      'the destination Studio composer must mount without waiting for a handoff frame'
    );
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('PersistentPanePortal applies data-retained, data-preparing, and inert before child layout effects measure', async () => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><div id="pane-target"></div><div id="root"></div></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement'],
  });
  const { PersistentPanePortal } = await import('./PaneSurfaceGate.tsx');
  const observed = [];
  function ChildProbe({ phase }) {
    const ref = React.useRef(null);
    useLayoutEffect(() => {
      const host = ref.current?.closest('.persistent-pane-surface');
      observed.push({
        phase,
        retained: host?.hasAttribute('data-retained'),
        preparing: host?.hasAttribute('data-preparing'),
        inert: host?.inert,
        ariaHidden: host?.getAttribute('aria-hidden'),
      });
    }, [phase]);
    return React.createElement('div', { ref }, phase);
  }

  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(
          PersistentPanePortal,
          { targetId: 'pane-target', owner: 'o1', retained: true, preparing: false, outgoing: false },
          React.createElement(ChildProbe, { phase: 'retained' })
        )
      )
    );
    await act(async () =>
      root.render(
        React.createElement(
          PersistentPanePortal,
          { targetId: 'pane-target', owner: 'o1', retained: false, preparing: true, outgoing: false },
          React.createElement(ChildProbe, { phase: 'preparing' })
        )
      )
    );
    await act(async () =>
      root.render(
        React.createElement(
          PersistentPanePortal,
          { targetId: 'pane-target', owner: 'o1', retained: false, preparing: false, outgoing: true },
          React.createElement(ChildProbe, { phase: 'outgoing' })
        )
      )
    );
    assert.deepEqual(observed, [
      { phase: 'retained', retained: true, preparing: false, inert: true, ariaHidden: 'true' },
      { phase: 'preparing', retained: false, preparing: true, inert: true, ariaHidden: 'true' },
      { phase: 'outgoing', retained: false, preparing: false, inert: true, ariaHidden: null },
    ]);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

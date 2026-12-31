import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://relay.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window', 'KeyboardEvent', 'WheelEvent', 'MouseEvent'],
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.scrollIntoView = () => {};
globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
globalThis.getComputedStyle = window.getComputedStyle.bind(window);
// A page that keeps the pane waiting for seconds is shown another way: never here, however slow the machine.
const realSetTimeout = globalThis.setTimeout;
globalThis.setTimeout = (run, ms, ...args) => (ms >= 1_500 ? undefined : realSetTimeout(run, ms, ...args));
URL.createObjectURL = () => 'blob:test/pane';
URL.revokeObjectURL = () => {};

const commands = [];
const pageCalls = [];
const remote = {
  pages: async () => ({
    format: 'pdf',
    mtimeMs: 1,
    size: 9,
    pageCount: 1,
    pages: [{ page: 1, width: 10, height: 14, mime: 'image/png', base64: 'UE5H' }],
  }),
  source: async (_session, _tab, index) =>
    index === 0 ? { kind: 'html', srcdoc: '<p>page</p><script>go()</script>' } : { kind: 'pdf', url: 'blob:test/pane' },
};
window.mixdogDesktop = {
  visualizeCommand: async (command) => {
    commands.push(command);
    return {};
  },
  visualizePaneSource: (...args) => remote.source(...args),
  visualizePanePages: (...args) => {
    pageCalls.push(args);
    return remote.pages(...args);
  },
  visualizeExport: async () => ({ source: { kind: 'export', sessionId: 's1', exportId: 'x' }, name: 'a.png' }),
};

const { VisualizePane, VISUALIZE_REST_MS } = await import('./VisualizePane.tsx');
const { applyVisualizeEvent } = await import('./visualize-store.ts');
const { BLOCKED_NETWORK_CSP } = await import('../shared/visualize-network-policy.ts');

const putTab = (tab) =>
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab], active: tab.id } });
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
async function mount() {
  const root = createRoot(document.getElementById('root'));
  await act(async () =>
    root.render(React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} }))
  );
  await settle();
  return root;
}
const click = (element) => act(async () => element.dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
const openMenu = async () => {
  await click(document.querySelector('button[aria-label="More actions"]'));
  return [...document.querySelectorAll('.dock-header-menu button')];
};
const page = { kind: 'html', label: 'a.html', target: 'a.html', url: '' };

/** The document the pane hands its frame once the relay's /preview-frame page says it is ready. */
async function framedDocument() {
  const frame = document.querySelector('.visualize-pane-content iframe');
  const sent = [];
  frame.contentWindow.postMessage = (message) => sent.push(message);
  await act(async () =>
    window.dispatchEvent(
      new window.MessageEvent('message', { data: { type: 'mixdog-preview-ready' }, source: frame.contentWindow })
    )
  );
  return { frame, html: sent[0]?.html ?? '' };
}
const cspOf = (html) => /<meta http-equiv="Content-Security-Policy" content="([^"]*)">/.exec(html)?.[1];

test('a remote agent page runs scripts at once, with no Run gate or run-pages menu item', async () => {
  putTab({ id: 'r1', label: 'a.html', revision: 0, panes: [page] });
  const root = await mount();
  try {
    const { frame, html } = await framedDocument();
    assert.equal(frame.getAttribute('sandbox'), 'allow-scripts allow-forms allow-modals');
    assert.equal(frame.getAttribute('allow'), "fullscreen; focus-without-user-activation 'none'");
    assert.equal(document.querySelector('.visualize-script-gate'), null);
    assert.match(html, /<script>go\(\)<\/script>/);
    const labels = (await openMenu()).map((button) => button.textContent);
    assert.equal(
      labels.some((text) => /Run agent pages/.test(text)),
      false
    );
  } finally {
    await act(async () => root.unmount());
  }
});

async function withRemotePage(tab, run) {
  putTab(tab);
  const root = await mount();
  try {
    await run(await framedDocument());
  } finally {
    await act(async () => root.unmount());
  }
}

const postBlocked = (data, source) =>
  act(async () =>
    window.dispatchEvent(new window.MessageEvent('message', { data: { type: 'mixdog-page-blocked', ...data }, source }))
  );

test('a remote page document blocks outside origins like the desktop, with the policy before the page', async () => {
  await withRemotePage({ id: 'r1b', label: 'a.html', revision: 0, panes: [page] }, async ({ html }) => {
    const csp = cspOf(html);
    assert.equal(csp, BLOCKED_NETWORK_CSP);
    assert.doesNotMatch(csp, /https?:|wss?:|\*|\/\//);
    assert.ok(html.indexOf('Content-Security-Policy') < html.indexOf('go()'), 'the policy precedes the page');
  });
});

test('a refusal inside a remote frame is filed with the host as a blocked-network problem', async () => {
  commands.length = 0;
  await withRemotePage({ id: 'r1b', label: 'a.html', revision: 0, panes: [page] }, async ({ frame }) => {
    await postBlocked({ url: 'https://cdn.example/x.png', directive: 'img-src' }, frame.contentWindow);
    assert.deepEqual(commands.at(-1), {
      sessionId: 's1',
      tabId: 'r1b',
      action: 'blocked',
      pane: 0,
      url: 'https://cdn.example/x.png',
      resource: 'image',
    });
  });
});

test('a blocked-network message from anywhere else, or about a local address, files nothing', async () => {
  commands.length = 0;
  await withRemotePage({ id: 'r1b', label: 'a.html', revision: 0, panes: [page] }, async ({ frame }) => {
    await postBlocked({ url: 'https://other.example/', directive: 'img-src' }, window);
    await postBlocked({ url: 'inline', directive: 'script-src' }, frame.contentWindow);
    assert.deepEqual(commands, []);
  });
});

test('a remote page loads without the block once the desktop user allowed network for the tab', async () => {
  commands.length = 0;
  await withRemotePage(
    { id: 'r1c', label: 'a.html', revision: 0, panes: [page], networkAllowed: true },
    async ({ frame, html }) => {
      assert.match(html, /<script>go\(\)<\/script>/);
      assert.equal(cspOf(html), undefined);
      assert.match(html, /securitypolicyviolation/);
      await postBlocked({ url: 'wss://live.example/socket', directive: 'connect-src' }, frame.contentWindow);
      assert.deepEqual(commands, [
        {
          sessionId: 's1',
          tabId: 'r1c',
          action: 'blocked',
          pane: 0,
          url: 'wss://live.example/socket',
          resource: 'webSocket',
        },
      ]);
    }
  );
});

test('revoking outside network retires the permissive page at once; allowing it again loads behind the shown page', async () => {
  await withRemotePage(
    { id: 'r1d', label: 'a.html', revision: 0, panes: [page], networkAllowed: true },
    async ({ frame }) => {
      await act(async () => putTab({ id: 'r1d', label: 'a.html', revision: 1, panes: [page], networkAllowed: false }));
      await settle();
      const frames = () => [...document.querySelectorAll('.visualize-pane-content iframe')];
      assert.equal(frame.isConnected, false, 'the page that had outside network is gone');
      assert.equal(frames().length, 1);
      assert.equal(frames()[0].classList.contains('visualize-frame-pending'), false);
      const { html } = await framedDocument();
      assert.equal(cspOf(html), BLOCKED_NETWORK_CSP, 'its replacement runs under the block');

      const blocked = frames()[0];
      await act(async () => putTab({ id: 'r1d', label: 'a.html', revision: 2, panes: [page], networkAllowed: true }));
      await settle();
      assert.equal(frames()[0], blocked, 'a looser policy waits for its page like an edit');
      assert.equal(frames().length, 2);
    }
  );
});

test('marks the agent draws load a remote page again with what the user typed in it, never scrolled as it was', async () => {
  const tab = { id: 'r1e', label: 'a.html', revision: 0, panes: [page] };
  const field = { selector: '#name', value: 'half a letter' };
  const say = (frame, data) =>
    act(async () => window.dispatchEvent(new window.MessageEvent('message', { data, source: frame.contentWindow })));
  const tell = (frame, message) => say(frame, { __mixdogVisualize: 1, ...message });
  await withRemotePage(tab, async ({ frame }) => {
    await say(frame, { type: 'mixdog-preview-painted' });
    await tell(frame, { type: 'ready' });
    await tell(frame, { type: 'used', fields: [field] });
    await act(async () => putTab({ ...tab, annotations: [{ pane: 0, selector: 'h1', label: 'here' }] }));
    await settle();
    const next = document.querySelector('.visualize-frame-pending');
    const sent = [];
    next.contentWindow.postMessage = (message) => sent.push(message);
    await say(next, { type: 'mixdog-preview-ready' });
    await tell(next, { type: 'ready' });
    await say(next, { type: 'mixdog-preview-painted' });
    const given = sent.filter(({ type }) => type === 'fill' || type === 'scroll-to');
    assert.deepEqual(
      given.map(({ type, fields }) => [type, fields]),
      [['fill', [field]]]
    );
  });
});

/** The pane index a press of the remote header's Download / Share reads its file from. */
async function downloadedPane() {
  const original = remote.source;
  const read = [];
  remote.source = async (_session, _tab, index) => {
    read.push(index);
    throw new Error('stop after the read is asked for');
  };
  try {
    await click(document.querySelector('.visualize-pane .dock-header-external'));
    await settle();
  } finally {
    remote.source = original;
  }
  return read;
}

test('a remote page behind another tab rests once it has painted, not before', async () => {
  const b = { ...page, label: 'b.html', target: 'b.html' };
  const tabs = [page, b].map((pane, at) => ({ id: `rest${at}`, label: pane.label, revision: 0, panes: [pane] }));
  const show = (active) =>
    act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
  await show('rest0');
  const root = await mount();
  try {
    const { frame } = await framedDocument();
    const kept = () => frame.closest('.visualize-pane-cell').getAttribute('data-unseen');
    const rest = () => act(async () => new Promise((resolve) => setTimeout(resolve, VISUALIZE_REST_MS + 50)));
    await act(async () => frame.dispatchEvent(new window.Event('load')));
    await show('rest1');
    await rest();
    assert.equal(kept(), '');
    await act(async () =>
      window.dispatchEvent(
        new window.MessageEvent('message', { data: { type: 'mixdog-preview-painted' }, source: frame.contentWindow })
      )
    );
    for (let wait = 0; wait < 5 && kept() !== 'resting'; wait += 1) await rest();
    assert.equal(kept(), 'resting');
  } finally {
    await act(async () => root.unmount());
  }
});

test('Download / Share on a split tab with one file enlarged downloads that file, not the first', async () => {
  const b = { kind: 'html', label: 'b.html', target: 'b.html', url: '' };
  putTab({ id: 'r4s', label: 'a.html, b.html', revision: 0, panes: [page, b] });
  const root = await mount();
  try {
    assert.deepEqual(await downloadedPane(), [0], 'the split downloads the exported pane');
    await click(document.querySelector('.visualize-view-pick[data-pane="1"]'));
    assert.deepEqual(await downloadedPane(), [1], 'B alone is the file sent');
  } finally {
    await act(async () => root.unmount());
  }
});

test('Download / Share of a page sends the whole of it, not the start or the picture places it is shown with', async () => {
  const original = remote.source;
  const create = URL.createObjectURL;
  const saved = [];
  let closed = 0;
  putTab({ id: 'r4w', label: 'a.html', revision: 0, panes: [page] });
  const root = await mount();
  try {
    URL.createObjectURL = (blob) => {
      saved.push(blob);
      return 'blob:test/download';
    };
    remote.source = async () => ({
      kind: 'html',
      srcdoc: '<p>start',
      whole: async () => '<p>start</p><p>end</p>',
      close: () => (closed += 1),
    });
    await click(document.querySelector('.visualize-pane .dock-header-external'));
    await settle();
    assert.deepEqual(await Promise.all(saved.map((blob) => blob.text())), ['<p>start</p><p>end</p>']);
    assert.equal(closed, 1);
  } finally {
    remote.source = original;
    URL.createObjectURL = create;
    await act(async () => root.unmount());
  }
});

test('Download / Share while comparing sends the enlarged kept version, not the live one', async () => {
  const kept = { ...page, version: 1 };
  putTab({
    id: 'r4c',
    label: 'a.html',
    revision: 0,
    compare: true,
    version: 1,
    versions: [{ n: 1, at: 1 }],
    panes: [kept, page],
  });
  const root = await mount();
  try {
    assert.deepEqual(await downloadedPane(), [1], 'side by side, the live version is the one sent');
    await click(document.querySelector('.visualize-view-pick[data-pane="0"]'));
    assert.deepEqual(await downloadedPane(), [0], 'the kept version enlarged is the one sent');
  } finally {
    await act(async () => root.unmount());
  }
});

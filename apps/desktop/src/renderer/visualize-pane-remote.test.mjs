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
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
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

const { VisualizePane } = await import('./VisualizePane.tsx');
const { applyVisualizeEvent } = await import('./visualize-store.ts');
const { BLOCKED_NETWORK_CSP } = await import('../shared/visualize-network-policy.ts');
const { notifyMediaSessionChanged, readRemoteVisualizePane } = await import('./remote-file-preview.ts');
const { REMOTE_CONNECTION_READY_EVENT, remoteConnectionInterruptedError, setRemoteConnectionState } = await import(
  './remote-connection-state.ts'
);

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
    assert.equal(frame.getAttribute('allow'), 'fullscreen');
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

/** `firstDrawn`: the whole page, when the first load handed over only its start. */
async function mountRevisedPage(nextContent, firstDrawn) {
  const original = remote.source;
  const loads = [];
  const fetched = [];
  const pageOf = (contentId, srcdoc, drawn) => async () => {
    const load = loads.push(contentId);
    return {
      kind: 'html',
      srcdoc,
      page: 'a.html',
      contentId,
      fetch: async (reference) => {
        fetched.push([load, reference]);
        return { bytes: new Uint8Array([1]), mime: 'text/plain' };
      },
      ...(drawn ? { drawn: () => drawn } : {}),
    };
  };
  remote.source = pageOf('live:aaa', '<p>same</p>', firstDrawn);
  putTab({ id: 'r6', label: 'a.html', revision: 1, panes: [page] });
  const root = await mount();
  const { frame } = await framedDocument();
  const documents = () => {
    const sent = [];
    frame.contentWindow.postMessage = (message) => sent.push(message);
    window.dispatchEvent(
      new window.MessageEvent('message', { data: { type: 'mixdog-preview-ready' }, source: frame.contentWindow })
    );
    return sent.filter((message) => message?.type === 'mixdog-preview-document').length;
  };
  remote.source = nextContent ? pageOf(...nextContent) : remote.source;
  await act(async () => putTab({ id: 'r6', label: 'a.html', revision: 2, panes: [page] }));
  await settle();
  return {
    loads,
    fetched,
    frame,
    documents,
    cleanup: async () => {
      remote.source = original;
      await act(async () => root.unmount());
    },
  };
}

test('a new revision of the same page content keeps its frame', async () => {
  const revised = await mountRevisedPage();
  try {
    assert.equal(revised.loads.length, 2, 'the new revision was read');
    assert.equal(document.querySelector('.visualize-pane-content iframe'), revised.frame);
    assert.equal(revised.documents(), 0, 'the frame did not reload');
  } finally {
    await revised.cleanup();
  }
});

test('a page shown from its start and whole since keeps its frame when the same page is read again', async () => {
  const drawn = '<p>same</p><p>its end</p>';
  const revised = await mountRevisedPage(['live:aaa', drawn, drawn], drawn);
  try {
    assert.equal(revised.loads.length, 2, 'the new revision was read');
    assert.deepEqual([...document.querySelectorAll('.visualize-pane-content iframe')], [revised.frame]);
    assert.equal(revised.documents(), 0, 'the frame did not reload');
  } finally {
    await revised.cleanup();
  }
});

test('a page whose rest cannot be read keeps what is shown and says why', async () => {
  const original = remote.source;
  remote.source = async () => ({
    kind: 'html',
    srcdoc: '<p>its start</p>',
    page: 'a.html',
    fetch: async () => ({ bytes: new Uint8Array(), mime: 'text/plain' }),
    drawn: () => null,
    rest: async () => {
      throw new Error('This file changed while it was being read.');
    },
  });
  putTab({ id: 'r7', label: 'a.html', revision: 1, panes: [page] });
  const root = await mount();
  try {
    const { frame } = await framedDocument();
    await fromPage(frame, { type: 'mixdog-preview-started' });
    await settle();
    assert.equal(document.querySelector('.visualize-pane-content iframe'), frame);
    assert.equal(frame.style.visibility, '');
    const notice = document.querySelector('.visualize-resource-failures')?.textContent ?? '';
    assert.match(notice, /a\.html/);
    assert.match(notice, /changed while it was being read/);
  } finally {
    remote.source = original;
    await act(async () => root.unmount());
  }
});

/** Page loads that say when they are let go: `next()` answers each. */
async function countingCloses(next, run) {
  const original = remote.source;
  const loads = [];
  remote.source = async (_session, _tab, _index, options) => {
    const load = { closed: 0, signal: options.signal };
    loads.push(load);
    return { kind: 'html', page: 'a.html', close: () => (load.closed += 1), ...(await next(loads.length, load)) };
  };
  try {
    await run(loads, () => loads.map(({ closed }) => closed));
  } finally {
    remote.source = original;
  }
}

test('a page is let go once by the last that shows it: its pane, or a frame that still does after a newer load', async () => {
  const cancelled = async () => {
    throw new window.DOMException('Cancelled', 'AbortError');
  };
  const contents = ['<p>one</p>', '<p>one</p>', '<p>two</p>'];
  await countingCloses(
    (load) => ({ srcdoc: contents[load - 1], ...(load === 3 ? { drawn: () => null, rest: cancelled } : {}) }),
    async (loads, closed) => {
      const revise = async (revision) => {
        await act(async () => putTab({ id: 'r8', label: 'a.html', revision, panes: [page] }));
        await settle();
      };
      putTab({ id: 'r8', label: 'a.html', revision: 1, panes: [page] });
      const root = await mount();
      const { frame } = await framedDocument();
      assert.deepEqual(closed(), [0]);
      await revise(2);
      assert.equal(document.querySelector('.visualize-pane-content iframe'), frame);
      assert.deepEqual(closed(), [0, 0], 'its frame still shows the first load');
      await revise(3);
      const [, pending] = document.querySelectorAll('.visualize-pane-content iframe');
      assert.deepEqual(closed(), [0, 1, 0], 'nothing shows the second');
      pending.contentWindow.postMessage = () => {};
      for (const type of ['mixdog-preview-ready', 'mixdog-preview-started', 'mixdog-preview-painted'])
        await fromPage(pending, { type });
      await act(async () => new Promise((resolve) => setTimeout(resolve, 100)));
      assert.deepEqual([...document.querySelectorAll('.visualize-pane-content iframe')], [pending]);
      assert.deepEqual(closed(), [1, 1, 0]);
      assert.equal(document.querySelector('.visualize-resource-failures'), null, 'a stop is no failure');
      await act(async () => root.unmount());
      assert.deepEqual(closed(), [1, 1, 1]);
      assert.equal(loads.length, 3);
    }
  );
});

test('a page that arrives after its pane closed, or for a load given up, is let go', async () => {
  const arrive = [];
  await countingCloses(
    () => new Promise((resolve) => arrive.push(() => resolve({ srcdoc: '<p>late</p>' }))),
    async (loads, closed) => {
      putTab({ id: 'r9', label: 'a.html', revision: 1, panes: [page] });
      const root = createRoot(document.getElementById('root'));
      const pane = React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} });
      await act(async () => root.render(React.createElement(React.StrictMode, null, pane)));
      await settle();
      assert.deepEqual(
        loads.map(({ signal }) => signal.aborted),
        [true, false],
        'the replay gives the first load up'
      );
      for (const answer of arrive) await act(async () => answer());
      await settle();
      assert.deepEqual(closed(), [1, 0], 'and shows the second');
      await act(async () => putTab({ id: 'r9', label: 'a.html', revision: 2, panes: [page] }));
      await settle();
      await act(async () => root.unmount());
      assert.deepEqual([closed().slice(0, 2), loads.at(-1).signal.aborted], [[1, 1], true]);
      await act(async () => arrive.at(-1)());
      assert.deepEqual(closed(), [1, 1, 1]);
    }
  );
});

test('page fetches go to the newest load of the same page content', async () => {
  const revised = await mountRevisedPage();
  try {
    revised.frame.contentWindow.postMessage = () => {};
    await act(async () =>
      window.dispatchEvent(
        new window.MessageEvent('message', {
          data: { type: 'mixdog-page-fetch', id: 1, reference: 'data.json' },
          source: revised.frame.contentWindow,
        })
      )
    );
    await settle();
    assert.deepEqual(revised.fetched, [[2, 'data.json']]);
  } finally {
    await revised.cleanup();
  }
});

const fromPage = (frame, data) =>
  act(async () => window.dispatchEvent(new window.MessageEvent('message', { data, source: frame.contentWindow })));

test('a new revision with different page content loads behind the shown page and swaps in at its scroll', async () => {
  const revised = await mountRevisedPage(['live:bbb', '<p>other</p>']);
  try {
    const frames = () => [...document.querySelectorAll('.visualize-pane-content iframe')];
    await fromPage(revised.frame, { type: 'mixdog-preview-painted' });
    assert.equal(revised.documents(), 0, 'the shown frame keeps its page');
    assert.equal(frames().length, 2);
    const [shown, pending] = frames();
    assert.equal(shown, revised.frame);
    assert.ok(pending.classList.contains('visualize-frame-pending'));
    assert.equal(pending.getAttribute('aria-hidden'), 'true');
    assert.equal(shown.style.visibility, '', 'the shown page never hides');
    await fromPage(shown, { __mixdogVisualize: 1, type: 'scrolled', x: 0, y: 900 });
    const sent = [];
    pending.contentWindow.postMessage = (message) => sent.push(message);
    await fromPage(pending, { type: 'mixdog-preview-ready' });
    assert.match(sent[0]?.html ?? '', /<p>other<\/p>/, 'the new content went to the hidden frame');
    await fromPage(pending, { __mixdogVisualize: 1, type: 'ready' });
    await fromPage(pending, { type: 'mixdog-preview-painted' });
    assert.deepEqual(
      sent.filter((message) => message.type === 'scroll-to').map((message) => [message.x, message.y]),
      [[0, 900]],
      'the new page is put where the old one was before it shows'
    );
    await settle();
    await act(async () => new Promise((resolve) => setTimeout(resolve, 100)));
    assert.deepEqual(frames(), [pending], 'the painted frame itself is shown');
    assert.equal(pending.classList.contains('visualize-frame-pending'), false);
  } finally {
    await revised.cleanup();
  }
});

test('a reload that fails (a relay reconnect mid-read) keeps the shown page', async () => {
  const revised = await mountRevisedPage();
  const original = remote.source;
  try {
    remote.source = async () => {
      throw new Error('The connection to the PC was lost.');
    };
    await act(async () => putTab({ id: 'r6', label: 'a.html', revision: 3, panes: [page] }));
    await settle();
    assert.deepEqual([...document.querySelectorAll('.visualize-pane-content iframe')], [revised.frame]);
    assert.equal(document.querySelector('.visualize-pane-content .visualize-empty'), null);
    const notice = document.querySelector('.visualize-resource-failures');
    assert.match(notice.textContent, /connection to the PC was lost/);
    remote.source = original;
    await click([...notice.querySelectorAll('button')].find((button) => button.textContent === 'Retry'));
    await settle();
    assert.equal(document.querySelector('.visualize-resource-failures'), null, 'Retry read it again');
  } finally {
    remote.source = original;
    await revised.cleanup();
  }
});

/** A video pane whose loads `next()` answers, counting loads and revoked blob URLs. */
async function mountVideo(id, next) {
  const original = remote.source;
  const revoked = [];
  const revoke = URL.revokeObjectURL;
  URL.revokeObjectURL = (url) => revoked.push(url);
  let loads = 0;
  remote.source = (...args) => {
    loads += 1;
    return next(loads, ...args);
  };
  putTab({ id, label: 'v.mp4', revision: 0, panes: [{ kind: 'video', label: 'v.mp4', target: 'v.mp4', url: '' }] });
  const root = await mount();
  return {
    revoked,
    loads: () => loads,
    video: () => document.querySelector('.visualize-pane-content video'),
    retry: () =>
      [...document.querySelectorAll('.visualize-pane-content button')].find((b) => b.textContent === 'Retry'),
    /** Unmounts without waiting for what is queued: called inside an `act`. */
    unmount: () => root.unmount(),
    cleanup: async () => {
      await act(async () => root.unmount());
      remote.source = original;
      URL.revokeObjectURL = revoke;
    },
  };
}

test('a new media session leaves a playing blob video alone: its bytes are local, nothing is read again', async () => {
  const pane = await mountVideo('v1', () => Promise.resolve({ kind: 'video', url: 'blob:test/video-1' }));
  try {
    assert.equal(pane.video().getAttribute('src'), 'blob:test/video-1');
    await act(async () => notifyMediaSessionChanged());
    await settle();
    assert.equal(pane.loads(), 1, 'no second whole-file read');
    assert.deepEqual(pane.revoked, [], 'the playing blob is not revoked');
    assert.equal(pane.video().getAttribute('src'), 'blob:test/video-1');
  } finally {
    await pane.cleanup();
  }
  assert.deepEqual(pane.revoked, ['blob:test/video-1'], 'the blob goes with its pane');
});

test('a streamed video resolves again on a new media session and plays the old URL until the new one is ready', async () => {
  let answer;
  const pane = await mountVideo('v2', (n) =>
    n === 1
      ? Promise.resolve({ kind: 'video', url: 'https://relay.test/media/a?sid=1' })
      : new Promise((resolve) => {
          answer = resolve;
        })
  );
  try {
    await act(async () => notifyMediaSessionChanged());
    await settle();
    assert.equal(pane.loads(), 2);
    assert.equal(
      pane.video().getAttribute('src'),
      'https://relay.test/media/a?sid=1',
      'kept while the new URL resolves'
    );
    await act(async () => answer({ kind: 'video', url: 'https://relay.test/media/b?sid=2' }));
    await settle();
    assert.equal(pane.video().getAttribute('src'), 'https://relay.test/media/b?sid=2');
  } finally {
    await pane.cleanup();
  }
});

test('a reload that fails keeps the video playing and offers a retry that reads it again', async () => {
  const pane = await mountVideo('v3', (n) =>
    n === 1
      ? Promise.resolve({ kind: 'video', url: 'https://relay.test/media/a?sid=1' })
      : n === 2
        ? Promise.reject(new Error('The connection to the PC was lost.'))
        : Promise.resolve({ kind: 'video', url: 'https://relay.test/media/c?sid=3' })
  );
  try {
    await act(async () => notifyMediaSessionChanged());
    await settle();
    assert.equal(pane.video().getAttribute('src'), 'https://relay.test/media/a?sid=1');
    assert.ok(pane.retry(), 'the failure is shown with a retry');
    await click(pane.retry());
    await settle();
    assert.equal(pane.loads(), 3);
    assert.equal(pane.video().getAttribute('src'), 'https://relay.test/media/c?sid=3');
    assert.equal(pane.retry(), undefined);
  } finally {
    await pane.cleanup();
  }
});

test('an entered video pane whose read fails says so with a retry, never a pane left waiting', async () => {
  const pane = await mountVideo('v4', (n) =>
    n === 1
      ? Promise.reject(new Error('The connection to the PC was lost.'))
      : Promise.resolve({ kind: 'video', url: 'blob:test/video-4' })
  );
  try {
    assert.equal(pane.video(), null);
    assert.ok(pane.retry(), 'the failed read offers a retry');
    await click(pane.retry());
    await settle();
    assert.equal(pane.loads(), 2);
    assert.equal(pane.video().getAttribute('src'), 'blob:test/video-4');
  } finally {
    await pane.cleanup();
  }
});

test('a media pane read whole shows its bytes and stops when cancelled; a retry reads it again', async () => {
  let download;
  const pane = await mountVideo('v-dl', (n, _session, _tab, _index, options) => {
    if (n > 1) return Promise.resolve({ kind: 'video', url: 'blob:test/video-dl' });
    download = options;
    return new Promise((_resolve, reject) =>
      options.signal.addEventListener('abort', () => reject(new DOMException('Cancelled', 'AbortError')))
    );
  });
  try {
    await act(async () => download.onProgress(3 * 1024 * 1024, 12 * 1024 * 1024));
    const content = () => document.querySelector('.visualize-pane-content');
    assert.equal(content().querySelector('[role="status"]').textContent, 'Downloading 3.0 MB / 12.0 MB');
    assert.equal(
      content().querySelector('[role="progressbar"]').getAttribute('aria-valuenow'),
      String(3 * 1024 * 1024)
    );
    const cancel = [...content().querySelectorAll('button')].find((button) => button.textContent === 'Cancel');
    await click(cancel);
    await settle();
    assert.equal(download.signal.aborted, true, 'the read is stopped');
    assert.match(content().textContent, /Cancelled/);
    await click(pane.retry());
    await settle();
    assert.equal(pane.loads(), 2);
    assert.equal(pane.video().getAttribute('src'), 'blob:test/video-dl');
  } finally {
    await pane.cleanup();
  }
});

test('Cancel and Retry in a split of three previews read whole act on their pane only: the split stays', async () => {
  const original = remote.source;
  const reads = new Map();
  remote.source = (_session, _tab, index, options) => {
    reads.set(index, options);
    return new Promise((_resolve, reject) =>
      options.signal.addEventListener('abort', () => reject(new DOMException('Cancelled', 'AbortError')))
    );
  };
  putTab({
    id: 'split-dl',
    label: 'shots',
    revision: 0,
    panes: [0, 1, 2].map((i) => ({ kind: 'image', label: `shot-${i}.png`, target: `shot-${i}.png`, url: '' })),
  });
  const root = await mount();
  try {
    await act(async () => {
      for (const options of reads.values()) options.onProgress(1024 * 1024, 4 * 1024 * 1024);
    });
    const cell = () => document.querySelector('[data-visualize-pane="1"]');
    const button = (label) => [...cell().querySelectorAll('button')].find((b) => b.textContent === label);
    const solo = () => document.querySelector('.visualize-pane-cell.is-solo');
    const firstRead = reads.get(1);
    await click(button('Cancel'));
    await settle();
    assert.equal(firstRead.signal.aborted, true, 'Cancel stops its read');
    assert.equal(solo(), null, 'Cancel leaves the split');
    await click(button('Retry'));
    await settle();
    assert.notEqual(reads.get(1), firstRead, 'Retry reads it again');
    assert.equal(solo(), null, 'Retry leaves the split');
    assert.equal(document.querySelectorAll('.visualize-pane-cell').length, 3);
  } finally {
    await act(async () => root.unmount());
    remote.source = original;
  }
});

/** Plays `video` as the browser would (jsdom plays nothing): `at(time)` plays to `time`, `load()` starts its source over at 0,
 *  `ready()` is its metadata, `fail(code)` its error. */
function playback(video) {
  const state = { plays: 0 };
  const set = (name, value) => Object.defineProperty(video, name, { value, writable: true, configurable: true });
  const emit = (type) => video.dispatchEvent(new window.Event(type));
  for (const [name, value] of [
    ['currentTime', 0],
    ['readyState', 0],
    ['duration', Number.NaN],
    ['paused', true],
    ['error', null],
  ]) {
    set(name, value);
  }
  video.play = () => {
    state.plays += 1;
    video.paused = false;
    emit('play');
    return Promise.resolve();
  };
  return Object.assign(state, {
    ready: () => {
      video.readyState = 1;
      video.duration = 120;
      emit('loadedmetadata');
    },
    at: (time) => {
      video.currentTime = time;
      emit('timeupdate');
    },
    load: () => {
      video.readyState = 0;
      video.currentTime = 0;
      video.paused = true;
      emit('emptied');
    },
    fail: (code) => {
      video.error = { code };
      emit('error');
    },
  });
}

test('a playing streamed video goes on from its position on the URL of a new media session', async () => {
  const pane = await mountVideo('v5', (n) =>
    Promise.resolve({ kind: 'video', url: `https://relay.test/media/v5?sid=${n}` })
  );
  try {
    const video = pane.video();
    const player = playback(video);
    player.ready();
    await act(async () => video.play());
    player.at(42);
    await act(async () => notifyMediaSessionChanged());
    await settle();
    assert.equal(pane.video(), video, 'the same element');
    assert.equal(video.getAttribute('src'), 'https://relay.test/media/v5?sid=2');
    player.load();
    player.ready();
    assert.equal(video.currentTime, 42, 'not 0 s');
    assert.equal(video.paused, false, 'still playing');
  } finally {
    await pane.cleanup();
  }
});

test('a video whose stream is refused (its lease ended) is resolved again and goes on where it was', async () => {
  const pane = await mountVideo('v6', (n) =>
    Promise.resolve({ kind: 'video', url: `https://relay.test/media/lease-${n}?sid=1` })
  );
  try {
    const video = pane.video();
    const player = playback(video);
    player.ready();
    await act(async () => video.play());
    player.at(9);
    await act(async () => player.fail(4));
    await settle();
    assert.equal(pane.loads(), 2, 'the pane read its URL again');
    assert.equal(video.getAttribute('src'), 'https://relay.test/media/lease-2?sid=1');
    player.load();
    player.ready();
    assert.equal(video.currentTime, 9);
    assert.equal(pane.retry(), undefined, 'nothing for the user to do');
  } finally {
    await pane.cleanup();
  }
});

/** The connection drops as the phone sees it: no longer connected. */
const disconnect = () => setRemoteConnectionState('reconnecting');
/** The connection comes back as the phone sees it: a new media session, then the synced connection, said connected before ready. */
const reconnect = () =>
  act(async () => {
    notifyMediaSessionChanged();
    setRemoteConnectionState('connected');
    window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
  });
const forgetConnection = () => {
  delete document.documentElement.dataset.mixdogRemoteConnection;
};

test('an entered video pane whose read the lost connection cut off loads by itself once the connection is back', async () => {
  disconnect();
  const pane = await mountVideo('v7', (n) =>
    n === 1
      ? Promise.reject(remoteConnectionInterruptedError())
      : Promise.resolve({ kind: 'video', url: 'https://relay.test/media/v7?sid=2' })
  );
  try {
    assert.equal(pane.retry(), undefined, 'a lost connection is no failure of the pane');
    assert.match(document.querySelector('.visualize-pane-content').textContent, /Loading/);
    assert.equal(pane.loads(), 1, 'nothing is read again while the connection is away');
    await reconnect();
    await settle();
    assert.equal(pane.loads(), 2, 'the first read is made again');
    assert.equal(pane.video().getAttribute('src'), 'https://relay.test/media/v7?sid=2');
  } finally {
    await pane.cleanup();
    forgetConnection();
  }
});

test('a video read whole that the lost connection cut off goes on from its bytes so far once the connection is back', async () => {
  const MiB = 1024 * 1024;
  const SIZE = 4 * MiB + 5;
  const asked = [];
  let cut = true;
  const call = async (method, params) => {
    if (method === 'visualizePaneFile')
      return { kind: 'video', mime: 'video/mp4', mtimeMs: 1, size: SIZE, rel: 'v.mp4' };
    const [, , , offset, length] = params;
    asked.push(offset);
    if (cut && offset >= 2 * MiB) throw remoteConnectionInterruptedError();
    const bytes = Math.max(0, Math.min(length, SIZE - offset));
    return {
      data: Buffer.alloc(bytes, 7).toString('base64'),
      mime: 'video/mp4',
      offset,
      size: SIZE,
      mtimeMs: 1,
      version: 'v1',
    };
  };
  const seen = [];
  disconnect();
  const pane = await mountVideo('v7r', (_n, session, tab, index, options) =>
    readRemoteVisualizePane(call, session, tab, index, undefined, undefined, {
      ...options,
      onProgress: (received, total) => {
        seen.push(received);
        options.onProgress(received, total);
      },
    })
  );
  try {
    await settle();
    const status = () => document.querySelector('.visualize-pane-content [role="status"]')?.textContent;
    assert.equal(status(), 'Downloading 2.0 MB / 4.0 MB', 'the bytes so far stay shown while the connection is away');
    assert.equal(pane.retry(), undefined);
    cut = false;
    asked.length = 0;
    await reconnect();
    await settle();
    assert.equal(pane.loads(), 2);
    assert.deepEqual(
      asked,
      [2 * MiB, 3 * MiB, 4 * MiB],
      'only the ranges not yet read are asked for, from the first missing'
    );
    assert.ok(
      seen.every((received, index) => index === 0 || received > seen[index - 1]),
      'progress never goes back'
    );
    assert.equal(pane.video().getAttribute('src'), 'blob:test/pane');
  } finally {
    await pane.cleanup();
    forgetConnection();
  }
});

test('closing a video pane whose read the lost connection cut off lets its kept bytes go', async () => {
  const MiB = 1024 * 1024;
  const SIZE = 4 * MiB + 5;
  const asked = [];
  let cut = true;
  const call = async (method, params) => {
    if (method === 'visualizePaneFile')
      return { kind: 'video', mime: 'video/mp4', mtimeMs: 1, size: SIZE, rel: 'v.mp4' };
    const [, , , offset, length] = params;
    asked.push(offset);
    if (cut && offset >= 2 * MiB) throw remoteConnectionInterruptedError();
    const bytes = Math.max(0, Math.min(length, SIZE - offset));
    return {
      data: Buffer.alloc(bytes, 7).toString('base64'),
      mime: 'video/mp4',
      offset,
      size: SIZE,
      mtimeMs: 1,
      version: 'v1',
    };
  };
  let token;
  disconnect();
  const pane = await mountVideo('v7k', (_n, session, tab, index, options) => {
    token = options.resume;
    return readRemoteVisualizePane(call, session, tab, index, undefined, undefined, options);
  });
  await settle();
  await pane.cleanup();
  forgetConnection();
  cut = false;
  asked.length = 0;
  const whole = await readRemoteVisualizePane(call, 's1', 'v7k', 0, undefined, undefined, { resume: token });
  URL.revokeObjectURL(whole.url);
  assert.equal(asked[0], 0, 'nothing is held for a pane that is gone');
});

test('a download that started over because the file changed says so', async () => {
  const pane = await mountVideo('v7c', (_n, _session, _tab, _index, options) => {
    options.onProgress(3 * 1024 * 1024, 8 * 1024 * 1024);
    options.onRestart();
    options.onProgress(1024 * 1024, 9 * 1024 * 1024);
    return new Promise(() => {});
  });
  try {
    const content = document.querySelector('.visualize-pane-content');
    assert.equal(content.querySelector('[role="status"]').textContent, 'Downloading 1.0 MB / 9.0 MB');
    assert.match(content.textContent, /The file changed, so the download started over\./);
  } finally {
    await pane.cleanup();
  }
});

test('a read whose interruption surfaces after the new connection was already ready loads again at once', async () => {
  disconnect();
  let cutOff;
  const pane = await mountVideo('v7b', (n) =>
    n === 1
      ? new Promise((_resolve, reject) => {
          cutOff = () => reject(remoteConnectionInterruptedError());
        })
      : Promise.resolve({ kind: 'video', url: 'https://relay.test/media/v7b?sid=2' })
  );
  try {
    // The replacement connection syncs first; the read reports its interruption only after its queued parts gave up.
    await reconnect();
    await settle();
    assert.equal(pane.loads(), 1);
    await act(async () => cutOff());
    await settle();
    assert.equal(pane.loads(), 2, 'the read is made again without another connection cycle');
    assert.equal(pane.video().getAttribute('src'), 'https://relay.test/media/v7b?sid=2');
  } finally {
    await pane.cleanup();
    forgetConnection();
  }
});

test('an entered video pane whose read failed with no message offers a retry', async () => {
  const pane = await mountVideo('v8', () => Promise.reject(new Error('')));
  try {
    assert.ok(pane.retry(), 'the failure offers a retry, not a pane left loading');
    await reconnect();
    await settle();
    assert.equal(pane.loads(), 1, 'a real failure is not read again on its own');
  } finally {
    await pane.cleanup();
    forgetConnection();
  }
});

test('a playing video whose reload failed goes on where it was in the player the failure shows', async () => {
  const pane = await mountVideo('v9', (n) =>
    n === 1
      ? Promise.resolve({ kind: 'video', url: 'https://relay.test/media/v9?sid=1' })
      : Promise.reject(new Error('The connection to the PC was lost.'))
  );
  try {
    const video = pane.video();
    const player = playback(video);
    player.ready();
    await act(async () => video.play());
    player.at(42);
    await act(async () => notifyMediaSessionChanged());
    await settle();
    assert.ok(pane.retry(), 'the failed reload is shown');
    const shown = pane.video();
    assert.equal(shown.getAttribute('src'), 'https://relay.test/media/v9?sid=1');
    const again = playback(shown);
    again.ready();
    assert.equal(shown.currentTime, 42, 'not 0 s');
    assert.equal(shown.paused, false, 'still playing');
  } finally {
    await pane.cleanup();
  }
});

test('a renewal that resolves the same URL leaves a retry, not a dead player', async () => {
  const pane = await mountVideo('v10', () =>
    Promise.resolve({ kind: 'video', url: 'https://relay.test/media/v10?sid=1' })
  );
  try {
    const player = playback(pane.video());
    player.ready();
    await act(async () => player.fail(4));
    await settle();
    assert.equal(pane.loads(), 2, 'the URL was resolved again');
    assert.ok(pane.retry(), 'the unchanged URL is the item failing');
  } finally {
    await pane.cleanup();
  }
});

test('a renewed URL that fails before it plays leaves a retry', async () => {
  const pane = await mountVideo('v11', (n) =>
    Promise.resolve({ kind: 'video', url: `https://relay.test/media/v11-${n}?sid=1` })
  );
  try {
    const video = pane.video();
    const player = playback(video);
    player.ready();
    await act(async () => player.fail(4));
    await settle();
    assert.equal(video.getAttribute('src'), 'https://relay.test/media/v11-2?sid=1');
    assert.equal(pane.retry(), undefined);
    player.load();
    await act(async () => player.fail(4));
    await settle();
    assert.ok(pane.retry(), 'the replacement failing too is shown');
    await click(pane.retry());
    await settle();
    assert.equal(pane.loads(), 3);
    assert.equal(pane.retry(), undefined);
  } finally {
    await pane.cleanup();
  }
});

test('a video that never plays is renewed once: the player the failure is shown around renews nothing more', async () => {
  const pane = await mountVideo('v11b', (n) =>
    Promise.resolve({ kind: 'video', url: `https://relay.test/media/v11b-${n}?sid=1` })
  );
  try {
    await act(async () => playback(pane.video()).fail(4));
    await settle();
    assert.equal(pane.loads(), 2, 'the URL was resolved again, once');
    await act(async () => playback(pane.video()).fail(4));
    await settle();
    assert.ok(pane.retry(), 'the renewed URL failing too is shown');
    // The failure is shown around a new player, which loads the same broken resource and fails again.
    for (let round = 0; round < 3; round += 1) {
      await act(async () => playback(pane.video()).fail(4));
      await settle();
    }
    assert.equal(pane.loads(), 2, 'no further renewal');
    assert.ok(pane.retry(), 'the failure stays shown with its retry');
  } finally {
    await pane.cleanup();
  }
});

test('Retry on a lasting media failure lets its next failure be renewed once more', async () => {
  const pane = await mountVideo('v11e', (n) =>
    Promise.resolve({ kind: 'video', url: `https://relay.test/media/v11e-${n}?sid=1` })
  );
  try {
    await act(async () => playback(pane.video()).fail(4));
    await settle();
    await act(async () => playback(pane.video()).fail(4));
    await settle();
    assert.equal(pane.loads(), 2);
    assert.ok(pane.retry());
    await click(pane.retry());
    await settle();
    assert.equal(pane.loads(), 3, 'Retry read it again');
    await act(async () => playback(pane.video()).fail(4));
    await settle();
    assert.equal(pane.loads(), 4, 'the failure after Retry is renewed');
    await act(async () => playback(pane.video()).fail(4));
    await settle();
    assert.equal(pane.loads(), 4, 'once');
    assert.ok(pane.retry());
  } finally {
    await pane.cleanup();
  }
});

test('a video whose metadata reads but whose frames do not decode is renewed once, whatever URL or player it is on', async () => {
  const pane = await mountVideo('v11d', (n) =>
    Promise.resolve({ kind: 'video', url: `https://relay.test/media/v11d-${n}?sid=1` })
  );
  try {
    for (let round = 0; round < 4; round += 1) {
      const player = playback(pane.video());
      player.ready();
      await act(async () => player.fail(3));
      await settle();
    }
    assert.equal(pane.loads(), 2, 'one renewal for the failure of the resource');
    assert.ok(pane.retry(), 'then a lasting failure with its retry');
  } finally {
    await pane.cleanup();
  }
});

test('a URL resolved in a media session that changed while it was resolved is never shown: it is resolved again', async () => {
  let answer;
  const pane = await mountVideo('v11c', (n) =>
    n === 1
      ? new Promise((resolve) => {
          answer = resolve;
        })
      : Promise.resolve({ kind: 'video', url: 'https://relay.test/media/v11c?sid=2' })
  );
  try {
    await act(async () => notifyMediaSessionChanged());
    await settle();
    await act(async () => answer({ kind: 'video', url: 'https://relay.test/media/v11c?sid=1' }));
    await settle();
    assert.equal(pane.loads(), 2, 'the stale result made the pane resolve again');
    assert.equal(pane.video().getAttribute('src'), 'https://relay.test/media/v11c?sid=2');
  } finally {
    await pane.cleanup();
  }
});

test('a blob read whole that resolves as the pane leaves, before it is shown, is revoked', async () => {
  let answer;
  const pane = await mountVideo(
    'v12',
    () =>
      new Promise((resolve) => {
        answer = resolve;
      })
  );
  await act(async () => {
    answer({ kind: 'video', url: 'blob:test/video-12' });
    await new Promise((resolve) => setImmediate(resolve));
    pane.unmount();
  });
  await pane.cleanup();
  assert.deepEqual(pane.revoked, ['blob:test/video-12']);
});

test('a remote PDF pane shows page images; without them it falls back to the blob frame', async () => {
  putTab({
    id: 'r2',
    label: 'r.pdf',
    revision: 0,
    panes: [page, { kind: 'pdf', label: 'r.pdf', target: 'r.pdf', url: '' }],
  });
  let root = await mount();
  try {
    const image = document.querySelector('.visualize-document-pages img');
    assert.equal(image.getAttribute('src'), 'data:image/png;base64,UE5H');
    assert.deepEqual(pageCalls[0].slice(0, 3), ['s1', 'r2', 1]);
    assert.deepEqual(pageCalls[0][3].pages, [1]);
  } finally {
    await act(async () => root.unmount());
  }
  remote.pages = async () => {
    throw new Error('Unknown method visualizePanePages');
  };
  putTab({
    id: 'r3',
    label: 'r.pdf',
    revision: 0,
    panes: [page, { kind: 'pdf', label: 'r.pdf', target: 'r.pdf', url: '' }],
  });
  root = await mount();
  try {
    await settle();
    assert.equal(document.querySelector('.visualize-document-pages'), null);
    assert.equal(document.querySelectorAll('.visualize-pane-content iframe')[1].getAttribute('src'), 'blob:test/pane');
    // Fallback PDF renders in Chromium's viewer iframe: panel zoom must not stretch its zoom layer.
    await click(document.querySelector('[aria-label="Zoom in"]'));
    const layers = [...document.querySelectorAll('.visualize-zoom-layer')];
    assert.equal(layers[0].style.transform, 'scale(1.25)', 'HTML pane still scales');
    assert.equal(layers[1].style.transform, '', 'fallback PDF viewer iframe is not stretched by panel zoom');
    // Soloing the fallback PDF pane removes panel zoom controls because Chromium's viewer owns zoom.
    await click(document.querySelector('.visualize-view-pick[data-pane="1"]'));
    assert.equal(document.querySelector('[aria-label="Zoom in"]'), null);
  } finally {
    await act(async () => root.unmount());
  }
});

/** The answer that carries page `number` of a remote PDF of five. */
const pdfPage = (number) => ({
  format: 'pdf',
  mtimeMs: 1,
  size: 9,
  pageCount: 5,
  pages: [{ page: number, width: 10, height: 14, mime: 'image/png', base64: `UE5H${number}` }],
});

test("a remote PDF pane shows each page as it comes, in order, without waiting for the batch's last", async () => {
  const waiting = new Map();
  remote.pages = (_session, _tab, _index, { pages }) =>
    pages[0] === 1 ? Promise.resolve(pdfPage(1)) : new Promise((resolve) => waiting.set(pages.join(), resolve));
  putTab({ id: 'r5', label: 'r.pdf', revision: 0, panes: [{ kind: 'pdf', label: 'r.pdf', target: 'r.pdf', url: '' }] });
  const root = await mount();
  const shown = () => [...document.querySelectorAll('.visualize-document-pages img')].map((image) => image.alt);
  const arrive = async (number) => {
    waiting.get(String(number))(pdfPage(number));
    await settle();
  };
  try {
    await settle();
    assert.deepEqual([...waiting.keys()], ['2', '3', '4', '5'], 'the next pages are asked for side by side');
    await arrive(2);
    assert.deepEqual(shown(), ['r.pdf 1', 'r.pdf 2']);
    await arrive(4);
    assert.deepEqual(shown(), ['r.pdf 1', 'r.pdf 2'], 'a page waits for the one before it');
    await arrive(3);
    assert.deepEqual(shown(), ['r.pdf 1', 'r.pdf 2', 'r.pdf 3', 'r.pdf 4']);
    await arrive(5);
    assert.equal(document.querySelector('.visualize-document-more'), null);
  } finally {
    await act(async () => root.unmount());
  }
});

test('a page of a remote PDF that cannot be read says so, whatever the others of its batch answer', async () => {
  const waiting = new Map();
  remote.pages = (_session, _tab, _index, { pages: [number] }) => {
    if (number === 1) return Promise.resolve(pdfPage(number));
    return new Promise((resolve, reject) => waiting.set(number, { resolve: () => resolve(pdfPage(number)), reject }));
  };
  putTab({ id: 'r6', label: 'r.pdf', revision: 0, panes: [{ kind: 'pdf', label: 'r.pdf', target: 'r.pdf', url: '' }] });
  const root = await mount();
  try {
    await settle();
    await act(async () => {
      waiting.get(2).reject(new Error('Page 2 is damaged.'));
      for (const number of [3, 4, 5]) waiting.get(number).resolve();
    });
    await settle();
    assert.equal(document.querySelectorAll('.visualize-document-pages img').length, 1);
    assert.equal(document.querySelector('.visualize-document-more')?.textContent, 'Page 2 is damaged.');
  } finally {
    await act(async () => root.unmount());
  }
});

test('a remote PDF pane still loads its pages after a StrictMode effect replay', async () => {
  remote.pages = async () => ({
    format: 'pdf',
    mtimeMs: 1,
    size: 9,
    pageCount: 1,
    pages: [{ page: 1, width: 10, height: 14, mime: 'image/png', base64: 'UE5H' }],
  });
  putTab({
    id: 'r2s',
    label: 'r.pdf',
    revision: 0,
    panes: [page, { kind: 'pdf', label: 'r.pdf', target: 'r.pdf', url: '' }],
  });
  const root = createRoot(document.getElementById('root'));
  await act(async () =>
    root.render(
      React.createElement(
        React.StrictMode,
        null,
        React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} })
      )
    )
  );
  await settle();
  try {
    assert.equal(
      document.querySelector('.visualize-document-pages img')?.getAttribute('src'),
      'data:image/png;base64,UE5H'
    );
  } finally {
    await act(async () => root.unmount());
  }
});

test('the remote header’s external open downloads the view; ⋯ offers PNG / PDF export', async () => {
  putTab({ id: 'r4', label: 'a.html', revision: 0, panes: [page] });
  const root = await mount();
  try {
    const external = document.querySelector('.visualize-pane .dock-header-external');
    assert.equal(external.getAttribute('aria-label'), 'Download / Share');
    assert.equal(external.disabled, false);
    const labels = (await openMenu()).map((button) => button.textContent);
    for (const label of ['Save as PNG', 'Save as PDF']) {
      assert.ok(
        labels.some((text) => text.includes(label)),
        label
      );
    }
  } finally {
    await act(async () => root.unmount());
  }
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

test('a remote inline pane files its render report with the id the host issued it', async () => {
  commands.length = 0;
  putTab({
    id: 'r5',
    label: 'flow',
    revision: 0,
    panes: [
      {
        kind: 'inline',
        label: 'flow',
        target: 'flow',
        url: '',
        inline: { kind: 'svg', source: '<svg/>' },
        renderId: 'remote-id',
      },
    ],
  });
  const root = await mount();
  try {
    const rendered = () => commands.find((command) => command.action === 'render');
    while (!rendered()) await act(() => new Promise((resolve) => setImmediate(resolve)));
    const report = rendered();
    assert.deepEqual(report && { ...report, error: undefined }, {
      sessionId: 's1',
      tabId: 'r5',
      action: 'render',
      pane: 0,
      renderId: 'remote-id',
      error: undefined,
    });
  } finally {
    await act(async () => root.unmount());
  }
});

test('an inline pane whose source could not be read says why, and Retry reads it again', async (t) => {
  const answers = [
    async () => {
      throw new Error('mixdog remote call timed out.');
    },
    async () => {
      throw remoteConnectionInterruptedError();
    },
    async () => ({ kind: 'svg', source: '<svg/>' }),
  ];
  let reads = 0;
  window.mixdogDesktop.visualizePaneInline = () => answers[reads++]();
  t.after(() => delete window.mixdogDesktop.visualizePaneInline);
  setRemoteConnectionState('connected');
  putTab({
    id: 'r10',
    label: 'flow',
    revision: 0,
    panes: [
      {
        kind: 'inline',
        label: 'flow',
        target: 'flow',
        url: '',
        inline: { kind: 'svg', source: '', deferred: true },
      },
    ],
  });
  const root = await mount();
  const shown = () => document.querySelector('.visualize-pane-content');
  try {
    assert.match(shown().textContent, /timed out/);
    setRemoteConnectionState('reconnecting');
    await click([...shown().querySelectorAll('button')].find((button) => button.textContent === 'Retry'));
    await settle();
    assert.equal(reads, 2);
    assert.match(shown().textContent, /Loading/, 'a read cut off with the connection did not fail');
    setRemoteConnectionState('connected');
    await act(async () => window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT)));
    await settle();
    assert.equal(reads, 3, 'it is made again once the connection is back');
    assert.doesNotMatch(shown().textContent, /timed out|Retry/);
  } finally {
    await act(async () => root.unmount());
  }
});

test('a moving picture of a paired device goes to the relay’s preview frame only where frames have processes of their own', async (t) => {
  t.after(() => delete navigator.userAgentData);
  const source = '<svg><style>@keyframes a{to{opacity:0}}*{animation:a 1s infinite}</style><path d="M0 0H9"/></svg>';
  const cases = [
    ['Chrome', ['Chromium', 'Google Chrome'], true],
    ['the phone app', ['Chromium', 'Android WebView'], false],
    ['Safari', null, false],
  ];
  for (const [browser, names, apart] of cases) {
    const userAgentData = names && { brands: names.map((brand) => ({ brand })) };
    Object.defineProperty(navigator, 'userAgentData', { configurable: true, value: userAgentData ?? undefined });
    putTab({
      id: `moving ${browser}`,
      label: 'flow',
      revision: 0,
      panes: [{ kind: 'inline', label: 'flow', target: 'flow', url: '', inline: { kind: 'svg', source } }],
    });
    const root = await mount();
    try {
      const frame = () => document.querySelector('.visualize-pane iframe');
      while (!frame()) await act(() => new Promise((resolve) => setImmediate(resolve)));
      const { src, srcdoc } = frame();
      assert.deepEqual(
        [src, frame().getAttribute('sandbox'), srcdoc.includes('@keyframes')],
        apart ? ['https://relay.test/preview-frame', 'allow-scripts', false] : ['', 'allow-same-origin', true],
        browser
      );
    } finally {
      await act(async () => root.unmount());
    }
  }
});

test('a hidden kept remote live image revokes its blob URL when missing, does not refetch across return and switch-away, and reloads on recovery', async () => {
  const originalSource = remote.source;
  const originalRevoke = URL.revokeObjectURL;
  const loadsByTab = new Map();
  const revoked = [];
  URL.revokeObjectURL = (url) => revoked.push(url);
  remote.source = async (_session, tabId) => {
    const count = (loadsByTab.get(tabId) ?? 0) + 1;
    loadsByTab.set(tabId, count);
    return { kind: 'image', url: `blob:test/${tabId}-${count}` };
  };

  const show = async (tabs, active) => {
    await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
    await settle();
  };
  const remoteImage = (label, extra = {}) => ({ kind: 'image', label, target: label, url: '', ...extra });
  const tabA = (extra = {}) => ({ id: 'rm-a', label: 'a.png', revision: 0, panes: [remoteImage('a.png')], ...extra });
  const tabB = { id: 'rm-b', label: 'b.png', revision: 0, panes: [remoteImage('b.png')] };
  const tabC = { id: 'rm-c', label: 'c.png', revision: 0, panes: [remoteImage('c.png')] };

  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tabA(), tabB, tabC], active: 'rm-a' } });
  const root = await mount();
  try {
    assert.equal(loadsByTab.get('rm-a'), 1);
    assert.ok(document.querySelector('img[src="blob:test/rm-a-1"]'));

    await show([tabA(), tabB, tabC], 'rm-c');
    await show([tabA(), tabB, tabC], 'rm-b');
    assert.equal(loadsByTab.get('rm-a'), 1);
    assert.equal(loadsByTab.get('rm-b'), 1);
    assert.equal(loadsByTab.get('rm-c'), 1);
    assert.deepEqual(revoked, []);
    assert.ok(document.querySelector('img[src="blob:test/rm-a-1"]'), 'non-missing kept remote image stays mounted');

    await show([tabA({ missing: true }), tabB, tabC], 'rm-b');
    assert.equal(document.querySelector('img[src="blob:test/rm-a-1"]'), null, 'hidden missing remote image unmounts');
    assert.deepEqual(revoked, ['blob:test/rm-a-1'], 'hidden missing remote image revokes its blob URL');
    assert.equal(document.querySelector('.visualize-body[data-kept] [role="status"]'), null);
    assert.ok(document.querySelector('img[src="blob:test/rm-b-1"]'), 'active sibling stays mounted');
    assert.ok(document.querySelector('img[src="blob:test/rm-c-1"]'), 'non-missing kept sibling stays mounted');
    assert.equal(loadsByTab.get('rm-a'), 1);

    await show([tabA({ missing: true }), tabB, tabC], 'rm-a');
    assert.match(
      document.querySelector('[data-visualize-body][data-visualize-tab="rm-a"] [role="status"]')?.textContent ?? '',
      /This file was removed/
    );
    assert.equal(loadsByTab.get('rm-a'), 1, 'returning to missing tab does not refetch');

    await show([tabA({ missing: true }), tabB, tabC], 'rm-b');
    assert.equal(document.querySelector('img[src="blob:test/rm-a-1"]'), null);
    assert.equal(document.querySelector('img[src="blob:test/rm-a-2"]'), null);
    assert.equal(loadsByTab.get('rm-a'), 1, 'switching away from missing tab does not refetch');
    assert.deepEqual(revoked, ['blob:test/rm-a-1']);

    const recoveredA = tabA({ revision: 1 });
    await show([recoveredA, tabB, tabC], 'rm-b');
    assert.equal(loadsByTab.get('rm-a'), 1, 'a new revision nobody sees is not fetched');
    assert.deepEqual(revoked, ['blob:test/rm-a-1']);

    await show([recoveredA, tabB, tabC], 'rm-a');
    assert.equal(loadsByTab.get('rm-a'), 2, 'switching to the recovered tab fetches it once');
    assert.ok(document.querySelector('[data-visualize-body][data-visualize-tab="rm-a"] img[src="blob:test/rm-a-2"]'));
    assert.equal(document.querySelector('[data-visualize-body] [role="status"]'), null);
  } finally {
    await act(async () => root.unmount());
    remote.source = originalSource;
    URL.revokeObjectURL = originalRevoke;
  }
  assert.deepEqual(
    [...revoked].sort(),
    ['blob:test/rm-a-1', 'blob:test/rm-a-2', 'blob:test/rm-b-1', 'blob:test/rm-c-1'],
    'all remote blob URLs revoke cleanly on unmount'
  );
});

test('a missing hidden image aborts its remote read and revokes a late result', async () => {
  const originalSource = remote.source;
  const originalRevoke = URL.revokeObjectURL;
  const revoked = [];
  const pending = Promise.withResolvers();
  let inFlightSignal;
  URL.revokeObjectURL = (url) => revoked.push(url);
  remote.source = async (_session, tabId, _index, options) => {
    if (tabId !== 'rm-flight') return { kind: 'image', url: 'blob:test/active' };
    inFlightSignal = options.signal;
    return pending.promise;
  };
  const tab = (id, missing = false) => ({
    id,
    label: id,
    revision: 0,
    missing,
    panes: [{ kind: 'image', label: id, target: `${id}.png`, url: '' }],
  });
  const show = (active, missing) =>
    act(async () =>
      applyVisualizeEvent({
        sessionId: 's1',
        state: { sessionId: 's1', tabs: [tab('rm-flight', missing), tab('rm-active')], active },
      })
    );
  await show('rm-flight', false);
  const root = await mount();
  try {
    await show('rm-active', false);
    assert.equal(inFlightSignal.aborted, false);
    await show('rm-active', true);
    assert.equal(inFlightSignal.aborted, true, 'missing hidden live image aborts its in-flight fetch');

    await act(async () => pending.resolve({ kind: 'image', url: 'blob:test/rm-flight-stale' }));
    assert.deepEqual(revoked, ['blob:test/rm-flight-stale'], 'stale late-resolving blob URL is revoked immediately');
    assert.equal(document.querySelector('img[src="blob:test/rm-flight-stale"]'), null);
  } finally {
    await act(async () => root.unmount());
    remote.source = originalSource;
    URL.revokeObjectURL = originalRevoke;
  }
});

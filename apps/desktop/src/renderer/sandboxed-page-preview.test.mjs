// The sandboxed page frame never adds in-frame history entries: on a phone
// such an entry takes the Back press meant for the app's panel.
import assert from 'node:assert/strict';
import test, { mock } from 'node:test';

import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://relay.test/' },
  expose: ['window'],
});

const { loadSandboxedPage } = await import(
  './sandboxed-page-preview.ts'
);

function fakeFrame() {
  const replaced = [];
  const srcs = [];
  const listeners = new Set();
  return {
    replaced,
    srcs,
    style: { visibility: '' },
    addEventListener: (type, listener) => type === 'load' && listeners.add(listener),
    removeEventListener: (type, listener) => type === 'load' && listeners.delete(listener),
    fireLoad: () => {
      for (const listener of [...listeners]) listener();
    },
    contentWindow: { location: { replace: (url) => replaced.push(url) }, postMessage() {} },
    set src(value) {
      srcs.push(value);
    },
    removeAttribute() {},
  };
}

/** The page in `contentWindow` says `type`. */
const say = (contentWindow, type) =>
  window.dispatchEvent(new window.MessageEvent('message', { data: { type }, source: contentWindow }));

test('onShown waits for the page’s paint report; only a scriptless srcdoc fallback is shown by its load', () => {
  const frame = fakeFrame();
  let shown = 0;
  const unload = loadSandboxedPage(frame, '<p>a</p>', () => (shown += 1));
  const fromFrame = (type) => say(frame.contentWindow, type);
  fromFrame('mixdog-preview-ready');
  frame.fireLoad(); // /preview-frame itself
  frame.fireLoad(); // the document written into it
  assert.equal(frame.style.visibility, '', 'the load unhides the frame');
  assert.equal(shown, 0, 'a load is not a paint');
  fromFrame('mixdog-preview-painted');
  fromFrame('mixdog-preview-painted');
  assert.equal(shown, 1);
  unload();

  // No relay frame answered: the srcdoc fallback runs no script, so its load is the paint.
  mock.timers.enable({ apis: ['setTimeout'] });
  const fallback = fakeFrame();
  let fallbackShown = 0;
  const unloadFallback = loadSandboxedPage(fallback, '<p>b</p>', () => (fallbackShown += 1));
  fallback.fireLoad(); // /preview-frame, which never says it is ready
  mock.timers.tick(3100);
  mock.timers.reset();
  assert.equal(fallbackShown, 0);
  fallback.fireLoad(); // the srcdoc document
  assert.equal(fallbackShown, 1);
  unloadFallback();

  // Cleaned up first: never reported.
  const early = fakeFrame();
  let earlyShown = 0;
  loadSandboxedPage(early, '<p>c</p>', () => (earlyShown += 1))();
  assert.equal(earlyShown, 0);
});

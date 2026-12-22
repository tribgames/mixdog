// The sandboxed page frame never adds in-frame history entries: on a phone
// such an entry takes the Back press meant for the app's panel.
import assert from 'node:assert/strict';
import test, { mock } from 'node:test';

import { JSDOM } from 'jsdom';

import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://relay.test/' },
  expose: ['window'],
});

const { loadSandboxedPage, openSandboxedPagePreview, sandboxedPageDocument } = await import(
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

test('a frame that shows a page reloads by replacing its entry, never by a pushed navigation', () => {
  const frame = fakeFrame();
  const first = loadSandboxedPage(frame, '<p>a</p>');
  assert.deepEqual([frame.srcs, frame.replaced], [['/preview-frame'], []]);
  first();
  const second = loadSandboxedPage(frame, '<p>b</p>');
  assert.deepEqual(frame.srcs, ['/preview-frame'], 'no second src navigation');
  assert.deepEqual(frame.replaced, ['https://relay.test/preview-frame']);
  second();
  // Another frame starts with its own first load.
  const other = fakeFrame();
  loadSandboxedPage(other, '<p>c</p>')();
  assert.deepEqual(other.srcs, ['/preview-frame']);
});

test("the frame stays hidden (the panel's background shows) until the page itself has loaded, never the blank white /preview-frame", () => {
  const frame = fakeFrame();
  const unload = loadSandboxedPage(frame, '<p>a</p>');
  assert.equal(frame.style.visibility, 'hidden');
  frame.fireLoad(); // /preview-frame itself
  assert.equal(frame.style.visibility, 'hidden', 'the blank relay page is not shown');
  frame.fireLoad(); // the document written into it
  assert.equal(frame.style.visibility, '');
  unload();

  // The page's first paint shows it before a slow image ends its load; the
  // blank /preview-frame's own messages do not.
  const slow = fakeFrame();
  const unloadSlow = loadSandboxedPage(slow, '<img src="https://slow.test/x.png">');
  const fromFrame = (type) =>
    window.dispatchEvent(new window.MessageEvent('message', { data: { type }, source: slow.contentWindow }));
  fromFrame('mixdog-preview-painted');
  assert.equal(slow.style.visibility, 'hidden', 'nothing is posted into the frame yet');
  fromFrame('mixdog-preview-ready');
  slow.fireLoad(); // /preview-frame itself
  fromFrame('mixdog-preview-painted');
  assert.equal(slow.style.visibility, '');
  unloadSlow();

  // A frame cleaned up before its page loaded is not left hidden.
  const early = fakeFrame();
  loadSandboxedPage(early, '<p>b</p>')();
  assert.equal(early.style.visibility, '');
});

test('onShown waits for the page’s paint report; only a scriptless srcdoc fallback is shown by its load', () => {
  const frame = fakeFrame();
  let shown = 0;
  const unload = loadSandboxedPage(frame, '<p>a</p>', () => (shown += 1));
  const fromFrame = (type) =>
    window.dispatchEvent(new window.MessageEvent('message', { data: { type }, source: frame.contentWindow }));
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

test('a page whose pictures load late is shown at its first paint, reported with them in it, and whole where no script runs', async () => {
  const frame = fakeFrame();
  let shown = 0;
  const whole = async () => '<p>whole</p>';
  const unload = loadSandboxedPage(frame, '<p>a</p>', () => (shown += 1), whole);
  const fromFrame = (type) =>
    window.dispatchEvent(new window.MessageEvent('message', { data: { type }, source: frame.contentWindow }));
  fromFrame('mixdog-preview-ready');
  fromFrame('mixdog-preview-painted');
  assert.deepEqual([frame.style.visibility, shown], ['', 0]);
  fromFrame('mixdog-page-media-shown');
  assert.equal(shown, 1);
  unload();

  mock.timers.enable({ apis: ['setTimeout'] });
  const fallback = fakeFrame();
  let fallbackShown = 0;
  let arrive;
  const unloadFallback = loadSandboxedPage(
    fallback,
    '<p>b</p>',
    () => (fallbackShown += 1),
    () => new Promise((resolve) => (arrive = resolve))
  );
  fallback.fireLoad(); // /preview-frame, which never says it is ready
  mock.timers.tick(20_000);
  mock.timers.reset();
  assert.equal(fallback.srcdoc, undefined);
  arrive('<p>whole</p>');
  await new Promise((resolve) => setTimeout(resolve));
  assert.match(fallback.srcdoc, /whole/);
  assert.equal(fallback.style.visibility, 'hidden');
  fallback.fireLoad(); // the srcdoc document
  assert.deepEqual([fallback.style.visibility, fallbackShown], ['', 1]);
  unloadFallback();
});

/** A frame that keeps what it is posted, and answers for the page in it. */
function talkingFrame() {
  const frame = fakeFrame();
  const sent = [];
  frame.contentWindow.postMessage = (message) => sent.push(message);
  const fromFrame = async (type) => {
    window.dispatchEvent(new window.MessageEvent('message', { data: { type }, source: frame.contentWindow }));
    await new Promise((resolve) => setTimeout(resolve));
  };
  const parts = () => sent.filter(({ type }) => type === 'mixdog-preview-part');
  return { frame, sent, fromFrame, parts };
}

test('a long page goes to its frame from its start on, and the rest of it once that has painted', async () => {
  const page = `<!doctype html><html><head></head><body>${'<p>some text</p>'.repeat(40_000)}</body></html>`;
  const { frame, sent, fromFrame, parts } = talkingFrame();
  let shown = 0;
  const unload = loadSandboxedPage(frame, page, () => (shown += 1));
  await fromFrame('mixdog-preview-started');
  assert.deepEqual([sent.length, frame.style.visibility], [0, 'hidden'], 'nothing was started yet');
  await fromFrame('mixdog-preview-ready');
  assert.equal(sent[0].type, 'mixdog-preview-document');
  assert.equal(parts().length, 1);
  assert.ok(parts()[0].html.length < page.length / 2 && !parts()[0].last);
  frame.fireLoad(); // /preview-frame itself
  frame.fireLoad(); // the document that writes the page
  assert.equal(frame.style.visibility, 'hidden', 'neither is the page');

  await fromFrame('mixdog-preview-started');
  assert.deepEqual([frame.style.visibility, shown], ['', 0], 'its start shows; the page is not all there');
  assert.deepEqual(
    parts().map(({ last }) => last),
    [undefined, true]
  );
  assert.ok(
    parts()
      .map(({ html }) => html)
      .join('') === sandboxedPageDocument(page)
  );
  await fromFrame('mixdog-preview-started');
  await fromFrame('mixdog-preview-painted');
  assert.deepEqual([parts().length, shown], [2, 1]);
  unload();
});

test('a page whose rest is on its way is continued with it, or written again when that changed its start', async () => {
  const start = '<html><body><p>one</p><p>';
  const whole = '<html><body><p>one</p><p>two</p></body></html>';
  const load = async (rest) => {
    const talking = talkingFrame();
    const unload = loadSandboxedPage(talking.frame, start, undefined, undefined, rest);
    await talking.fromFrame('mixdog-preview-ready');
    await talking.fromFrame('mixdog-preview-started');
    return { ...talking, unload };
  };
  const joined = ({ parts }) =>
    parts()
      .map(({ html }) => html)
      .join('');

  const continued = await load(async () => whole);
  assert.equal(joined(continued), sandboxedPageDocument(whole));
  assert.deepEqual(continued.frame.replaced, []);
  continued.unload();

  const failed = await load(async () => {
    throw new Error('This file changed while it was being read.');
  });
  assert.equal(joined(failed), sandboxedPageDocument(start), 'what was shown stays');
  assert.equal(failed.parts().at(-1).last, true);
  failed.unload();

  const other = await load(async () => '<html><body>moved<p>one</p></body></html>');
  assert.equal(other.parts().length, 1);
  assert.deepEqual(other.frame.replaced, ['https://relay.test/preview-frame']);
  assert.equal(other.frame.style.visibility, 'hidden');
  await other.fromFrame('mixdog-preview-ready');
  assert.match(other.sent.at(-1).html, /moved<p>one/);
  assert.equal(other.sent.at(-1).type, 'mixdog-preview-document');
  await other.fromFrame('mixdog-preview-painted');
  assert.equal(other.frame.style.visibility, '');
  other.unload();

  // No relay frame answered: the scriptless page still asks for the rest, whose failure is told where it is asked for.
  mock.timers.enable({ apis: ['setTimeout'] });
  const fallback = fakeFrame();
  let asked = 0;
  const fail = async () => {
    asked += 1;
    throw new Error('This file changed while it was being read.');
  };
  const unloadFallback = loadSandboxedPage(fallback, start, undefined, async () => whole, fail);
  mock.timers.tick(3100);
  mock.timers.reset();
  await new Promise((resolve) => setTimeout(resolve));
  assert.deepEqual([asked, fallback.srcdoc], [1, sandboxedPageDocument(start)]);
  unloadFallback();

  // Closed while the rest was on its way: nothing is posted into whatever the frame shows next.
  let arrive;
  const closed = await load(() => new Promise((resolve) => (arrive = resolve)));
  closed.unload();
  arrive(whole);
  await new Promise((resolve) => setTimeout(resolve));
  assert.equal(closed.parts().length, 1);
});

test('closing the full-window viewer lets its page go, whose stopped rest is no failure to tell', async () => {
  let closed = 0;
  let stop;
  const rest = () => new Promise((_, reject) => (stop = reject));
  openSandboxedPagePreview({ html: '<p>start', rest, close: () => (closed += 1) }, 'a.html');
  const overlay = document.querySelector('[role="dialog"]');
  const { contentWindow } = overlay.querySelector('iframe');
  contentWindow.postMessage = () => {};
  for (const type of ['mixdog-preview-ready', 'mixdog-preview-started'])
    window.dispatchEvent(new window.MessageEvent('message', { data: { type }, source: contentWindow }));
  overlay.querySelector('button').click();
  assert.deepEqual([overlay.isConnected, closed], [false, 1]);
  stop(new DOMException('Cancelled', 'AbortError'));
  await new Promise((resolve) => setTimeout(resolve));
  assert.equal(overlay.querySelector('[role="status"]'), null);
});

test("a page's #anchor links replace the frame's entry; its own pushState is untouched", () => {
  const html = sandboxedPageDocument('<html><head></head><body><a id="go" href="#part">part</a></body></html>');
  // Inside a frame: the page script does nothing in a top window.
  const inner = new JSDOM('<!doctype html><body></body>', {
    url: 'https://relay.test/',
    runScripts: 'dangerously',
    pretendToBeVisual: true,
  });
  const frame = inner.window.document.createElement('iframe');
  inner.window.document.body.append(frame);
  const doc = frame.contentWindow.document;
  doc.open();
  doc.write(html);
  doc.close();
  const win = frame.contentWindow;
  // The page's own history API is left alone (its routes keep Back/Forward).
  assert.equal(win.history.pushState, win.History.prototype.pushState);
  const before = win.history.length;
  const click = new win.MouseEvent('click', { bubbles: true, cancelable: true, button: 0 });
  doc.getElementById('go').dispatchEvent(click);
  assert.equal(click.defaultPrevented, true, 'the anchor click does not push a fragment entry');
  assert.equal(win.history.length, before);
});

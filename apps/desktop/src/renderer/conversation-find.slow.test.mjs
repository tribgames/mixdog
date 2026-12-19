import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

// React DOM reads the DOM it runs in once, as it loads: it loads over one, or it never hears an input event.
const boot = new JSDOM('');
globalThis.window = boot.window;
globalThis.document = boot.window.document;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { createPortal } = await import('react-dom');

// The conversation's find bar over the virtual transcript list, as a pane mounts both: a match is opened through the
// reader's place, marked once its row is mounted, and nothing else moves the view.
const VIEWPORT = 400;
const ROW = 100;
const h = React.createElement;

function installLayout(dom, heights) {
  const viewport = dom.window.document.getElementById('viewport');
  const flowRowTops = () => {
    const space = viewport.querySelector('.transcript-virtual-space');
    const tops = new Map();
    if (!space) return { tops, total: 0 };
    const topSpacer =
      Number.parseFloat(space.querySelector('.transcript-virtual-spacer-top')?.style.height || '0') || 0;
    const bottomSpacer =
      Number.parseFloat(space.querySelector('.transcript-virtual-spacer-bottom')?.style.height || '0') || 0;
    let cursor = topSpacer;
    for (const row of space.querySelectorAll('.transcript-virtual-row')) {
      tops.set(row, cursor);
      cursor += heights.get(row.dataset?.timelineKey) ?? 0;
    }
    return { tops, total: cursor + bottomSpacer };
  };
  const spacerHeight = () => flowRowTops().total;
  let top = 0;
  Object.defineProperties(viewport, {
    clientHeight: { configurable: true, get: () => VIEWPORT },
    offsetHeight: { configurable: true, get: () => VIEWPORT },
    clientWidth: { configurable: true, get: () => 600 },
    offsetWidth: { configurable: true, get: () => 600 },
    scrollHeight: { configurable: true, get: () => Math.max(VIEWPORT, spacerHeight()) },
    scrollTop: {
      configurable: true,
      get: () => top,
      set: (value) => {
        top = Math.max(0, Math.min(Number(value) || 0, Math.max(0, spacerHeight() - VIEWPORT)));
      },
    },
  });
  viewport.scrollTo = ({ top: next }) => {
    viewport.scrollTop = next;
  };
  const rowTop = (element) => (flowRowTops().tops.get(element) ?? 0) - viewport.scrollTop;
  dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (this === viewport)
      return { top: 0, bottom: VIEWPORT, height: VIEWPORT, left: 0, right: 600, width: 600, x: 0, y: 0 };
    if (heights.has(this.dataset?.timelineKey)) {
      const height = heights.get(this.dataset.timelineKey) ?? 0;
      const y = rowTop(this);
      return { top: y, bottom: y + height, height, left: 0, right: 600, width: 600, x: 0, y };
    }
    return { top: 0, bottom: 0, height: 0, left: 0, right: 0, width: 0, x: 0, y: 0 };
  };
  const observers = new Set();
  class FakeResizeObserver {
    constructor(callback) {
      this.callback = callback;
      this.targets = new Set();
      observers.add(this);
    }
    observe(target) {
      this.targets.add(target);
    }
    unobserve(target) {
      this.targets.delete(target);
    }
    disconnect() {
      this.targets.clear();
      observers.delete(this);
    }
  }
  const deliver = () => {
    for (const observer of [...observers]) {
      const entries = [...observer.targets]
        .filter((target) => target.isConnected)
        .map((target) => {
          const height = target === viewport ? VIEWPORT : (heights.get(target.dataset?.timelineKey) ?? 0);
          return {
            target,
            borderBoxSize: [{ blockSize: height, inlineSize: 600 }],
            contentRect: { height, width: 600 },
          };
        });
      if (entries.length) observer.callback(entries, observer);
    }
  };
  return { viewport, deliver, FakeResizeObserver, rowTop };
}

/** A highlight registry as Chromium keeps one: named sets of ranges. */
class FakeHighlight extends Set {
  priority = 0;
}

/** The markdown worker, answering the parses it was sent only when told to. There from the start: the worker host
 *  remembers one it could not make for good. */
const markdownWorker = (() => {
  const sent = [];
  let worker = null;
  globalThis.Worker = class FakeMarkdownWorker {
    handlers = new Map();
    constructor() {
      worker = this;
    }
    addEventListener(type, listener) {
      this.handlers.set(type, listener);
    }
    postMessage(message) {
      sent.push(message);
    }
    terminate() {}
  };
  return {
    answerAll: () =>
      act(async () => {
        const { parseMarkdownToHast } = await import('./markdown-ast.ts');
        // The host sends its next parse once the one before is answered.
        while (sent.length) {
          const message = sent.shift();
          worker?.handlers.get('message')?.({ data: { id: message.id, root: parseMarkdownToHast(message.text) } });
        }
      }),
  };
})();

let mounts = 0;

/** `panel`: the conversation is a dock's sub-agent panel, in no pane, under its own reader scope. `follow`: the pane's
 *  real follow (use-transcript-follow.ts) drives the list's end and the find's moves, on the clock `follow` gives.
 *  `sizes`: a row's height by its index, where it is not `ROW`. `body`: what a row's message body shows, where it is not
 *  its text in one paragraph (null). */
async function mountFind(
  t,
  texts,
  { older = null, panel = false, follow: clock = null, sizes = {}, body = null } = {}
) {
  mounts += 1;
  const session = `s${mounts}`;
  const dom = new JSDOM("<div id='viewport'></div><div id='bar'></div><textarea id='composer'></textarea>", {
    url: 'http://localhost/',
    pretendToBeVisual: true,
  });
  const heights = new Map();
  const { viewport, deliver, FakeResizeObserver, rowTop } = installLayout(dom, heights);
  const globals = {
    window: dom.window,
    document: dom.window.document,
    ResizeObserver: FakeResizeObserver,
    MutationObserver: dom.window.MutationObserver,
    HTMLElement: dom.window.HTMLElement,
    Element: dom.window.Element,
    Node: dom.window.Node,
    CSS: { highlights: new Map() },
    Highlight: FakeHighlight,
  };
  const previous = new Map(Object.keys(globals).map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  dom.window.ResizeObserver = FakeResizeObserver;
  for (const [key, value] of Object.entries(globals)) {
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
  }
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const { TranscriptList } = await import('./TranscriptList.tsx');
  const { useTranscriptFollow } = await import('./use-transcript-follow.ts');
  const { ConversationFindBar, useConversationFind } = await import('./ConversationFindBar.tsx');
  const { PaneKeyContext } = await import('./pane-key-context.ts');
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  const { ReaderPlaceScope, keepReaderPlaces, pendingReaderPlace, voidReaderPlace } = await import(
    './transcript-list-reader-place.ts'
  );
  // The pane holds a tab of the session, as the workspace tells it (PaneWorkspace.tsx); a panel's session is no tab.
  if (!panel) keepReaderPlaces(new Map([['pane-1', new Set([session, 'main'])]]));
  const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');

  const made = new Map();
  const rowOf = (index, text, room) => {
    const key = `row-${index}`;
    heights.set(key, sizes[index] ?? ROW);
    const held = made.get(key);
    if (held?.item.text === text && held.item.room === room) return held;
    const item = room
      ? { kind: 'notice', id: `m-${index}`, text, room }
      : { kind: 'assistant', id: `m-${index}`, text };
    const row = {
      _tag: 'AssistantPart',
      key,
      turnKey: `turn-${index}`,
      item: setHistoryPositions(item, `p-${index}`, `p-${index}`),
    };
    made.set(key, row);
    return row;
  };
  const rowsOf = (entries) => entries.map(([index, text, room]) => rowOf(index, text, room));
  const viewportRef = { current: viewport };
  const renderRow = (row) =>
    h(
      'article',
      { className: 'message assistant' },
      h('div', { className: 'message-body' }, body?.(row) ?? h('p', null, row.item.text))
    );
  const state = { find: null, follow: null, paused: 0, ends: 0, ranges: 0 };
  // Every range the marks are built from.
  const createRange = dom.window.document.createRange.bind(dom.window.document);
  dom.window.document.createRange = () => {
    state.ranges += 1;
    return createRange();
  };
  const scrollToEndRef = { current: () => {} };
  const setAnchorBottomRef = { current: () => {} };
  const contentRef = { current: null };
  function Body({ rows, olderHistory, follow }) {
    const find = useConversationFind({
      rows,
      sessionKey: session,
      sessionId: session,
      viewport: viewportRef,
      pauseFollow: () => {
        state.paused += 1;
        follow?.pause();
      },
      toEnd: () => {
        state.ends += 1;
        follow?.resume();
      },
      older: olderHistory,
      offered: false,
    });
    state.find = find;
    return [
      createPortal(
        h(TranscriptList, {
          sessionKey: session,
          rows,
          viewport: viewportRef,
          content: contentRef,
          shouldAnchorBottom: follow ? follow.following : surface.following,
          scrollToEndRef,
          ...(follow ? { setAnchorBottomRef } : {}),
          renderRow,
          markProgrammaticScroll: follow ? follow.markProgrammaticScroll : () => {},
          hasScrollGesture: follow ? follow.hasScrollGesture : () => false,
          ...(follow
            ? { hasTouchScroll: follow.holdsScrollCorrections, touchHoldsCorrections: follow.touchHoldsCorrections }
            : {}),
          onSelectionAutoScroll: () => {},
        }),
        viewport,
        'list'
      ),
      find.open ? h(ConversationFindBar, { key: 'bar', find }) : null,
    ];
  }
  function Following(props) {
    const follow = useTranscriptFollow({
      viewport: viewportRef,
      content: contentRef,
      sessionKey: session,
      setAnchorBottomRef,
      scrollToEndRef,
    });
    state.follow = follow;
    // The transcript's scroll handler (conversation-pane-transcript.tsx).
    React.useEffect(() => {
      const onScroll = () => follow.handleScroll();
      viewport.addEventListener('scroll', onScroll);
      return () => viewport.removeEventListener('scroll', onScroll);
    }, [follow]);
    return h(Body, { ...props, follow });
  }
  const barRoot = createRoot(dom.window.document.getElementById('bar'));
  // One tree, as a conversation is: the list's rows go into the viewport, the bar beside it.
  // The panel's surface: shown or hidden by its dock, following its end or not.
  const surface = { shown: true, following: false };
  const owner = (children) =>
    h(
      SurfaceActiveContext.Provider,
      { value: surface.shown },
      panel
        ? h(ReaderPlaceScope, { session, shown: surface.shown }, children)
        : h(PaneKeyContext.Provider, { value: 'pane-1' }, children)
    );
  const realNow = Date.now;
  if (clock) Date.now = () => clock.now;
  let rows = rowsOf(texts);
  const render = (nextRows = rows, olderHistory = older) =>
    act(async () => {
      rows = nextRows;
      barRoot.render(owner(h(clock ? Following : Body, { rows, olderHistory })));
    });
  const settle = async () => {
    for (let pass = 0; pass < 6; pass += 1) {
      await act(async () => {
        deliver();
        viewport.dispatchEvent(new dom.window.Event('scroll'));
        await new Promise((resolve) => dom.window.requestAnimationFrame(resolve));
      });
    }
  };
  const input = () => dom.window.document.querySelector('.conversation-find-input');
  const type = async (text) => {
    const field = input();
    const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set;
    await act(async () => {
      setter.call(field, text);
      field.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    });
    await settle();
  };
  const key = async (name, init = {}) => {
    await act(async () => {
      dom.window.document.activeElement.dispatchEvent(
        new dom.window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...init })
      );
    });
    await settle();
  };
  const count = () => dom.window.document.querySelector('.conversation-find-count')?.textContent ?? null;
  const currentRow = () => viewport.querySelector('.transcript-virtual-row[data-find-current]');
  const marked = (name) => [...(globalThis.CSS.highlights.get(name) ?? [])];
  const rowElement = (rowKey) => viewport.querySelector(`.transcript-virtual-row[data-timeline-key="${rowKey}"]`);
  t.after(async () => {
    await act(async () => {
      barRoot.unmount();
    });
    voidReaderPlace('pane-1', session);
    Date.now = realNow;
    dom.window.close();
    for (const [name, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
      else delete globalThis[name];
    }
  });
  await render();
  await settle();
  return {
    dom,
    viewport,
    state,
    render,
    rowsOf,
    settle,
    input,
    type,
    key,
    count,
    currentRow,
    marked,
    rowElement,
    rowTop,
    session,
    surface,
    pendingPlace: () => pendingReaderPlace('pane-1', session),
  };
}

const filler = (count, hits = {}) =>
  Array.from({ length: count }, (_, index) => [index, hits[index] ?? `Filler message ${index}.`]);

test('a match in a row the list has not mounted is opened mid-view and marked once mounted', async (t) => {
  const view = await mountFind(t, filler(40, { 35: 'The virtual scroll Needle is here.' }));
  assert.equal(view.rowElement('row-35'), null, 'the matching row starts unmounted');
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.equal(view.count(), '1/1 messages');
  assert.equal(view.state.paused, 1, 'follow is let go before the reader is opened at the match');
  assert.equal(view.pendingPlace(), null, 'the list took the place');
  const row = view.rowElement('row-35');
  assert.ok(row, 'the matching row is mounted');
  const top = view.rowTop(row);
  assert.ok(top >= 0 && top + ROW <= VIEWPORT, `the row is in view (top ${top})`);
  assert.equal(row.getAttribute('data-find-current'), 'text');
  const [current] = view.marked('conversation-find-current');
  assert.equal(current?.toString(), 'Needle');
  assert.ok(row.contains(current.startContainer));
});

/** Ranges lie where their text runs down a row `tall` high: as far into the row as they are into its text. Returns a
 *  range's top on screen. */
function layTextDown(view, tall) {
  const rangeTop = (range) => {
    const row = range.startContainer.parentElement.closest('.transcript-virtual-row');
    const walker = view.dom.window.document.createTreeWalker(row, 4 /* NodeFilter.SHOW_TEXT */);
    let before = 0;
    let total = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node === range.startContainer) before = total + range.startOffset;
      total += node.nodeValue.length;
    }
    return view.rowTop(row) + (tall * before) / total;
  };
  view.dom.window.Range.prototype.getBoundingClientRect = function getBoundingClientRect() {
    const top = rangeTop(this);
    return { top, bottom: top + 20, height: 20, left: 0, right: 60, width: 60, x: 0, y: top };
  };
  return rangeTop;
}

test('a match deep in a row taller than the view is put mid-view, not the row’s top', async (t) => {
  const TALL = 2000;
  const text = `${'Long reply line. '.repeat(100)}The Needle is here. ${'Tail line. '.repeat(10)}`;
  const view = await mountFind(t, filler(40, { 35: text }), { sizes: { 35: TALL } });
  const rangeTop = layTextDown(view, TALL);
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.equal(view.count(), '1/1 messages');
  const row = view.rowElement('row-35');
  assert.ok(row, 'the matching row is mounted');
  const [current] = view.marked('conversation-find-current');
  assert.equal(current?.toString(), 'Needle');
  const middle = rangeTop(current) + 10;
  assert.ok(Math.abs(middle - VIEWPORT / 2) <= 1, `the match is mid-view (its middle at ${middle})`);
});

test('a long reply not parsed yet when the find opens it is put mid-view at its match once its text shows', async (t) => {
  const TALL = 2000;
  const { SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS } = await import('./markdown-worker-client.ts');
  const { MarkdownResponse } = await import('./MarkdownResponse.tsx');
  const text = `${'Long reply line. '.repeat(300)}The Needle is here. ${'Tail line. '.repeat(30)}`;
  assert.ok(text.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the reply parses off the main thread');
  await markdownWorker.answerAll();
  // An older reply, far from where the list enters and from the rows it parses ahead: never mounted, never parsed.
  const view = await mountFind(t, filler(80, { 60: text }), {
    sizes: { 60: TALL },
    body: (row) => (row.key === 'row-60' ? h(MarkdownResponse, { text: row.item.text, streaming: false }) : null),
  });
  assert.equal(view.rowElement('row-60'), null, 'the reply starts unmounted');
  const rangeTop = layTextDown(view, TALL);
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.equal(view.count(), '1/1 messages');
  const row = view.rowElement('row-60');
  assert.ok(row?.querySelector('[data-transcript-pending]'), 'the reply had no parse when the reader was put on it');
  await markdownWorker.answerAll();
  await view.settle();
  assert.equal(row.querySelector('[data-transcript-pending]'), null, 'the reply shows its parse');
  const [current] = view.marked('conversation-find-current');
  assert.equal(current?.toString(), 'Needle');
  const middle = rangeTop(current) + 10;
  assert.ok(Math.abs(middle - VIEWPORT / 2) <= 1, `the match is mid-view (its middle at ${middle})`);
});

test('a match in a block parked out of the DOM is put mid-view where it falls in the block’s box', async (t) => {
  const TALL = 6 * VIEWPORT;
  const BOX_TOP = 200;
  const { MarkdownBlock } = await import('./markdown-block.tsx');
  const block = `${'Parked line. '.repeat(200)}The Needle is here. ${'Parked line. '.repeat(200)}`;
  const box = { height: 2000, before: 0, after: 0, beside: ['intro', 'outro'], basis: '', text: block };
  const parking = { subscribe: () => () => {}, parked: (id) => (id === 'middle' ? box : null), sync: () => {} };
  const view = await mountFind(t, filler(40, { 35: block }), {
    sizes: { 35: TALL },
    body: (row) =>
      row.key === 'row-35'
        ? [
            h('p', { key: 'intro' }, 'Intro.'),
            h(MarkdownBlock, { key: 'middle', id: 'middle', parking }, h('p', null, block)),
            h('p', { key: 'outro' }, 'Outro.'),
          ]
        : null,
  });
  const proto = view.dom.window.HTMLElement.prototype;
  const laidOut = proto.getBoundingClientRect;
  proto.getBoundingClientRect = function getBoundingClientRect() {
    if (!this.hasAttribute('data-md-parked')) return laidOut.call(this);
    const top = view.rowTop(this.closest('.transcript-virtual-row')) + BOX_TOP;
    return { top, bottom: top + box.height, height: box.height, left: 0, right: 600, width: 600, x: 0, y: top };
  };
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.equal(view.count(), '1/1 messages');
  const row = view.rowElement('row-35');
  assert.ok(row?.querySelector('[data-md-parked]'), 'the block holding the match is parked');
  const match = view.rowTop(row) + BOX_TOP + (box.height * block.indexOf('Needle')) / block.length;
  assert.ok(Math.abs(match - VIEWPORT / 2) <= 1, `the match is mid-view (at ${match})`);
});

test('Enter and Shift+Enter step through the matching messages and wrap at either end', async (t) => {
  const view = await mountFind(t, filler(40, { 5: 'needle five', 20: 'needle twenty', 35: 'needle thirty-five' }));
  await act(async () => view.state.find.openFind());
  await view.type('NEEDLE');
  const at = () => [view.count(), view.currentRow()?.dataset.timelineKey];
  assert.deepEqual(at(), ['1/3 messages', 'row-5']);
  await view.key('Enter');
  assert.deepEqual(at(), ['2/3 messages', 'row-20']);
  await view.key('Enter');
  assert.deepEqual(at(), ['3/3 messages', 'row-35']);
  await view.key('Enter');
  assert.deepEqual(at(), ['1/3 messages', 'row-5'], 'past the last it wraps to the first');
  await view.key('Enter', { shiftKey: true });
  assert.deepEqual(at(), ['3/3 messages', 'row-35'], 'before the first it wraps to the last');
  // The other mounted matches keep their weak marks; the current one alone is strong.
  assert.equal(view.marked('conversation-find-current').length, 1);
});

test('a room member’s words are a match the steps open and mark like any reply', async (t) => {
  const entries = filler(40, { 5: 'needle five' });
  entries[35] = [35, 'The member said the Needle is here.', { kind: 'speech', speaker: 'rel', name: 'Release' }];
  const view = await mountFind(t, entries);
  assert.equal(view.rowElement('row-35'), null, 'the member’s row starts unmounted');
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.equal(view.count(), '1/2 messages');
  await view.key('Enter');
  assert.equal(view.count(), '2/2 messages');
  const row = view.rowElement('row-35');
  assert.ok(row, 'the member’s row is mounted');
  const top = view.rowTop(row);
  assert.ok(top >= 0 && top + ROW <= VIEWPORT, `the row is in view (top ${top})`);
  assert.equal(row.getAttribute('data-find-current'), 'text');
  const [current] = view.marked('conversation-find-current');
  assert.equal(current?.toString(), 'Needle');
  assert.ok(row.contains(current.startContainer));
});

test('loading earlier history keeps the current match and the view where they are', async (t) => {
  let loads = 0;
  const older = {
    load: () => {
      loads += 1;
    },
    reading: false,
  };
  const late = filler(40, { 30: 'needle one', 35: 'needle two' }).slice(20);
  const view = await mountFind(t, late, { older });
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  await view.key('Enter');
  assert.deepEqual([view.count(), view.currentRow()?.dataset.timelineKey], ['2/2 messages', 'row-35']);
  const scope = view.dom.window.document.querySelector('.conversation-find-scope button');
  assert.ok(scope, 'the scope line offers the earlier history');
  await act(async () => scope.click());
  assert.equal(loads, 1);
  const before = view.rowTop(view.rowElement('row-35'));
  const paused = view.state.paused;
  // The page lands above the rows held, with a match of its own, and it reaches the conversation's start.
  await view.render(view.rowsOf(filler(40, { 10: 'needle zero', 30: 'needle one', 35: 'needle two' })), null);
  await view.settle();
  assert.deepEqual([view.count(), view.currentRow()?.dataset.timelineKey], ['3/3 messages', 'row-35']);
  assert.equal(view.rowTop(view.rowElement('row-35')), before, 'the current match stays where the reader saw it');
  assert.equal(view.state.paused, paused, 'no new jump');
  assert.equal(view.dom.window.document.querySelector('.conversation-find-scope'), null, 'the whole history is held');
});

test('Esc closes the bar and gives focus back to where it was', async (t) => {
  const view = await mountFind(t, filler(10, { 3: 'needle' }));
  const composer = view.dom.window.document.getElementById('composer');
  composer.focus();
  await act(async () => view.state.find.openFind());
  assert.equal(view.dom.window.document.activeElement, view.input());
  await view.type('needle');
  await view.key('Escape');
  assert.equal(view.input(), null, 'the bar is closed');
  assert.equal(view.dom.window.document.activeElement, composer);
  assert.equal(view.currentRow(), null, 'the marks are cleared');
  assert.equal(view.marked('conversation-find').length + view.marked('conversation-find-current').length, 0);
});

test('a reply arriving while the bar is open changes the count, not the view or the current match', async (t) => {
  const view = await mountFind(t, filler(30, { 4: 'needle' }));
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  const top = view.viewport.scrollTop;
  const paused = view.state.paused;
  await view.render(view.rowsOf(filler(31, { 4: 'needle', 30: 'another needle' })));
  await view.settle();
  assert.deepEqual([view.count(), view.currentRow()?.dataset.timelineKey], ['1/2 messages', 'row-4']);
  assert.equal(view.viewport.scrollTop, top);
  assert.equal(view.state.paused, paused);
  assert.equal(view.dom.window.document.activeElement, view.input(), 'focus stays in the find field');
});

// The panes' tabs it tells stay told for the tests after it; a panel's scope is no tab.
test('a find in a sub-agent panel opens its own unmounted match and leaves the main pane’s place alone', async (t) => {
  const { keepReaderPlaces, openReaderPlace, pendingReaderPlace, readerPlace, voidReaderPlace } = await import(
    './transcript-list-reader-place.ts'
  );
  // The main pane holds a tab of its session, its reader handed a place there; the panel's session is no tab.
  keepReaderPlaces(new Map([['pane-1', new Set(['main'])]]));
  openReaderPlace('pane-1', 'main', { position: 'p-main', top: 40 });
  const mainPlace = readerPlace('pane-1', 'main');
  t.after(() => voidReaderPlace('pane-1', 'main'));
  const view = await mountFind(t, filler(40, { 35: 'The panel needle.' }), { panel: true });
  assert.equal(view.rowElement('row-35'), null, 'the matching row starts unmounted');
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.equal(view.count(), '1/1 messages');
  assert.equal(view.state.paused, 1);
  const row = view.rowElement('row-35');
  assert.ok(row, 'the panel opened its reader at the match');
  const top = view.rowTop(row);
  assert.ok(top >= 0 && top + ROW <= VIEWPORT, `the row is in view (top ${top})`);
  assert.equal(row.getAttribute('data-find-current'), 'text');
  assert.equal(view.marked('conversation-find-current')[0]?.toString(), 'needle');
  assert.equal(readerPlace('pane-1', 'main'), mainPlace, "the main pane's place is the one it had");
  assert.equal(pendingReaderPlace('pane-1', 'main'), mainPlace, 'still waiting for its own list');
  assert.equal(readerPlace('pane-1', view.session), null, 'nothing was kept for the panel under the pane');
});

test('a sub-agent panel covered and shown again after a find stands where its reader left it, and follows once they return to the end', async (t) => {
  const { readerPlaceCount } = await import('./transcript-list-reader-place.ts');
  const before = readerPlaceCount();
  const clock = { now: 7_000_000 };
  const view = await mountFind(t, filler(40, { 12: 'The panel needle.' }), { panel: true, follow: clock });
  const end = () => view.viewport.scrollHeight - VIEWPORT;
  assert.equal(view.state.follow.following, true, 'the panel follows its end');
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.ok(view.rowElement('row-12'), 'the find opened the panel at its match');
  assert.equal(view.state.follow.following, false, 'the move let go of the end');
  assert.equal(readerPlaceCount(), before + 1, 'the match is held while the find is open');
  clock.now += 2_000;
  await view.key('Escape');
  assert.equal(readerPlaceCount(), before, 'closing the find lets go of it');
  assert.ok(view.rowElement('row-12'), 'and the view stays at the match');
  // The reader scrolls on a little, then the dock hides the panel and shows it again.
  clock.now += 2_000;
  await act(async () =>
    view.state.follow.handleWheel({ deltaY: 100, target: view.viewport, currentTarget: view.viewport })
  );
  await act(async () => {
    view.viewport.scrollTop += 100;
    view.viewport.dispatchEvent(new view.dom.window.Event('scroll'));
  });
  clock.now += 2_000;
  await view.settle();
  assert.equal(view.state.follow.following, false, 'the reader is still above the end');
  const left = view.viewport.scrollTop;
  view.surface.shown = false;
  await view.render();
  await view.settle();
  assert.equal(readerPlaceCount(), before, 'hidden, the panel keeps no place of its reader');
  view.surface.shown = true;
  await view.render();
  await view.settle();
  assert.equal(readerPlaceCount(), before);
  assert.equal(view.viewport.scrollTop, left, 'shown again, the reader is where they were');
  assert.equal(view.state.follow.following, false, 'and is not taken to the end');
  // The reader scrolls back down to the end: follow is theirs again.
  clock.now += 2_000;
  await act(async () =>
    view.state.follow.handleWheel({ deltaY: 400, target: view.viewport, currentTarget: view.viewport })
  );
  await act(async () => {
    view.viewport.scrollTop = end();
    view.viewport.dispatchEvent(new view.dom.window.Event('scroll'));
  });
  clock.now += 2_000;
  await view.settle();
  assert.equal(view.state.follow.following, true, 'standing at the end follows again');
  // A new message arrives: the panel follows it.
  await view.render(view.rowsOf(filler(41, { 12: 'The panel needle.' })));
  await view.settle();
  assert.equal(view.viewport.scrollTop, end(), 'the new message is followed');
  assert.ok(view.rowElement('row-40'), 'the new message is on screen');
});

test('a reply streaming into a mounted row marks that row again, and no other', async (t) => {
  const view = await mountFind(
    t,
    filler(20, { 0: 'needle zero', 1: 'needle one', 2: 'needle two', 3: 'needle three' })
  );
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.equal(view.marked('conversation-find').length + view.marked('conversation-find-current').length, 4);
  view.state.ranges = 0;
  const text = view.rowElement('row-2').querySelector('p').firstChild;
  await act(async () => {
    text.data = 'needle two, and another needle';
  });
  assert.equal(view.state.ranges, 2, "only the touched row's matches are built again");
  assert.equal(view.marked('conversation-find').length + view.marked('conversation-find-current').length, 5);
});

test('closing the find leaves the view at the match; follow comes back as for any reader who returns to the end', async (t) => {
  const clock = { now: 5_000_000 };
  const view = await mountFind(t, filler(40, { 10: 'an older needle' }), { follow: clock });
  const end = () => view.viewport.scrollHeight - VIEWPORT;
  assert.equal(view.state.follow.following, true, 'the pane follows its end');
  assert.equal(view.viewport.scrollTop, end());
  const composer = view.dom.window.document.getElementById('composer');
  composer.focus();
  await act(async () => view.state.find.openFind());
  await view.type('needle');
  assert.equal(view.state.follow.following, false, 'the move let go of the end');
  const row = view.rowElement('row-10');
  assert.ok(row && view.rowTop(row) >= 0 && view.rowTop(row) + ROW <= VIEWPORT, 'the match is in view');
  clock.now += 2_000;
  await view.key('Escape');
  assert.equal(view.input(), null, 'the bar is closed');
  assert.equal(view.dom.window.document.activeElement, composer);
  assert.ok(view.rowTop(view.rowElement('row-10')) >= 0, 'the view stays at the match');
  assert.equal(view.state.follow.following, false, 'closing does not jump to the end');
  assert.equal(view.pendingPlace(), null, 'no place is left waiting');
  // The reader scrolls back down to the end: follow is theirs again.
  clock.now += 2_000;
  await act(async () =>
    view.state.follow.handleWheel({ deltaY: 400, target: view.viewport, currentTarget: view.viewport })
  );
  await act(async () => {
    view.viewport.scrollTop = end();
    view.viewport.dispatchEvent(new view.dom.window.Event('scroll'));
  });
  clock.now += 2_000;
  await view.settle();
  assert.equal(view.state.follow.following, true, 'standing at the end follows again');
  assert.equal(view.viewport.scrollTop, end());
});

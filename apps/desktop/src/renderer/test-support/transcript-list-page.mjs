// A conversation list in Chrome over the app's own styles, behind the cover a visit opens under, with what each event
// costs it counted (`window.work`).
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import puppeteer from 'puppeteer-core';
import { appStyles } from './app-styles.mjs';
import { build } from './cached-build.mjs';
import { pageAssets } from './page-assets.mjs';
import { warmPage } from './shared-chrome.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS } from './virtual-clock.mjs';

const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { setHistoryPositions } from '../../../../packages/protocol-client/src/rows.ts';
  import { wantsMarkdownParse } from './markdown-worker-client';
  import { saveReplyStyle } from './reply-style-store';
  import { Conversation, conversationState, pane, session, setConversation as set } from './test-support/conversation';
  import { settledReplyText } from './transcript-list-markdown-prefetch';
  import { openReaderPlace, owedReaderPlace } from './transcript-list-reader-place';
  import { toggleToolActivityExpandAll } from './tool-activity-expansion';
  import { wholeRows } from './turn-fold';

  const view = () => document.querySelector('.transcript');
  const frame = () => new Promise(requestAnimationFrame);
  /** The page stands: neither its text nor its place has moved for 8 frames. */
  const settle = async () => {
    let still = 0;
    let last = '';
    while (still < 8) {
      await frame();
      const box = view();
      const next = [box.scrollTop, box.scrollHeight, box.textContent.length].join();
      still = next === last ? still + 1 : 0;
      last = next;
    }
  };
  const rowsShown = () => document.querySelectorAll('.transcript-virtual-row').length;
  const rowOf = key => document.querySelector('.transcript-virtual-row[data-timeline-key="' + CSS.escape(key) + '"]');
  /** How much of the view, in px, stands without its rows. */
  const blank = () => {
    const port = view().getBoundingClientRect();
    const above = document.querySelector('.transcript-virtual-spacer-top').getBoundingClientRect().bottom - port.top;
    const last = [...document.querySelectorAll('.transcript-virtual-row:not([data-pinned-outside])')].at(-1);
    const below = Number(last.dataset.index) === pane.rows.length - 1 ? 0 : port.bottom - last.getBoundingClientRect().bottom;
    return Math.round(Math.max(0, Math.min(port.height, above)) + Math.max(0, Math.min(port.height, below)));
  };
  /** \`blank\` as a frame that takes the view \`by\` px paints it: before the list hears of the scroll. */
  const blankOn = by => {
    const port = view();
    const at = port.scrollTop;
    port.scrollTop = at + by;
    const px = blank();
    port.scrollTop = at;
    return px;
  };
  /** How much of the view, in px, stands without what its replies say: rows not mounted, a reply still to parse, blocks out
   *  of the page. */
  const unshown = () => {
    const port = view().getBoundingClientRect();
    const inView = box => Math.max(0, Math.min(box.bottom, port.bottom) - Math.max(box.top, port.top));
    let px = blank();
    for (const row of document.querySelectorAll('.transcript-virtual-row')) {
      if (inView(row.getBoundingClientRect()) === 0) continue;
      const waits = row.querySelector('.markdown > [data-transcript-pending]:only-child');
      if (waits) px += inView(row.getBoundingClientRect());
      else for (const box of row.querySelectorAll('[data-md-parked]')) px += inView(box.getBoundingClientRect());
    }
    return Math.round(px);
  };
  const topOf = box => box.getBoundingClientRect().top;
  /** The block of a reply, or the row, in the middle of the view: the next one down where that is between two (a reply's
   *  row starts far over the line read). */
  const underEye = () => {
    const port = view().getBoundingClientRect();
    let box = null;
    for (let y = port.top + port.height / 2; !box; y += 4) {
      const line = document.elementFromPoint(port.left + port.width / 2, y);
      box = line.closest('[data-md-unit]') ?? (line.closest('.markdown') ? null : line.closest('.transcript-virtual-row'));
    }
    return { box, top: topOf(box) };
  };
  const rowsInView = () => {
    const port = view().getBoundingClientRect();
    return [...document.querySelectorAll('.transcript-virtual-row')].filter(row => {
      const box = row.getBoundingClientRect();
      return box.bottom > port.top && box.top < port.bottom;
    });
  };

  let root = null;
  const mount = () => flushSync(() => { root = createRoot(document.getElementById('root')); root.render(<Conversation />); });
  /** Reads the page as the next frame paints it: after its callbacks, and after every observer of size made before. */
  const asPainted = read => new Promise(resolve => requestAnimationFrame(() => {
    const observer = new ResizeObserver(() => { observer.disconnect(); resolve(read()); });
    observer.observe(document.body);
  }));
  /** The text blocks in view, by reply and block, and where each stands. */
  const linesInView = () => {
    const port = view().getBoundingClientRect();
    const lines = new Map();
    for (const box of document.querySelectorAll('.markdown > [data-md-unit]')) {
      const { top, bottom } = box.getBoundingClientRect();
      if (bottom > port.top && top < port.bottom) lines.set(box.closest('.transcript-virtual-row').dataset.timelineKey + box.dataset.mdUnit, top - port.top);
    }
    return lines;
  };

  window.fixture = {
    /** What the worst frame \`act\` brings, as painted, leaves unshown, and how far a line in view moves from one frame to
     *  the next, until the page stands. */
    async painted(act, ...args) {
      const worst = { unshown: 0, moved: 0 };
      let lines = new Map();
      let still = 0;
      act?.(...args);
      while (still < 20) {
        const seen = await asPainted(() => view() && view().style.visibility !== 'hidden' ? { lines: linesInView(), unshown: unshown() } : null);
        if (!seen) { still = 0; continue; }
        let moved = 0;
        for (const [key, top] of seen.lines) if (lines.has(key)) moved = Math.max(moved, Math.abs(top - lines.get(key)));
        still = seen.unshown === 0 && moved < 1 ? still + 1 : 0;
        lines = seen.lines;
        worst.unshown = Math.max(worst.unshown, seen.unshown);
        worst.moved = Math.max(worst.moved, Math.round(moved));
      }
      return worst;
    },
    /** \`act\` opens a conversation, and in the frame that first shows it, or \`later\` frames after, the reader begins with
     *  \`begin\`: what each of \`steps\` (in views, one a frame) shows blank as it is painted unheard. */
    async blankAtOpening(act, begin, steps, later = 0) {
      act();
      while (!(await asPainted(() => view()?.style.visibility !== 'hidden')));
      if (later > 0) window.fixture[begin](Math.sign(steps[0]));
      for (let at = 0; at < later; at += 1) await frame();
      const blanks = [];
      for (const step of steps) {
        if (later === 0) window.fixture[begin](Math.sign(step));
        pane.follow.pause();
        window.fixture.scroll(step * view().clientHeight);
        blanks.push(blank());
        await frame();
      }
      return blanks;
    },
    /** A finger comes down on the view and stays there. */
    finger() {
      const target = rowsInView()[0];
      const box = target.getBoundingClientRect();
      const touch = new Touch({ identifier: 1, target, clientX: box.left + 20, clientY: 400 });
      target.dispatchEvent(new TouchEvent('touchstart', { bubbles: true, cancelable: true, touches: [touch], targetTouches: [touch], changedTouches: [touch] }));
    },
    key(sign) { view().dispatchEvent(new KeyboardEvent('keydown', { key: sign < 0 ? 'PageUp' : 'PageDown', bubbles: true })); },
    /** The conversation is left for another and come back to. */
    async leave() { set({ active: false }); await settle(); },
    comeBack() { set({ active: true, visit: conversationState().visit + 1 }); },
    /** A part of the first row in view that takes a size only the frame's layout tells of, and then \`px\` more of its row. */
    async lateRow(px) {
      const [row] = rowsInView();
      const part = document.createElement('i');
      part.style.cssText = 'position:absolute;height:1px;width:var(--late-part,1px)';
      row.append(part);
      await settle();
      const observer = new ResizeObserver(([{ contentRect }]) => {
        if (contentRect.width < 2) return;
        observer.disconnect();
        const more = document.createElement('div');
        more.style.height = px + 'px';
        row.append(more);
      });
      observer.observe(part);
      await settle();
    },
    /** It takes that size: how far, in px, the view stands from its end in each frame then painted. */
    async lateRowGrows(frames) {
      const before = view().scrollHeight;
      await frame();
      document.documentElement.style.setProperty('--late-part', '9px');
      const gaps = [];
      for (let at = 0; at < frames; at += 1) {
        if (at > 0) await frame();
        // The frame has been painted.
        await new Promise(resolve => { const { port1, port2 } = new MessageChannel(); port1.onmessage = resolve; port2.postMessage(0); });
        gaps.push(Math.round(view().scrollHeight - view().clientHeight - view().scrollTop));
      }
      return { gaps, grown: Math.round(view().scrollHeight - before) };
    },
    /** The conversation is left and one of \`items\` is entered. */
    enter(items) {
      root.unmount();
      set({ items: items.map(item => setHistoryPositions(item, item.id, item.id)), liveItem: null, busy: false, visit: conversationState().visit + 1 });
      mount();
    },
    /** A conversation of \`rows\` rows at its followed end, its last reply streaming. */
    async open(rows, given = []) {
      const items = given.map(item => setHistoryPositions(item, item.id, item.id));
      for (let turn = 0, count = 0; count < rows; turn += 1) {
        const at = 1000 + turn * 100;
        items.push({ kind: 'user', id: 'u' + turn, text: 'Prompt ' + turn, at });
        for (let round = 0; round < 4; round += 1) {
          items.push({ kind: 'assistant', id: 's' + turn + '.' + round, text: 'Looking at part ' + round + ' of it.', at: at + round * 2 + 1 });
          items.push({ kind: 'tool', id: 't' + turn + '.' + round, name: 'read', args: { path: 'src/part-' + round + '.ts' }, result: 'ok', completedAt: at + round * 2 + 2 });
        }
        items.push({ kind: 'assistant', id: 'r' + turn, text: 'Reply words that wrap over a line or two of the column. '.repeat(1 + ((turn * 7) % 6)), at: at + 50 });
        count += 11;
      }
      items.push({ kind: 'user', id: 'live-prompt', text: 'Write the reply', at: 9_000_000 });
      set({ items, liveItem: { kind: 'assistant', id: 'live', text: 'The reply streams in with a first paragraph.', at: 9_000_100, streaming: true } });
      mount();
      await document.fonts.ready;
      await settle();
      return wholeRows(pane.rows).length;
    },
    /** What \`act\` costs until the page stands again; \`mounted\` is the most rows standing at one time. */
    async cost(act, ...args) {
      window.work.reset();
      let mounted = rowsShown();
      const watch = new MutationObserver(() => { mounted = Math.max(mounted, rowsShown()); });
      watch.observe(document.querySelector('.transcript-virtual-space'), { childList: true });
      window.fixture[act](...args);
      await settle();
      watch.disconnect();
      const { measured, reads, forced, changes, rendered } = window.work;
      return { measured: measured.size, reads, forced, changes, rendered, mounted, inView: rowsInView().length };
    },
    /** One frame of a fade: the text on the page changes and no row's height. */
    fade() {
      const walker = document.createTreeWalker([...view().querySelectorAll('.message.streaming')].at(-1), NodeFilter.SHOW_TEXT);
      let text = null;
      for (let node = walker.nextNode(); node; node = walker.nextNode()) if (node.data.trim()) text = node;
      text.appendData(' more');
    },
    piece() {
      const { liveItem } = conversationState();
      set({ liveItem: { ...liveItem, text: liveItem.text + ' More words come in for the reply.' } });
    },
    /** A tool call is recorded: the text so far settles and the next one begins under it. */
    tool() {
      const { items, liveItem: { id, text, at } } = conversationState();
      set({
        items: [...items,
          { kind: 'assistant', id, text, at },
          { kind: 'tool', id: 'call-' + at, name: 'read', args: { path: 'src/x.ts' }, result: 'ok', completedAt: at + 1 }],
        liveItem: { kind: 'assistant', id: 'live-' + at, text: 'And on with the next part.', at: at + 2, streaming: true },
      });
    },
    scroll(by) { view().scrollBy({ top: by, behavior: 'instant' }); },
    /** A wheel turns: the reader's gesture is under way. */
    wheel(sign) { view().dispatchEvent(new WheelEvent('wheel', { deltaY: sign * 120, bubbles: true })); },
    pause() { pane.follow.pause(); },
    /** Each scroll of \`by\` px, one a frame: what is blank as it is painted unheard, and once it was heard. */
    async blankAfter(steps, wheel = false, look = blank) {
      const unheard = [];
      const heard = [];
      for (const by of steps) {
        // As a reader's scroll reaches the page: before its frame, not from within one.
        await new Promise(resolve => setTimeout(resolve));
        // A frame between the two would find the view at the end and take follow back.
        pane.follow.pause();
        if (wheel) window.fixture.wheel(Math.sign(by));
        window.fixture.scroll(by);
        unheard.push(look());
        await frame();
        heard.push(look());
      }
      return { unheard, heard };
    },
    /** What the farthest single step, \`views\` of the view, would show blank on either side of where the view stands. */
    reach(views) {
      const by = views * view().clientHeight;
      return { up: blankOn(-by), down: blankOn(by) };
    },
    atReveal(look) {
      return new Promise(resolve => { pane.onReveal = () => { pane.onReveal = undefined; resolve(look()); }; });
    },
    async leaveEnd(by) {
      pane.follow.pause();
      window.fixture.scroll(-by);
      await settle();
    },
    follow() { flushSync(() => pane.follow.resume()); },
    style(next) { flushSync(() => void saveReplyStyle(next)); },
    /** Each scroll of \`by\` px, one a frame: what is unshown as it is painted unheard, and once it was heard; and how far,
     *  in px, the line under the eye moved but for the scroll: in the scroll's frame and in the frames after it. */
    async unshownAfter(steps, { wheel = false, each = () => {} } = {}) {
      const away = (line, to) => (line.box.isConnected && line.box.getClientRects().length > 0 ? Math.abs(topOf(line.box) - to) : 0);
      const steady = { unheard: [], heard: [], moved: [] };
      for (const by of steps) {
        each();
        const before = underEye();
        const { unheard, heard } = await window.fixture.blankAfter([by], wheel, unshown);
        const after = underEye();
        const inFrame = away(before, before.top - by);
        await frame();
        await frame();
        steady.unheard.push(...unheard);
        steady.heard.push(...heard);
        steady.moved.push(Math.round(Math.max(inFrame, away(after, after.top))));
      }
      return steady;
    },
    unshown,
    /** At least \`count\` of the replies too long to be parsed in a scroll have a parse. */
    async parsedAhead(count) {
      const long = pane.rows.map(settledReplyText).filter(text => text.length > 4096);
      while (long.filter(text => !wantsMarkdownParse(text)).length < count) await frame();
      await settle();
    },
    /** How far from the view, in px, the farthest block of a reply stands that could be out of the page, and the nearest
     *  that is. */
    blocks() {
      const port = view().getBoundingClientRect();
      const away = box => Math.max(0, port.top - box.bottom, box.top - port.bottom);
      const inner = [...document.querySelectorAll('.markdown > [data-md-unit]')].filter(box => box.previousElementSibling && box.nextElementSibling);
      const distances = boxes => boxes.map(box => Math.round(away(box.getBoundingClientRect())));
      return {
        mounted: Math.max(0, ...distances(inner)),
        parked: Math.min(Infinity, ...distances([...document.querySelectorAll('.markdown > [data-md-parked]')])),
      };
    },
    /** The view is taken to the record \`id\`, as from the list of prompts or a find (\`place\`): what is unshown in each
     *  frame after, and what the rows in view say in the end. */
    async jumpTo(id, place) {
      await new Promise(resolve => setTimeout(resolve));
      pane.follow.pause();
      openReaderPlace('pane', session, { position: id, top: 0, ...place });
      const frames = [];
      for (let at = 0; at < 30; at += 1) {
        await frame();
        frames.push(unshown());
      }
      await settle();
      return { frames, says: rowsInView().map(row => row.textContent).join(' ') };
    },
    /** The list still owes its reader the place it was opened at. */
    owed: () => owedReaderPlace('pane', session),
    openPlace(id, place) { openReaderPlace('pane', session, { position: id, ...place }); },
    /** All that a tool call says is opened, or shut again. */
    expandAll() { flushSync(toggleToolActivityExpandAll); },
    set, settle, frame, view, rowOf, pane,
    state: conversationState,
    mounted: () => [...document.querySelectorAll('.transcript-virtual-row')].map(row => row.dataset.timelineKey),
  };
`;

// Installed before the bundle: what is read of layout, and the rows React renders.
const PROBE = `(() => {
  const work = (window.work = {
    reset() {
      Object.assign(work, { measured: new Set(), reads: 0, forced: 0, changes: 0, rendered: 0, commits: 0 });
      changes.takeRecords();
      told.takeRecords();
      dirty = false;
    },
  });
  let dirty = false;
  const everything = { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['style', 'class', 'hidden', 'open'] };
  const changes = new MutationObserver(() => { dirty = true; });
  changes.observe(document, everything);
  // The times the page changed, each told once.
  const told = new MutationObserver(() => { work.changes += 1; });
  told.observe(document, everything);
  // A read of layout is forced when the page changed since it was last laid out.
  const read = () => {
    if (changes.takeRecords().length > 0) dirty = true;
    if (dirty) {
      work.forced += 1;
      work.onForced?.();
    }
    dirty = false;
  };
  const laidOut = () => { changes.takeRecords(); dirty = false; };
  const rect = Element.prototype.getBoundingClientRect;
  Element.prototype.getBoundingClientRect = function () {
    read();
    if (this.classList.contains('transcript-virtual-row')) { work.measured.add(this); work.reads += 1; }
    return rect.call(this);
  };
  for (const [proto, names] of [[Element.prototype, ['scrollHeight', 'scrollTop', 'clientHeight', 'clientWidth']], [HTMLElement.prototype, ['offsetHeight', 'offsetTop']]])
    for (const name of names) {
      const own = Object.getOwnPropertyDescriptor(proto, name);
      Object.defineProperty(proto, name, { ...own, get() { read(); return own.get.call(this); } });
    }
  // The browser lays a frame out after its callbacks and before the observers of size.
  const Observer = window.ResizeObserver;
  window.ResizeObserver = class extends Observer {
    constructor(callback) { super((entries, observer) => { laidOut(); callback(entries, observer); }); }
  };
  const channel = new MessageChannel();
  channel.port1.onmessage = laidOut;
  const tick = () => { channel.port2.postMessage(0); requestAnimationFrame(tick); };
  requestAnimationFrame(tick);
  const visit = fiber => {
    if (fiber.type === 'div' && fiber.memoizedProps?.className === 'transcript-virtual-row' && fiber.memoizedProps !== fiber.alternate?.memoizedProps) work.rendered += 1;
    if (fiber.alternate && fiber.child === fiber.alternate.child) return;
    for (let child = fiber.child; child; child = child.sibling) visit(child);
  };
  // Chrome's emulation puts a page on a screen of another ratio without telling the queries it leaves, as a real screen does.
  const ratios = new Set();
  for (const [name, note] of [['addEventListener', 'add'], ['removeEventListener', 'delete']])
    MediaQueryList.prototype[name] = function (...args) {
      if (this.media.includes('resolution')) ratios[note](this);
      return EventTarget.prototype[name].apply(this, args);
    };
  window.tellRatio = () => {
    for (const query of [...ratios])
      if (!query.matches) query.dispatchEvent(new MediaQueryListEvent('change', { media: query.media, matches: false }));
  };
  work.reset();
  window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
    supportsFiber: true, renderers: new Map(), inject: () => 1, checkDCE() {},
    onCommitFiberRoot: (_id, root) => { work.commits += 1; visit(root.current); }, onCommitFiberUnmount() {}, onPostCommitFiberRoot() {},
  };
})()`;

const inert = {
  name: 'worker-stub',
  setup(builder) {
    builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
    builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
      contents: 'export default class {};',
      loader: 'js',
    }));
    // Loaded only by panes and cards no case here opens.
    builder.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' && !/^\.\/(markdown-ast|MarkdownBody)$/.test(args.path)
        ? { path: args.path, external: true }
        : null
    );
  },
};
const asData = Object.fromEntries(['.woff', '.woff2', '.ttf', '.svg'].map((type) => [type, 'dataurl']));

let built;
const bundle = () =>
  (built ??= Promise.all([
    build({
      stdin: { contents: HARNESS, loader: 'jsx', resolveDir: fileURLToPath(new URL('..', import.meta.url)) },
      outfile: 'transcript-list-work.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      logLevel: 'silent',
      keepNames: true,
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      loader: asData,
      plugins: [inert],
    }),
    appStyles(),
  ]).then(([{ outputFiles }, styles]) =>
    pageAssets(
      outputFiles.find((file) => file.path.endsWith('.js')).text,
      [styles, ...outputFiles.filter((file) => file.path.endsWith('.css')).map((file) => file.text)].join('\n')
    )
  ));

let builtWorker;
/** The app's own parser worker, from its source: the bundle's import of it names a file no server gives. */
const parserWorker = () =>
  (builtWorker ??= build({
    entryPoints: [fileURLToPath(new URL('../markdown-parser.worker.ts', import.meta.url))],
    bundle: true,
    write: false,
    format: 'iife',
    conditions: ['worker'],
    logLevel: 'silent',
    define: { 'process.env.NODE_ENV': '"production"' },
  }).then(({ outputFiles }) => outputFiles[0].text));

/** A conversation of `rows` rows at its followed end, its last reply streaming. `worker`: replies are parsed by the app's
 *  worker, as in the app, not only on the page. `launch` starts the file's Chrome
 *  (warmPage); at a `ratio` of 0 the page has that Chrome's own. `virtualTime`: its frames, timers and motions go by a clock
 *  of their own, for a file whose every page does. */
export async function openedList(
  t,
  rows,
  { launch, ratio = 1, items = [], style = 'full', worker = false, width = 1100, virtualTime = false } = {}
) {
  if (virtualTime) launch = (options) => puppeteer.launch({ ...options, args: VIRTUAL_CLOCK_ARGS });
  const page = await warmPage(t, { launch, replyStyle: style });
  const errors = [];
  page.on('pageerror', (error) => errors.push(String(error.stack ?? error)));
  t.after(() => assert.deepEqual(errors, []));
  await page.setViewport({ width, height: 900, deviceScaleFactor: ratio });
  await page.setContent(
    '<!doctype html><html><head><style>html,body,#root{height:100%;margin:0}</style></head><body><div id="root"></div></body></html>'
  );
  if (virtualTime) await installVirtualClock(page);
  await page.evaluate(PROBE);
  if (worker) {
    await page.evaluate(
      (source) => {
        const url = URL.createObjectURL(new Blob([source], { type: 'text/javascript' }));
        window.Worker = class extends Worker {
          constructor() {
            super(url);
          }
        };
      },
      await parserWorker()
    );
  }
  await (await bundle())(page);
  assert.ok(
    (await page.evaluate((count, given) => window.fixture.open(count, given), rows, items)) >= rows,
    'every row is loaded'
  );
  return page;
}

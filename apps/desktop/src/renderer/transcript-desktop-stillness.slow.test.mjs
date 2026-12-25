// A reader off the end in a desktop window: a width that changes (the side panel, a split, the sidebar's edge, the
// window's) breaks the lines of the text anew, and the line at the top of the view stays where it was read. Read as
// painted, in Chrome at the window's own ratio, over the real workspace.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

const browsers = new Map();
const chrome = (dpr) => {
  if (!browsers.has(dpr)) browsers.set(dpr, launchSwitchBrowser({ virtualTime: true, dpr }));
  return browsers.get(dpr);
};
test.after(async () => {
  for (const browser of browsers.values()) await (await browser).close();
});

const words = (count) => Array.from({ length: count }, (_, n) => `word${n} of a sentence that goes on`).join(' ');
/** Three replies of five paragraphs, each longer than the one before. */
const REPLIES = [1, 2, 3].map((turn) =>
  [1, 2, 3, 4, 5].map((n) => `Paragraph ${turn}.${n} ${words(14 + n * 5)}`).join('\n\n')
);

/** Session A's end, long replies in it, in a window at `ratio`. */
async function reading(t, ratio, replies = REPLIES) {
  const size = { width: 1180, height: 820 };
  const p = await openSwitchPage(await chrome(ratio), { ...size, virtualTime: true });
  await p.page.setViewport({ ...size, deviceScaleFactor: 0 });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  await p.act((bodies) => {
    const { rig } = window;
    rig.core.seed('A', 4);
    for (const body of bodies) {
      rig.core.prompt('A');
      rig.core.reply('A', { body });
      rig.core.end('A');
    }
    rig.ws.open(rig.ws.session('A'));
    /** The first character of the first line whole in the view, and its line's top in it. */
    window.topLine = () => {
      const view = document.querySelector('.transcript');
      const { top } = view.getBoundingClientRect();
      const range = document.createRange();
      const walker = document.createTreeWalker(view, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        range.selectNodeContents(node);
        if (!node.data.trim() || range.getBoundingClientRect().bottom <= top) continue;
        for (let at = 0; at < node.length; at += 1) {
          range.setStart(node, at);
          range.setEnd(node, at + 1);
          if (range.getClientRects()[0]?.top >= top - 0.5) return range;
        }
      }
      throw new Error('no line in view');
    };
  }, replies);
  return p;
}

/** Where the line held by `window.held` stands as each frame paints it, the workspace a new width in every one. The
 *  width is written before the frame begins, as a window's resize and a dragged edge write it: the `scroll` event of the
 *  frame before is then heard with the lines already broken anew. `up`: the reader's wheel goes up by it in each, and
 *  what comes back is how far off that notch each frame drew the line that was at the top: the part of it nearest its
 *  place, since a new width may break the line in two. */
const drawnAt = (p, widths, up = 0) =>
  p.run(
    async (all, by) => {
      const workspace = document.querySelector('main.workspace');
      workspace.style.width = `${workspace.offsetWidth}px`;
      workspace.style.flex = 'none';
      const view = document.querySelector('.transcript');
      const channel = new MessageChannel();
      const painted = () =>
        new Promise((resolve) => {
          channel.port1.onmessage = resolve;
          requestAnimationFrame(() => channel.port2.postMessage(0));
        });
      const heldTops = (from = 0) =>
        [...window.held.getClientRects()].map(({ top }) => top - view.getBoundingClientRect().top - from);
      const wholeLine = (line) => {
        const { startContainer: node, endOffset } = line;
        const [{ top }] = line.getClientRects();
        for (let end = endOffset + 1; end <= node.length; end += 1) {
          line.setEnd(node, end);
          if (line.getBoundingClientRect().bottom < top + 1.5 * line.getClientRects()[0].height) continue;
          line.setEnd(node, end - 1);
          break;
        }
        return line;
      };
      const tops = [];
      for (const width of all) {
        if (by) window.held = wholeLine(window.topLine());
        const from = by ? heldTops()[0] + by : 0;
        workspace.style.width = `${width}px`;
        if (by) window.rig.nudge('pane-1', -by);
        await painted();
        const [first, ...rest] = heldTops(from);
        tops.push(by ? rest.reduce((least, top) => (Math.abs(top) < Math.abs(least) ? top : least), first) : first);
      }
      return tops;
    },
    widths,
    up
  );

const DRAG = Array.from({ length: 20 }, (_, step) => 1180 - (step + 1) * 24);

/** The reader goes up by each of `notches` in turn, and the line at the top of the view then stands through a panel
 *  opening and folding, and an edge dragged in and out. */
async function assertHeld(p, notches) {
  for (const up of notches) {
    await p.act((by) => window.rig.wheel('pane-1', -by), up);
    const { at, under } = await p.run(() => {
      window.held = window.topLine();
      const view = document.querySelector('.transcript').getBoundingClientRect();
      const rows = [...document.querySelectorAll('.transcript-virtual-row')].map((row) => row.getBoundingClientRect());
      return {
        at: window.held.getClientRects()[0].top - view.top,
        under: rows.filter(({ top }) => top > view.top && top < view.bottom).length,
      };
    });
    const tops = await drawnAt(p, [700, 1180, ...DRAG, ...DRAG.toReversed(), 1180]);
    const most = Math.max(...tops.map((top) => Math.abs(top - at)));
    const where = `${up}px up, ${under} rows begin in view`;
    assert.ok(
      most < 1,
      `${where}: the line moved ${most.toFixed(1)}px (${tops.map((top) => (top - at).toFixed(1)).join(' ')})`
    );
  }
}

for (const ratio of [1, 1.25])
  test(`at ${ratio * 100}% the line at the top of the view stands still as the pane narrows and widens, at once and in a drag`, async (t) => {
    // Mid-paragraph with the row filling the view, and with the next prompt begun low in it.
    await assertHeld(await reading(t, ratio), [450, 200, 660, 410]);
  });

test('what a scroll misses its place by, landing on a whole device pixel, does not add up over a drag', async (t) => {
  await assertHeld(await reading(t, 1.25), [300, ...Array(12).fill(37)]);
});

test('a prompt begun at the top of the view stands still, no line of a reply above it left to hold', async (t) => {
  const p = await reading(t, 1.25);
  const up = await p.run(() => {
    const prompt = [...document.querySelectorAll('.transcript-virtual-row')].findLast((row) =>
      row.querySelector('.message-body')?.textContent.startsWith('Prompt')
    );
    return document.querySelector('.transcript').getBoundingClientRect().top - prompt.getBoundingClientRect().top + 11;
  });
  await assertHeld(p, [up]);
});

test('a line of code stands still as the lines above it wrap anew', async (t) => {
  const code = (turn) =>
    Array.from({ length: 30 }, (_, n) => `  const value${n} = compute(${turn}, ${n}); // ${words(1 + (n % 6))}`).join(
      '\n'
    );
  const replies = [1, 2, 3].map((turn) => ['```ts', code(turn), '```'].join('\n'));
  await assertHeld(await reading(t, 1, replies), [450, 200, 660, 410]);
});

test('in an engine that gives swallowed white space no box, a line that begins after some is held as any other', async (t) => {
  // A list's text swallows the spaces a line breaks at, and all but one of a run.
  const lists = REPLIES.map((body) => body.replaceAll('\n\n', '\n').replaceAll(' ', '  ').replaceAll(/^/gm, '- '));
  const p = await reading(t, 1, lists);
  await p.run(() => {
    const { getClientRects } = Range.prototype;
    Range.prototype.getClientRects = function () {
      return [...getClientRects.call(this)].filter(({ width }) => width > 0);
    };
  });
  await assertHeld(p, [450, 200, 660, 410]);
});

test('a wheel turned while an edge is dragged scrolls by its notches, and the lines stay with it', async (t) => {
  const p = await reading(t, 1);
  await p.act(() => window.rig.wheel('pane-1', -450));
  const off = await drawnAt(p, [...DRAG, ...DRAG.toReversed()], 8);
  assert.ok(Math.max(...off.map(Math.abs)) < 1, `off a notch of 8px by ${off.map((by) => by.toFixed(1)).join(' ')}`);
});

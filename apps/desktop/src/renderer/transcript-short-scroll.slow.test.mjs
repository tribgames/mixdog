// A reader who scrolls a little way off the followed end while a turn runs, with the working line still in view under the
// reply: the lines they read stay where they are, as painted, whatever comes under them or above them, on the phone by a
// drag and on the desktop by the wheel.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

/** Under this a line stands where it stood: a scroll lands on a whole device pixel. */
const SAME = 1;

let browser;
test.before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
});
test.after(() => browser?.close());

/** Page script: the reader's moves, and what the frames paint. */
function installReader() {
  const view = () => document.querySelector('.transcript');
  const LINES = '[data-tag="AssistantPart"] p, .tool-activity-item';
  const finger = (type, y) => {
    const touch = new Touch({ identifier: 1, target: view(), clientX: 200, clientY: y });
    const touches = type === 'touchend' ? [] : [touch];
    const init = { touches, targetTouches: touches, changedTouches: [touch], bubbles: true, cancelable: true };
    view().dispatchEvent(new TouchEvent(type, init));
  };
  window.reader = {
    async drag(px) {
      finger('touchstart', 300);
      finger('touchmove', 300 + px);
      view().scrollTop -= px;
      view().dispatchEvent(new Event('scroll'));
      await new Promise(requestAnimationFrame);
      finger('touchend', 300 + px);
      await window.rig.settle();
    },
    toEnd() {
      document.querySelector('.jump-to-latest').click();
      return window.rig.settle();
    },
    state() {
      const status = view().querySelector('.live-activity-status');
      const line = status?.getBoundingClientRect();
      const dock = view().closest('.conversation').querySelector('.composer-region').getBoundingClientRect();
      return {
        following: view().dataset.following === 'true',
        lineShown: Boolean(line) && line.height > 0 && line.top < dock.top,
        lineIn: status?.closest('[data-tag]').dataset.tag,
        height: view().scrollHeight,
      };
    },
    /** How far each line whole in view when `act` runs strays over `count` painted frames, the furthest of them. */
    stray(act, count) {
      const box = view().getBoundingClientRect();
      const lines = [...view().querySelectorAll(LINES)]
        .map((node) => ({ node, top: node.getBoundingClientRect().top }))
        .filter(({ node, top }) => top >= box.top + 60 && node.getBoundingClientRect().bottom <= box.bottom - 200);
      const mark = document.createElement('div');
      mark.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
      document.body.append(mark);
      return new Promise((done) => {
        let frame = 0;
        let stray = 0;
        let gone = 0;
        // Created anew each frame, so it hears the frame after the list's own observers: what it reads is what paints.
        let observer;
        const step = () => {
          observer?.disconnect();
          if (frame >= count) {
            mark.remove();
            done({ lines: lines.length, stray, gone });
            return;
          }
          if (frame === 0) act(window.rig);
          frame += 1;
          observer = new ResizeObserver(() => {
            for (const { node, top } of lines) {
              if (!node.isConnected) gone += 1;
              else stray = Math.max(stray, Math.abs(node.getBoundingClientRect().top - top));
            }
          });
          observer.observe(mark);
          requestAnimationFrame(step);
        };
        requestAnimationFrame(step);
      });
    },
  };
}

const PHONE = { surface: 'phone', width: 412, height: 870, phone: true, phoneApp: true };
const DESKTOP = { surface: 'desktop', width: 1180, height: 820 };

/** Session A at its followed end, a turn running in it. */
async function working(t, { surface, ...size }) {
  const p = await openSwitchPage(browser, { ...size, virtualTime: true });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  await p.act(({ rig } = window) => {
    rig.core.seed('A', 8, { tools: 2 });
    rig.ws.open(rig.ws.session('A'));
  });
  await p.act(({ rig } = window) => {
    rig.core.prompt('A');
    rig.core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'responding' } });
  });
  await p.run(installReader);
  const scroll = (px) =>
    p.run(
      (byTouch, by) => (byTouch ? window.reader.drag(by) : window.rig.wheel('pane-1', -by)),
      surface === 'phone',
      px
    );
  const state = () => p.run(() => window.reader.state());
  /** Runs `act(rig)` and takes the frames after it: the lines in view stand still. `grows`: the transcript grew; `joined`:
   *  a call's group came and took the working line into its header, in the room the line had. */
  const still = async (label, act, { count = 90, grows = true, joined = false } = {}) => {
    const before = await state();
    const { lines, stray, gone } = await p.run(
      (source, total) => window.reader.stray(new Function('rig', `return (${source})(rig)`), total),
      act.toString(),
      count
    );
    const after = await state();
    assert.ok(lines >= 3, `${label}: lines are read (${lines})`);
    assert.equal(gone, 0, `${label}: the lines read stay in the page`);
    assert.ok(stray < SAME, `${label}: a line read moved ${stray.toFixed(1)}px`);
    if (joined) {
      assert.deepEqual([before.lineIn, after.lineIn], ['Thinking', 'ToolActivity'], `${label}: the line goes into it`);
      assert.equal(after.height, before.height, `${label}: the group takes the room the line had`);
    } else if (grows) assert.ok(after.height > before.height, `${label}: the transcript grew`);
  };
  const leave = async (label, px) => {
    await scroll(px);
    const left = await state();
    assert.equal(left.following, false, `${label}: the view no longer follows`);
    return left;
  };
  return { p, still, leave, state };
}

const say = (words) => `({ core }) => core.stream('A', ${JSON.stringify(words)}, undefined, 'A-s1')`;
const paragraphs = (from, count) =>
  Array.from(
    { length: count },
    (_, at) => `Paragraph ${from + at} of the answer, long enough for the reader.\n\n`
  ).join('');
const grownAbove = () => {
  const block = document.querySelector('.message.streaming .markdown > *');
  block.style.paddingTop = `${(Number.parseFloat(block.style.paddingTop) || 0) + 90}px`;
};
const call = (id) => `({ core }) => core.tool('A', ${JSON.stringify(id)})`;
const finish = ({ core }) => {
  core.reply('A');
  core.runtime('A', { spinner: null });
  core.end('A');
};

for (const size of [PHONE, DESKTOP]) {
  test(`${size.surface}: the reply being written grows under a reader who went a little way up`, async (t) => {
    const { p, still, leave, state } = await working(t, size);
    await p.act((words) => window.rig.core.stream('A', words, undefined, 'A-s1'), paragraphs(1, 40));
    let at = 41;
    for (const px of [30, 40, 60, 120]) {
      const label = `${px}px up`;
      const left = await leave(label, px);
      if (px < 60) assert.ok(left.lineShown, `${label}: the working line is in view`);
      await still(`${label}, the reply goes on`, say(paragraphs(at, 6)));
      await still(`${label}, a block above the view grows`, grownAbove, { count: 20 });
      await still(`${label}, the reply goes on again`, say(paragraphs(at + 6, 2)));
      at += 8;
      await p.run(() => window.reader.toEnd());
      assert.equal((await state()).following, true, `${label}: back at the end`);
    }
    await leave('at last', 40);
    await still('the turn ends', finish, { grows: false });
  });

  test(`${size.surface}: what the turn does next comes in above the working line and a waiting message, under the lines read`, async (t) => {
    const { p, still, leave } = await working(t, size);
    await p.act((words) => window.rig.core.stream('A', words, undefined, 'A-s1'), paragraphs(1, 40));
    await p.act(() => window.rig.core.reply('A'));
    await leave('a reply stored', 40);
    await still('a call under the reply', call('c1'), { joined: true });
    await still('the next reply', `({ core }) => core.stream('A', 'And on.\\n\\nWith more.', undefined, 'A-s2')`);
    await p.run(() => window.reader.toEnd());
    await p.act((words) => window.rig.core.stream('A', words), paragraphs(1, 40));
    await p.act(() => {
      window.rig.core.reply('A');
      window.rig.core.queue('A', ['And this one too']);
    });
    await leave('a message waits', 40);
    await still('a call above the message', call('c2'));
  });

  test(`${size.surface}: calls join the open group of the running turn under the ones read`, async (t) => {
    const { p, still, leave } = await working(t, size);
    await p.act(() => {
      for (let at = 0; at < 60; at += 1) window.rig.core.tool('A', `c${at}`);
    });
    await p.act(() => [...document.querySelectorAll('.tool-activity-header')].at(-1).click());
    await p.run(() => window.reader.toEnd());
    await leave('an open group', 40);
    await still('two more calls', `({ core }) => { core.tool('A', 'd1'); core.tool('A', 'd2'); }`);
  });
}

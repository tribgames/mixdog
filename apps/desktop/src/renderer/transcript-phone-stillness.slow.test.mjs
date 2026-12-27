// The followed end on a phone whose pixel ratio is no whole number: what a turn does above the working line (a row easing
// open, a reply taking a line, a question, a compaction, the turn passing to a waiting message) never moves that line or a
// waiting message up and down, what leaves above goes in one eased move, and the line a turn ends in stands where the
// working line stood. Read as painted, in Chrome at the phone's own size and ratio, over the real workspace.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

const RATIO = 2.6277;
/** Under this a place is the same: a fraction of a device pixel. */
const SAME = 0.05;

const browsers = new Map();
const chrome = (dpr) => {
  if (!browsers.has(dpr)) browsers.set(dpr, launchSwitchBrowser({ virtualTime: true, dpr }));
  return browsers.get(dpr);
};
test.after(async () => {
  for (const browser of browsers.values()) await (await browser).close();
});

/** Where the working line (`line`), the line a turn or a compaction ended in (`status`, the last one, of the row
 *  `endedIn`) and the text of each row in view (its key) stand, as each of `count` frames paints them, `act(rig)` running in
 *  the first. The two lines are read at their middle: while a reply is written the working line shows its mark alone. */
const painted = (p, act, count = 40) =>
  p.run(
    (source, total) =>
      new Promise((done) => {
        const view = document.querySelector('.transcript');
        const textTop = (root) => {
          const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
          const range = document.createRange();
          for (let node = walker.nextNode(); node; node = walker.nextNode()) {
            if (!node.data.trim()) continue;
            range.selectNodeContents(node);
            const [box] = range.getClientRects();
            if (box?.height > 0) return box.top;
          }
          return undefined;
        };
        const middle = (element) => {
          const { top, height } = element.getBoundingClientRect();
          return top + height / 2;
        };
        const read = () => {
          const box = view.getBoundingClientRect();
          const places = {};
          for (const row of view.querySelectorAll('.transcript-virtual-row')) {
            const { top, bottom, height } = row.getBoundingClientRect();
            if (height <= 0 || bottom <= box.top || top >= box.bottom) continue;
            const line = row.querySelector('.live-activity-status');
            if (line && getComputedStyle(line).visibility === 'hidden') continue;
            const at = line ? middle(line) : textTop(row);
            if (at !== undefined) places[line ? 'line' : row.dataset.timelineKey] = at;
            const status = row.querySelector('.turn-status, .compaction-divider');
            if (status) Object.assign(places, { status: middle(status), endedIn: row.dataset.timelineKey });
          }
          return places;
        };
        const mark = document.createElement('div');
        mark.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
        document.body.append(mark);
        const out = [];
        let frame = 0;
        // Created anew each frame, so it hears the frame after the list's own observers: what it reads is what paints.
        let observer;
        const step = () => {
          observer?.disconnect();
          if (out.length >= total) {
            mark.remove();
            done(out);
            return;
          }
          if (frame === 0) new Function('rig', `return (${source})(rig)`)(window.rig);
          frame += 1;
          observer = new ResizeObserver(() => out.push(read()));
          observer.observe(mark);
          requestAnimationFrame(step);
        };
        requestAnimationFrame(step);
      }),
    act.toString(),
    count
  );

/** Session A open on the phone (`desktop`: in a window at 125%) at its followed end, a turn running in it: its prompt,
 *  then the working line. `before` runs in the page before the session opens. */
async function working(t, { desktop = false, before } = {}) {
  const ratio = desktop ? 1.25 : RATIO;
  const size = desktop ? { width: 1180, height: 820 } : { width: 411, height: 870 };
  const p = await openSwitchPage(await chrome(ratio), {
    ...size,
    phone: !desktop,
    phoneApp: !desktop,
    virtualTime: true,
  });
  if (desktop) await p.page.setViewport({ ...size, deviceScaleFactor: 0 });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  assert.ok(
    Math.abs((await p.run(() => window.devicePixelRatio)) - ratio) < 0.001,
    "the page has the screen's own ratio"
  );
  if (before) await p.run(before);
  await p.act(({ rig } = window) => {
    rig.core.seed('A', 8, { tools: 2 });
    rig.ws.open(rig.ws.session('A'));
  });
  await p.act(({ rig } = window) => {
    rig.core.prompt('A');
    rig.core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'responding' } });
  });
  return p;
}

const pathOf = (frames, key) => frames.map((places) => places[key]).filter((top) => top !== undefined);

function assertStill(frames, key, label) {
  const path = pathOf(frames, key);
  assert.equal(path.length, frames.length, `${label}: ${key} is painted in every frame`);
  const moved = Math.max(...path) - Math.min(...path);
  assert.ok(
    moved < SAME,
    `${label}: ${key} moved ${moved.toFixed(2)}px (${path.map((top) => top.toFixed(2)).join(' ')})`
  );
}

/** What `key` moves by, frame to frame, all in one direction; the whole way. */
function assertOneWay(frames, key, label) {
  const path = pathOf(frames, key);
  const steps = path.slice(1).map((top, at) => top - path[at]);
  const down = path.at(-1) > path[0] ? 1 : -1;
  assert.ok(
    steps.every((step) => step * down > -SAME),
    `${label}: ${key} went back: ${steps.map((step) => step.toFixed(2)).join(' ')}`
  );
  return { whole: Math.abs(path.at(-1) - path[0]), most: Math.max(...steps.map(Math.abs)) };
}

test('a message waiting for the next turn stands still from the end of one turn to the start of its own', async (t) => {
  const p = await working(t);
  const running = await painted(p, ({ core }) => {
    window.sent = { id: 'A-q0', text: 'And this one too', at: Date.now() };
    core.stream('A', 'Done with the first part.', undefined, 'A-s1');
    core.queue('A', [window.sent]);
  });
  const finish = ({ core }) => {
    core.reply('A');
    core.runtime('A', { spinner: null });
    core.end('A');
  };
  // The core publishes the end and the idle session in one frame, the next turn's start in a later one.
  const ended = await painted(p, finish, 30);
  const started = await painted(p, ({ core }) => {
    core.queue('A', []);
    core.prompt('A', window.sent);
    core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'requesting' } });
  });
  assertStill([...ended, ...started], 'A:A-q0', 'between two turns');
  assert.equal(ended.at(-1).line, undefined, 'no line stands while nothing runs');
  assertStill([running.at(-1), started.at(-1)], 'line', 'the next turn');
  // The next turn does not come (an update holds the queue, the core is gone): the room kept for it closes, and the message
  // comes down with it, once.
  const waiting = await painted(p, ({ core }) => {
    core.queue('A', [{ id: 'A-q1', text: 'Not yet', at: Date.now() }]);
    core.stream('A', 'All done.', undefined, 'A-s2');
  });
  const held = await painted(p, finish, 180);
  assert.equal(held.at(-1).line, undefined, 'no line is left behind');
  assert.ok(
    assertOneWay([waiting.at(-1), ...held], 'A:A-q1', 'no turn comes').whole < 45,
    'by the room of the line alone'
  );
});

const QUESTIONS = { questions: [{ question: 'Which one?', options: [{ label: 'Red' }, { label: 'Blue' }] }] };
test('a question asked, then answered or withdrawn, leaves the working line still and moves what stands above one way', async (t) => {
  const p = await working(t);
  await painted(p, ({ core }) => core.stream('A', 'One thing first.', undefined, 'A-s1'));
  await p.run((args) => {
    window.record = (id, output) => window.rig.core.tool('A', id, { name: 'ask_user', input: args, output });
  }, QUESTIONS);
  let last = await painted(p, ({ core }) => core.reply('A'));
  const steps = {
    'the question': ({ core }) => core.ask('A'),
    'its answer': ({ core }) => core.answer('A', 'User has answered your questions: "Which one?"="Red".'),
    'the record of it': () => window.record('A-ask9', 'User has answered your questions: "Which one?"="Red".'),
    'the next turn': ({ core }) => {
      core.runtime('A', { spinner: null });
      core.end('A');
      core.prompt('A');
      core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'responding' } });
    },
    'a second question': ({ core }) => core.ask('A'),
    'its withdrawal': ({ core }) => core.answer('A', 'The user dismissed the questions.'),
    'the record of that': () => window.record('A-ask10', 'The user dismissed the questions.'),
  };
  for (const [label, act] of Object.entries(steps)) {
    const frames = await painted(p, act);
    if (label !== 'the next turn') {
      const { line, endedIn: _endedIn, ...above } = last.at(-1);
      assertStill([{ line }, ...frames], 'line', label);
      for (const key of Object.keys(above)) assertOneWay([last.at(-1), ...frames], key, label);
    }
    last = frames;
  }
});

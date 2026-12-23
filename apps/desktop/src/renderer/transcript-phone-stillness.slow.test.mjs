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

/** Where the text of the working line (`line`), of the line a turn or a compaction ended in (`status`, the last one) and
 *  of each row in view (its key) stands, as each of `count` frames paints it, `act(rig)` running in the first. */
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
        const read = () => {
          const box = view.getBoundingClientRect();
          const places = {};
          for (const row of view.querySelectorAll('.transcript-virtual-row')) {
            const { top, bottom, height } = row.getBoundingClientRect();
            if (height <= 0 || bottom <= box.top || top >= box.bottom) continue;
            const line = row.querySelector('.live-activity-status');
            const at = textTop(line ?? row);
            if (line && getComputedStyle(line).visibility === 'hidden') continue;
            if (at !== undefined) places[line ? 'line' : row.dataset.timelineKey] = at;
            const status = row.querySelector('.turn-status, .compaction-divider');
            if (status) places.status = textTop(status);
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
  const p = await openSwitchPage(await chrome(ratio), { ...size, phone: !desktop, phoneApp: !desktop, virtualTime: true });
  if (desktop) await p.page.setViewport({ ...size, deviceScaleFactor: 0 });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  assert.ok(Math.abs((await p.run(() => window.devicePixelRatio)) - ratio) < 0.001, "the page has the screen's own ratio");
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
  assert.ok(moved < SAME, `${label}: ${key} moved ${moved.toFixed(2)}px (${path.map((top) => top.toFixed(2)).join(' ')})`);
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

test('rows easing open and shut above the working line hold it still', async (t) => {
  const p = await working(t);
  const steps = {
    'the first text': ({ core }) => core.stream('A', 'Looking at it now.', undefined, 'A-s1'),
    'a tool row': ({ core }) => core.started('A', 'c1', { name: 'read', input: { path: 'src/app.ts' } }),
    'its result': ({ core }) => {
      core.commit('A', ['c1'], () => ({ path: 'src/app.ts' }));
      core.answered('A', 'c1');
    },
    'a second text': ({ core }) => core.stream('A', 'Now the tests.', undefined, 'A-s2'),
    'a waiting message': ({ core }) => core.queue('A', ['And this one too']),
    'the message taken back': ({ core }) => core.queue('A', []),
  };
  for (const [label, act] of Object.entries(steps)) assertStill(await painted(p, act), 'line', label);
});

test('each line a streamed reply takes leaves the working line where it stands', async (t) => {
  const p = await working(t);
  const rowHeight = () =>
    p.run(() => document.querySelector('[data-timeline-key="A:A-s1"]').getBoundingClientRect().height);
  await painted(p, ({ core }) => core.stream('A', 'The answer starts here.', undefined, 'A-s1'));
  const before = await rowHeight();
  const frames = await painted(
    p,
    ({ core }) => core.stream('A', ' It goes on over several lines of a narrow phone screen.'.repeat(5)),
    150
  );
  assert.ok((await rowHeight()) > before + 60, 'the reply took several lines');
  assertStill(frames, 'line', 'streaming');
});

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
  // The next turn does not come (an update holds the queue, the core is gone): the room goes in one eased move.
  const waiting = await painted(p, ({ core }) => {
    core.queue('A', [{ id: 'A-q1', text: 'Not yet', at: Date.now() }]);
    core.stream('A', 'All done.', undefined, 'A-s2');
  });
  const held = await painted(p, finish, 180);
  assert.equal(held.at(-1).line, undefined, 'no line is left behind');
  const { whole, most } = assertOneWay([waiting.at(-1), ...held], 'A:A-q1', 'no turn comes');
  assert.ok(whole > 20, `the message comes down by the room that went (${whole.toFixed(2)}px)`);
  assert.ok(most < whole / 2, `it comes down in steps (${most.toFixed(2)}px of ${whole.toFixed(2)}px at once)`);
});

test('the list holds a row at the height it takes on the page, whatever part of a device pixel it ends on', async (t) => {
  const p = await working(t);
  const off = await p.run(async () => {
    const row = document.querySelector('[data-timeline-key="A:A-r8"]');
    const content = row.firstElementChild;
    const found = [];
    for (let pixels = 100; pixels < 108; pixels += 1) {
      for (const part of [0, 1 / 64, 2 / 64, 1 / 2]) {
        content.style.height = `${(pixels + part) / devicePixelRatio + 0.001}px`;
        for (let frame = 0; frame < 2; frame += 1) await new Promise(requestAnimationFrame);
        const taken = row.getBoundingClientRect().height + (Number.parseFloat(row.style.marginBottom) || 0);
        const held = Number.parseFloat(row.style.getPropertyValue('--transcript-measured-height'));
        if (Math.abs(taken - held) > 0.05) found.push(`${pixels + part}: ${taken.toFixed(3)} held at ${held.toFixed(3)}`);
      }
    }
    return found;
  });
  assert.deepEqual(off, []);
});

test('a line a reply takes is laid out whole before the list hears of it, and rows are read together before any is written', async (t) => {
  const p = await working(t, {
    before: () => {
      const MOVING = '[data-disclosure-animating="true"], :has([data-disclosure-animating="true"])';
      const isRow = (element) => element.classList.contains('transcript-virtual-row');
      const rooms = () =>
        [...document.querySelectorAll('.transcript-virtual-row')].map((row) => row.style.marginBottom).join();
      const NONE = { heard: 0, written: 0, skippedRead: 0, laidOutAgain: 0 };
      window.work = {
        ...NONE,
        reset: () => Object.assign(window.work, NONE),
      };
      let skips = false;
      // The rooms the rows had when the pass under way last laid the page out.
      let laidOut = null;
      const layOut = (again) => {
        const now = rooms();
        if (laidOut === null) queueMicrotask(() => (laidOut = null));
        else if (again && laidOut !== now) window.work.laidOutAgain += 1;
        laidOut = now;
      };
      const rect = Element.prototype.getBoundingClientRect;
      Element.prototype.getBoundingClientRect = function () {
        if (skips && isRow(this)) window.work.skippedRead += 1;
        layOut(isRow(this));
        return rect.call(this);
      };
      const extent = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollHeight');
      Object.defineProperty(Element.prototype, 'scrollHeight', {
        ...extent,
        get() {
          layOut(false);
          return extent.get.call(this);
        },
      });
      const moved = new WeakSet();
      const Observer = window.ResizeObserver;
      window.ResizeObserver = class extends Observer {
        constructor(callback) {
          super((entries, observer) => {
            const rows = entries.map(({ target }) => target).filter(isRow);
            const stood = rooms();
            // Rows a motion has moved for a frame are sized by its frames.
            skips = rows.length > 0 && rows.every((row) => moved.has(row) && row.matches(MOVING));
            callback(entries, observer);
            skips = false;
            for (const row of rows) if (row.matches(MOVING)) moved.add(row);
            if (rows.length === 0) return;
            window.work.heard += 1;
            if (stood !== rooms()) window.work.written += 1;
          });
        }
      };
    },
  });
  await painted(p, ({ core }) => core.stream('A', 'The answer starts here.', undefined, 'A-s1'));
  await p.run(() => window.work.reset());
  await painted(
    p,
    ({ core }) => core.stream('A', ' It goes on over several lines of a narrow phone screen.'.repeat(5)),
    100
  );
  await painted(p, ({ core }) => core.started('A', 'c1', { name: 'read', input: { path: 'src/app.ts' } }), 4);
  await painted(p, ({ core }) => core.started('A', 'c2', { name: 'edit' }));
  const { heard, written, skippedRead, laidOutAgain } = await p.run(() => window.work);
  assert.ok(heard >= 10, `the list hears of each line and of the rows easing open (${heard})`);
  assert.deepEqual({ written, skippedRead, laidOutAgain }, { written: 0, skippedRead: 0, laidOutAgain: 0 });
});

test('a started call the model withdraws goes in one eased move', async (t) => {
  const p = await working(t);
  await painted(p, ({ core }) => core.stream('A', 'Now the fix.', undefined, 'A-s1'));
  const shown = await painted(p, ({ core }) => core.started('A', 'c1', { name: 'edit' }));
  const frames = await painted(p, ({ core }) => core.withdraw('A', 'c1'));
  assertStill(frames, 'line', 'the call withdrawn');
  const { whole, most } = assertOneWay([shown.at(-1), ...frames], 'A:A-s1', 'the call withdrawn');
  assert.ok(whole > 20, `the reply comes down by the row that went (${whole.toFixed(2)}px)`);
  assert.ok(most < whole / 2, `it comes down in steps (${most.toFixed(2)}px of ${whole.toFixed(2)}px at once)`);
});

for (const desktop of [false, true])
  test(`${desktop ? 'desktop at 125%' : 'phone'}: the line a turn ends in stands where the working line stood, and nothing above it moves`, async (t) => {
    const p = await working(t, { desktop });
    const call = ({ core }) => {
      core.started('A', 'c1', { name: 'read' });
      core.commit('A', ['c1'], () => ({ path: 'src/app.ts' }));
      core.answered('A', 'c1');
    };
    const say = ({ core }) => core.stream('A', 'Done with it.', undefined, 'A-s1');
    const next = ({ core }) => {
      core.prompt('A');
      core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'responding' } });
    };
    const finish = ({ core }) => {
      core.runtime('A', { spinner: null });
      core.end('A');
    };
    const ends = {
      'a call last': { said: [call], end: finish },
      'a reply last': {
        said: [(rig) => rig.core.tool('A', 'c2'), say],
        end: ({ core }) => {
          core.reply('A');
          core.runtime('A', { spinner: null });
          core.end('A');
        },
      },
      'stopped as its reply is written': {
        said: [({ core }) => core.stream('A', 'Half of', undefined, 'A-s3')],
        end: ({ core }) => {
          core.stream('A', ' an answer.');
          core.reply('A');
          core.runtime('A', { spinner: null });
          core.end('A', { status: 'cancelled' });
        },
      },
    };
    for (const [label, { said, end }] of Object.entries(ends)) {
      let frames;
      for (const act of said) frames = await painted(p, act);
      const before = frames.at(-1);
      const above = Object.keys(before).filter((key) => key !== 'line' && key !== 'status');
      const ended = await painted(p, end);
      const seat = ended.map((places) => ({ ...places, seat: places.line ?? places.status }));
      assertStill([{ ...before, seat: before.line }, ...seat], 'seat', label);
      assert.equal(ended.at(-1).line, undefined, `${label}: the working line has gone`);
      for (const key of above) if (ended.at(-1)[key] !== undefined) assertStill([before, ...ended], key, label);
      await painted(p, next);
    }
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
      const { line, ...above } = last.at(-1);
      assertStill([{ line }, ...frames], 'line', label);
      for (const key of Object.keys(above)) assertOneWay([last.at(-1), ...frames], key, label);
    }
    last = frames;
  }
});

test('a compaction starting and ending leaves the working line still, and its divider stands where the line of its own stood', async (t) => {
  const p = await working(t);
  let last = await painted(p, ({ core }) => core.stream('A', 'A long way so far.', undefined, 'A-s1'));
  const steps = {
    'the reply stored': ({ core }) => core.reply('A'),
    'compacting': ({ core }) =>
      core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'compacting', compactingStartedAt: Date.now() } }),
    'compacted': ({ core }) => core.compacted('A'),
    'the work going on': ({ core }) =>
      core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'requesting' } }),
    'a text after it': ({ core }) => core.stream('A', 'Going on.', undefined, 'A-s2'),
  };
  for (const [label, act] of Object.entries(steps)) {
    const frames = await painted(p, act);
    const { line, status: _status, ...above } = last.at(-1);
    assertStill([{ line }, ...frames], 'line', label);
    for (const key of Object.keys(above)) assertOneWay([last.at(-1), ...frames], key, label);
    last = frames;
  }
  // The command: no turn runs, the working line is its own.
  await painted(p, ({ core }) => {
    core.reply('A');
    core.runtime('A', { spinner: null });
    core.end('A');
  });
  const command = await painted(p, ({ core }) =>
    core.runtime('A', { commandBusy: true, commandStatus: { active: true, startedAt: Date.now(), mode: 'compacting' } })
  );
  const done = await painted(p, ({ core }) => {
    core.compacted('A');
    core.runtime('A', { commandBusy: false, commandStatus: null });
  });
  const { line } = command.at(-1);
  assertStill([{ seat: line }, ...done.map((places) => ({ seat: places.line ?? places.status }))], 'seat', 'the command done');
});

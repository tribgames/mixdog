// At the followed end of a session the rows only ever go up, or stand: nothing that comes with a message sent or a turn's
// work raises them and then brings them down again. The strip above the composer closes once the finished step list or job
// it carried is gone, a failed turn's card gives up its Retry, an agent's report lands while a reply streams, a turn ends and
// a report, a message or a wake comes before the next begins. Read as painted, frame by frame, in Chrome over the real
// workspace.
import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { launchSwitchBrowser, openSwitchPage, paneFrames } from './test-support/session-switch-rig.mjs';

let browser;
before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
});
after(() => browser?.close());

/** Cases under way at once, each in a page and on a clock of its own: a frame of the clock mostly waits for the screen's
 *  next one, which every page is drawn in. */
const AT_ONCE = 3;
const cases = [];
const test = (name, run) => cases.push([name, run]);

/** What a case is called whose turns fold their work (`replyStyle`). */
const folded = (replyStyle) => (replyStyle === 'full' ? '' : `, their work folded (${replyStyle})`);

/** Under this a row stands: a device pixel is one here. */
const SAME = 0.5;

/** Session A at its followed end in a desktop window, `before(rig)` run once it is shown, `lines` typed in its composer.
 *  `taken(rig, sent)` is what the core does with a message sent, a moment later. */
async function ready(t, before, taken, lines, { replyStyle } = {}) {
  const p = await openSwitchPage(browser, { virtualTime: true, replyStyle });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  await p.act(({ rig } = window) => {
    rig.core.seed('A', 20, { tools: 2 });
    rig.core.seed('B', 3);
    rig.ws.open(rig.ws.session('A'));
    rig.onSubmit(async (content, options) => {
      await new Promise((stored) => setTimeout(stored, 45));
      const sent = { id: options.id, text: String(content), at: options.submittedAt ?? Date.now() };
      window.taken(rig, sent);
      return true;
    });
    window.send = () =>
      document
        .querySelector('.persistent-pane-surface:not([data-retained]) form.composer textarea')
        .dispatchEvent(
          new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true, cancelable: true })
        );
  });
  await p.act(
    (source, answer) => {
      window.taken = new Function(`return (${answer})`)();
      new Function(`return (${source})`)()(window.rig);
    },
    before.toString(),
    taken.toString()
  );
  await p.page.focus('form.composer textarea');
  for (const [at, line] of lines.entries()) {
    if (at) {
      await p.page.keyboard.down('Shift');
      await p.page.keyboard.press('Enter');
      await p.page.keyboard.up('Shift');
    }
    await p.page.keyboard.type(line);
  }
  // The strip has eased open.
  await p.run(async () => {
    const slot = document.querySelector('.persistent-pane-surface:not([data-retained]) .composer-island-slot');
    for (let frame = 0; frame < 30 || slot.getAnimations().length > 0; frame += 1)
      await new Promise(requestAnimationFrame);
  });
  const [rest] = await p.act(() => {});
  return { p, rest };
}

/** From `rest` on, no row in view but the working line's comes down in any of `frames`, and each frame ends at the end;
 *  how far up `key` went. */
function assertNeverDown(rest, frames, label, key = 'A:A-r20') {
  let last = rest;
  let up = 0;
  for (const [at, view] of frames.entries()) {
    assert.ok(view.following && Math.abs(view.gap) <= 1, `${label}: frame ${at + 1} is at the end (${view.gap}px off)`);
    for (const [row, top] of Object.entries(view.offsets)) {
      const by = top - (last.offsets[row] ?? top);
      if (row === key) up -= by;
      if (!row.startsWith('A:thinking:'))
        assert.ok(by <= SAME, `${label}: ${row} came down ${by.toFixed(1)}px in frame ${at + 1}`);
    }
    last = view;
  }
  return up;
}

const FIVE = ['first line of it', 'second line', 'third line', 'fourth line', 'fifth line'];

/** The room between the last row and the dock. */
const room = (view) => view.dock - view.last.bottom;

/** The idle session takes the message in: its turn runs, and the finished step list goes. */
const takenIdle = (rig, sent) => {
  rig.core.prompt('A', sent);
  rig.core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'requesting' } });
  rig.core.todo('A', 0, 0);
};
const finishedList = (rig) => rig.core.todo('A', 5, 5);
/** `count` frames of the pane from the send on. */
const sending = async (p, count, at) => paneFrames(await p.frames(() => window.send(), { count, at }));

for (const [label, lines] of [
  ['one line', ['a short message']],
  ['five lines', FIVE],
])
  test(`${label} sent while no turn runs: the strip the finished step list leaves empty closes, and the rows stay where the message raised them`, async (t) => {
    const { p, rest } = await ready(t, finishedList, takenIdle, lines);
    const frames = await sending(p, 90);
    assert.ok(assertNeverDown(rest, frames, 'the send') > 40, 'the message raised the rows');
    // The reply takes the room the strip left before it moves a row.
    const left = room(frames.at(-1)) - room(rest);
    assert.ok(left > 40, `the strip's room is left under the rows (${left}px)`);
    const said = paneFrames(
      await p.frames((rig) => rig.core.stream('A', 'Here is what I found in it. '.repeat(30)), { count: 90 })
    );
    const up = assertNeverDown(frames.at(-1), said, 'the reply');
    const grown = said.at(-1).height - frames.at(-1).height;
    assert.ok(up > 0 && Math.abs(up - grown) <= 1, `the rows went up by what the view grew (${up}px, ${grown}px)`);
    assert.equal(room(said.at(-1)), room(rest), 'no room is left');
  });

test('a message sent while a turn runs: the strip its last background job leaves empty closes, and no row comes down', async (t) => {
  const running = (rig) => {
    rig.core.prompt('A');
    rig.core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'responding' } });
    rig.core.stream('A', 'I start with the files. '.repeat(12));
    rig.core.shells('A', 1, { startedAt: Date.now() - 10_000 });
  };
  const { p, rest } = await ready(t, running, (rig, sent) => rig.core.queue('A', [sent]), ['a short message']);
  // The job's row outlives it by two seconds, the empty strip by half of one.
  const frames = await sending(p, 220, { 10: (rig) => rig.core.shells('A', 0) });
  assert.ok(frames.at(-1).dock - rest.dock > 40, 'the strip closed');
  assert.ok(assertNeverDown(rest, frames, 'the send') > 20, 'the message raised the rows');
});

test('the strip coming back takes its room again, and for a reader above the end the room goes unseen', async (t) => {
  const { p } = await ready(t, finishedList, takenIdle, ['a short message']);
  const sent = (await sending(p, 90)).at(-1);
  const list = paneFrames(await p.frames((rig) => rig.core.todo('A', 5, 1), { count: 40 }));
  assert.ok(sent.dock - list.at(-1).dock > 40, 'the strip is back');
  assert.deepEqual(list.at(-1).offsets, sent.offsets, 'no row moved for it');
  const gone = paneFrames(await p.frames((rig) => rig.core.todo('A', 0, 0), { count: 90 })).at(-1);
  assert.deepEqual(gone.offsets, sent.offsets, 'nor as it went again');
  const [read] = await p.act(() => window.rig.wheel('pane-1', -300));
  const by = read.offsets['A:A-r20'] - gone.offsets['A:A-r20'];
  assert.equal(by, 300, 'the rows moved by the wheel alone');
  assert.ok(gone.height - read.height > 40, `the room is gone under the reader (${gone.height - read.height}px)`);
});

test('a message sent after a turn failed: its card gives up its Retry with the send, and no row comes down', async (t) => {
  const failed = (rig) => {
    rig.core.prompt('A');
    rig.core.reply('A');
    rig.core.end('A', { status: 'failed' });
  };
  const { p, rest } = await ready(t, failed, takenIdle, ['a short message']);
  assertNeverDown(rest, await sending(p, 40), 'the send');
});

// Each step in a frame of its own, in the order a session's log kept.
const reportsAndCalls = {
  12: ({ core }) => core.agentReply('A', 'one'),
  30: ({ core }) => core.stream('A', 'I keep that one line and ', undefined, 'A-m1'),
  42: ({ core }) => core.agentReply('A', 'two'),
  54: ({ core }) => core.stream('A', 'try a few places for it.'),
  60: ({ core }) => core.started('A', 'c1', { name: 'shell', input: { command: 'npm test' } }),
  66: ({ core }) => core.started('A', 'c2', { name: 'read', input: { path: 'src/app.ts' } }),
  90: ({ core }) =>
    core.commit('A', ['c1', 'c2'], (id) => (id === 'c1' ? { command: 'npm test' } : { path: 'src/app.ts' })),
  96: ({ core }) => {
    core.answered('A', 'c1', { output: 'background task' });
    // It went to the background after more than the five seconds from which a job is listed.
    core.shells('A', 1, { startedAt: Date.now() - 10_000 });
  },
  102: ({ core }) => core.answered('A', 'c2'),
  120: ({ core }) => core.started('A', 'c3', { name: 'read', input: { path: 'src/next.ts' } }),
  132: ({ core }) => core.commit('A', ['c3'], () => ({ path: 'src/next.ts' })),
  138: ({ core }) => core.answered('A', 'c3'),
  144: ({ core }) => core.shells('A', 0),
  150: ({ core }) => core.agentReply('A', 'three'),
};

test('an agent reports while a reply streams, then its calls run and join one line, and the strip closes: no row comes down', async (t) => {
  const { p, rest } = await ready(t, () => {}, takenIdle, ['go on']);
  const frames = await sending(p, 340, reportsAndCalls);
  const strip = rest.dock - Math.min(...frames.map((view) => view.dock));
  assert.ok(strip > 40 && frames.at(-1).dock === rest.dock, `the strip opened and closed (${strip}px)`);
  assertNeverDown(rest, frames, 'the turn');
  const order = await p.run(() =>
    [...document.querySelectorAll('.transcript-virtual-row')]
      .slice(-4)
      .map((row) => (row.querySelector('.tool-activity-title') ?? row).textContent)
  );
  assert.match(order[0], /^2 agent replies\b/, `the reports stand on one line above the text: ${order.join(' | ')}`);
  assert.match(order[1], /^I keep that one line and try a few places for it\./);
});

for (const style of ['concise', 'answer'])
  test(`the same with the turn's work folded (${style}): no row comes down as words and calls take each other's place, nor at its end`, async (t) => {
    const { p, rest } = await ready(t, () => {}, takenIdle, ['go on'], { replyStyle: style });
    const frames = await sending(p, 340, {
      ...reportsAndCalls,
      180: ({ core }) => core.stream('A', 'It holds. ', undefined, 'A-m2'),
      240: ({ core }) => core.stream('A', 'All of it runs now. '.repeat(20)),
    });
    assertNeverDown(rest, frames, 'the turn');
    const shown = () =>
      p.run(() =>
        [...document.querySelectorAll('.transcript-virtual-row')]
          .map((row) => row.textContent.trim())
          .filter(Boolean)
          .slice(-2)
      );
    const [line, words] = await shown();
    assert.match(
      style === 'concise' ? line : words,
      /3 agent replies|Read/,
      `the line tells of the work: ${line} | ${words}`
    );
    const ended = paneFrames(
      await p.frames(
        ({ core }) => {
          core.reply('A');
          core.end('A');
        },
        { count: 120 }
      )
    );
    assertNoneDown(frames.at(-1), ended, 'the end');
    assert.match((await shown()).at(-1), /It holds\. All of it runs now\./);
  });

/** The tool row whose first call is `callId`, as `view` paints it. */
const callRow = (view, callId) => view.offsets[`A:call:${callId}:tool-activity`];
const toolTitles = (p) =>
  p.run(() =>
    [...document.querySelectorAll('.transcript-virtual-row .tool-activity-title')].map((title) => title.textContent)
  );
/** What the tool rows say once the turn is over: while it runs, the last one's header holds the working line. */
const endedTitles = async (p) => {
  await p.act(({ core } = window.rig) => {
    core.reply('A');
    core.end('A');
  });
  return toolTitles(p);
};
/** A response starts two calls, is cut in them and asked again. */
const cutAfter = {
  18: ({ core }) => core.started('A', 'c1', { name: 'shell', input: { command: 'npm test' } }),
  22: ({ core }) => core.started('A', 'c2', { name: 'read', input: { path: 'src/app.ts' } }),
  40: ({ core }) => {
    core.failedAttempt('A');
    core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'reconnecting' } });
  },
};
/** The calls of the retry, stored in the message `order` names, and answered. */
const askedAgain = {
  84: ({ core }) => core.started('A', 'c3', { name: 'shell' }),
  88: ({ core }) => {
    core.started('A', 'c3', { name: 'shell', input: { command: 'npm test' } });
    core.started('A', 'c4', { name: 'read', input: { path: 'src/app.ts' } });
  },
  110: ({ core }) =>
    core.step('A', window.asked, (id) => (id === 'c3' ? { command: 'npm test' } : { path: 'src/app.ts' })),
  116: ({ core }) => core.answered('A', 'c3'),
  122: ({ core }) => core.answered('A', 'c4'),
};
const asking = (p, order) =>
  p.run((names) => {
    window.asked = names;
  }, order);

for (const said of [false, true])
  test(`a response is cut in its calls${said ? ' under a text' : ''} and asked again: the calls keep their row from the first frame to the stored message, and no row moves`, async (t) => {
    const { p, rest } = await ready(t, () => {}, takenIdle, ['go on']);
    await asking(p, ['c3', 'c4']);
    const text = {
      10: ({ core }) => core.stream('A', 'I run the tests.', undefined, 'A-x1'),
      17: ({ core }) => core.settleText('A'),
    };
    const frames = await sending(p, 150, { ...(said ? text : {}), ...cutAfter, ...askedAgain });
    const first = frames.findIndex((view) => callRow(view, 'c1') !== undefined);
    assert.ok(first > 0 && first < 24, `the calls are shown as they start (frame ${first + 1})`);
    for (const [at, view] of frames.entries())
      if (at >= first) assert.notEqual(callRow(view, 'c1'), undefined, `frame ${at + 1}: the calls are gone`);
    assertNeverDown(rest, frames, 'the retry');
    assert.equal((await endedTitles(p)).at(-1), 'Run 1 command, Read file', 'one row, for the calls that ran');
  });

test('a cut response that says something first when asked again: the row of its calls leaves once, and theirs comes below the text', async (t) => {
  const { p } = await ready(t, () => {}, takenIdle, ['go on']);
  await asking(p, ['A-x2', 'c3', 'c4']);
  const frames = await sending(p, 150, {
    ...cutAfter,
    60: ({ core }) => core.stream('A', 'I run the tests now.', undefined, 'A-x2'),
    83: ({ core }) => core.settleText('A'),
    ...askedAgain,
  });
  const steps = (callId) =>
    frames.flatMap((view, at) => {
      const shown = callRow(view, callId) !== undefined;
      return shown === (callRow(frames[at - 1] ?? { offsets: {} }, callId) !== undefined) ? [] : [[shown, at + 1]];
    });
  const [came, went, ...more] = steps('c1');
  assert.deepEqual([came[0], went[0], more], [true, false, []], 'the first row comes once and leaves once');
  assert.ok(went[1] >= 60 && went[1] < 84, `it leaves with the text, before the calls are back (frame ${went[1]})`);
  assert.equal(steps('c3').length, 1, 'the row of the retry comes once');
  assert.equal((await endedTitles(p)).at(-1), 'Run 1 command, Read file');
});

/** `names`, each a text's row or a call's, as `view` places them. */
const placed = (view, names) =>
  names.map((name) => (name.startsWith('c') ? callRow(view, name) : view.offsets[`A:${name}`]));
for (const [label, names] of [
  ['an update, the reply under it and a call', ['A-x1', 'A-x2', 'c1']],
  ['a text on each side of a call', ['A-x1', 'c1', 'A-x2']],
  ['texts and calls in turns', ['A-x1', 'A-x2', 'c1', 'A-x3', 'c2', 'A-x4']],
])
  for (const replyStyle of ['full', 'concise', 'answer'])
    test(`a response of ${label}, stored whole: ${replyStyle === 'full' ? 'each text stands as one row from its first frame on, and ' : ''}no row comes down${folded(replyStyle)}`, async (t) => {
      const { p, rest } = await ready(t, () => {}, takenIdle, ['go on'], { replyStyle });
      await p.run((order) => {
        window.begin = (name) => {
          const { core } = window.rig;
          core.settleText('A');
          if (name.startsWith('c')) core.started('A', name, { name: 'shell', input: { command: name } });
          else core.stream('A', 'I look at how the rows are placed. '.repeat(1 + (name.at(-1) % 3)), undefined, name);
        };
        window.store = () => window.rig.core.step('A', order, (name) => ({ command: name }));
        window.nodes = () => order.map((name) => document.querySelector(`[data-timeline-key="A:${name}"]`));
      }, names);
      const GAP = 40;
      const steps = Object.fromEntries(names.map((name, n) => [10 + n * GAP, `() => window.begin('${name}')`]));
      const stored = 10 + names.length * GAP;
      steps[stored - 1] = () => {
        window.streamed = window.nodes();
      };
      steps[stored] = () => window.store();
      const frames = await sending(p, stored + 40, steps);
      assertNeverDown(rest, frames, 'the response');
      if (replyStyle !== 'full') return;
      for (const [n, name] of names.entries()) {
        const first = frames.findIndex((view) => placed(view, [name])[0] !== undefined);
        assert.ok(first >= 0 && first < 10 + (n + 1) * GAP, `${name} is shown as it streams`);
        for (const [at, view] of frames.entries())
          if (at >= first) assert.notEqual(placed(view, [name])[0], undefined, `frame ${at + 1}: ${name} is gone`);
      }
      const before = placed(frames[stored - 2], names);
      assert.deepEqual(
        before,
        before.toSorted((a, b) => a - b),
        'the rows stand in the order of the message'
      );
      assert.deepEqual(placed(frames.at(-1), names), before, 'the message moves none of them');
      assert.ok(
        await p.run(() => window.nodes().every((node, n) => node === window.streamed[n])),
        'nor mounts them again'
      );
    });

/** Session A at its followed end, `lines` in its composer, and the room the closed strip left under the rows: its turn
 *  running after a message sent, or no turn (`idle`). */
async function roomLeft(t, { lines = ['a short message'], idle = false } = {}) {
  const { p, rest } = await ready(t, finishedList, takenIdle, lines);
  const frames = idle
    ? paneFrames(await p.frames((rig) => rig.core.todo('A', 0, 0), { count: 90 }))
    : await sending(p, 90);
  const left = frames.at(-1);
  assert.ok(room(left) - room(rest) > 40, `the strip's room is left (${room(left) - room(rest)}px)`);
  return { p, rest, left };
}

/** `count` frames with nothing done in them: the windows a reader's input stays open for pass. */
const later = async (p, count = 60) => paneFrames(await p.frames(() => {}, { count }));
/** Runs `input` of the browser's own with the page's clock held: its scroll takes real frames. */
async function readerInput(p, input) {
  await p.page.evaluate(() => {
    window.virtualClock.hold();
    window.readerScrolled = new Promise((resolve) =>
      document.addEventListener('scrollend', resolve, { capture: true, once: true })
    );
  });
  await input();
  await p.page.evaluate(() => window.readerScrolled);
}

const WAYS = {
  ArrowUp: async (p) => {
    await p.page.focus('.persistent-pane-surface:not([data-retained]) .transcript');
    await readerInput(p, () => p.page.keyboard.press('ArrowUp'));
  },
  'a wheel': async (p) => {
    await p.page.mouse.move(500, 300);
    await readerInput(p, () => p.page.mouse.wheel({ deltaY: -36 }));
  },
  'a finger': async (p) => {
    const cdp = await p.page.createCDPSession();
    await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
    let time = 1_000;
    const touch = (type, y) => {
      time += 0.05;
      const touchPoints = y === undefined ? [] : [{ x: 500, y }];
      return cdp.send('Input.dispatchTouchEvent', { type, touchPoints, timestamp: time });
    };
    await readerInput(p, async () => {
      await touch('touchStart', 300);
      for (let y = 305; y <= 350; y += 5) await touch('touchMove', y);
      // Held still before it lifts: no fling.
      for (let rest = 0; rest < 6; rest += 1) await touch('touchMove', 350);
      await touch('touchEnd');
    });
    await cdp.detach();
  },
};
for (const [way, scroll] of Object.entries(WAYS))
  test(`${way} a little up from the end, within the strip's room: the reader has left the end, and what comes next does not take them back`, async (t) => {
    const { p, left } = await roomLeft(t);
    await scroll(p);
    const read = (await later(p)).at(-1);
    const up = left.top - read.top;
    assert.ok(up > 24 && up < 48, `the reader went ${up}px up`);
    const jump = () => p.run(() => Boolean(document.querySelector('.jump-to-latest')));
    assert.deepEqual(
      [read.following, read.gap, await jump()],
      [false, up, true],
      'they stand where they went, off the end'
    );
    const said = paneFrames(
      await p.frames((rig) => rig.core.stream('A', 'Here is what I found in it. '.repeat(30)), { count: 90 })
    );
    for (const [at, view] of said.entries()) {
      assert.equal(view.following, false, `frame ${at + 1} of the reply does not follow`);
      assert.equal(view.offsets['A:A-r20'], read.offsets['A:A-r20'], `frame ${at + 1} of the reply leaves the rows`);
    }
    // Back at the end by their own move.
    await p.act(() => window.rig.wheel('pane-1', 5_000));
    assert.equal((await later(p)).at(-1).following, true, 'the end reached again is followed');
  });

/** The room under the rows beside what the dock covers and the list's own. */
const endRoom = (p) =>
  p.run(() => {
    const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    const spacer = view.querySelector('.transcript-virtual-spacer-bottom').getBoundingClientRect().height;
    return Math.round(spacer - view.closest('.conversation').querySelector('.composer-region').offsetHeight - 24);
  });

/** The message box gets `count` lines more, or less (below 0). */
async function boxLines(p, count) {
  await p.page.focus('form.composer textarea');
  if (count > 0) await p.page.keyboard.down('Shift');
  for (let line = 0; line < Math.abs(count); line += 1) await p.page.keyboard.press(count > 0 ? 'Enter' : 'Backspace');
  if (count > 0) await p.page.keyboard.up('Shift');
}

const grows = (p) => boxLines(p, 5);
const shrinks = (p) => boxLines(p, -5);
for (const [label, steps] of [
  ['the message box grows and shrinks again', [grows, shrinks]],
  [
    'the message box grows, a waiting message comes, the box shrinks and the message goes',
    [
      grows,
      (p) => p.act(() => window.rig.core.queue('A', ['one more thing'])),
      shrinks,
      (p) => p.act(() => window.rig.core.queue('A', [])),
    ],
  ],
  [
    'the window gets lower and as high as before',
    [(p) => p.page.setViewport({ width: 1180, height: 620 }), (p) => p.page.setViewport({ width: 1180, height: 820 })],
  ],
])
  test(`a reader a little up from the end, within the strip's room: ${label}, and their rows stand, unfollowed`, async (t) => {
    const { p } = await roomLeft(t);
    await WAYS.ArrowUp(p);
    const read = (await later(p)).at(-1);
    const left = await endRoom(p);
    assert.ok(read.gap > 24 && read.gap < left, `the reader is ${read.gap}px up in a room of ${left}px`);
    for (const [at, step] of steps.entries()) {
      await step(p);
      for (const view of await later(p)) {
        assert.deepEqual(
          [view.following, view.offsets['A:A-r20']],
          [false, read.offsets['A:A-r20']],
          `after step ${at + 1} the reader is where they were (${view.gap}px off the end)`
        );
      }
    }
    assert.equal((await later(p)).at(-1).gap, read.gap, 'as far from the end as before');
  });

test('a reader a little up from the end scrolls on while the message box is taller: it shrinks, and their rows stand, unfollowed', async (t) => {
  const { p } = await roomLeft(t);
  await WAYS.ArrowUp(p);
  await grows(p);
  await later(p);
  await p.act(() => window.rig.wheel('pane-1', 10));
  const read = (await later(p)).at(-1);
  await shrinks(p);
  for (const view of await later(p))
    assert.deepEqual([view.following, view.offsets['A:A-r20']], [false, read.offsets['A:A-r20']]);
});

test('the end asked for from above a reply that came meanwhile has no room of a closed strip', async (t) => {
  const { p, rest } = await roomLeft(t);
  await WAYS.ArrowUp(p);
  await p.frames((rig) => rig.core.stream('A', 'Here is what I found in it. '.repeat(30)), { count: 90 });
  await p.act(() => document.querySelector('.jump-to-latest').click());
  const view = (await later(p)).at(-1);
  assert.deepEqual([view.following, view.gap, room(view)], [true, 0, room(rest)]);
});

test('a conversation shown again has no room of a strip closed before it was left', async (t) => {
  const { p, rest } = await roomLeft(t);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  const [back] = await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  assert.equal(back.session, 'A');
  assert.deepEqual([back.following, back.gap, room(back)], [true, 0, room(rest)]);
});

for (const [side, size] of [
  ['narrower', { width: 1100, height: 820 }],
  ['lower', { width: 1180, height: 760 }],
])
  test(`the window made ${side} takes the room of a closed strip`, async (t) => {
    const { p, rest } = await roomLeft(t);
    await p.page.setViewport(size);
    const view = (await later(p)).at(-1);
    assert.deepEqual([view.following, view.gap, room(view)], [true, 0, room(rest)]);
  });

test('the message box made smaller takes the room of a closed strip', async (t) => {
  const { p, rest, left } = await roomLeft(t, { lines: FIVE, idle: true });
  await p.page.keyboard.type('x');
  assert.equal(room((await later(p)).at(-1)), room(left), 'a box of the same height leaves it');
  // The caret stands at the start of the last line: the letter goes, then the line.
  await p.page.keyboard.press('Backspace');
  await p.page.keyboard.press('Backspace');
  const view = (await later(p)).at(-1);
  assert.ok(view.dock > left.dock, 'the box is smaller');
  assert.deepEqual([view.following, view.gap, room(view)], [true, 0, room(rest)]);
});

for (const [when, idle] of [
  ['no turn runs', true],
  ['its turn runs', false],
])
  test(`a conversation emptied while ${when} has no room of a closed strip, nor does its first message`, async (t) => {
    const { p } = await roomLeft(t, { idle });
    assert.ok((await endRoom(p)) > 40);
    await p.act(() => window.rig.core.clear('A'));
    await p.act(() => window.rig.core.prompt('A'));
    assert.equal(await endRoom(p), 0);
  });

/** Runs in the page: what one publish of the core tells of session `id`, the `n`-th of its sequence. */
function publishes(id, step, n) {
  const { core } = window.rig;
  const at = Date.now();
  const said = 'The recording is done and the numbers are being compared frame by frame. '.repeat(3);
  const does = {
    text: () => core.stream(id, said, undefined, `${id}-x${n}`),
    stored: () => core.reply(id),
    tool: () => core.tool(id, `${id}-c${n}`),
    end: () => core.end(id, { at }),
    stop: () => core.end(id, { at, status: 'cancelled' }),
    idle: () => core.runtime(id, { busy: false }),
    report: () => core.agentReply(id, `job${n}`),
    wake: () => core.wake(id),
    waits: () => core.queue(id, [{ id: `${id}-q`, text: 'One more thing', at }]),
    joins: () => core.steered(id),
    taken: () => {
      core.queue(id, []);
      core.prompt(id, { id: `${id}-q`, text: 'One more thing', at });
    },
  };
  for (const name of step.split('+')) does[name]();
}

/** No row of `frames` but the working band and its rest comes down from the frame before: neither its top nor its end does
 *  so with the other (a row can take a line in at its foot, or give up the step over it). */
function assertNoneDown(rest, frames, label) {
  const ends = (view) => {
    const rows = Object.entries(view.offsets);
    return rows.map(([row, top], at) => [row, top, rows[at + 1]?.[1] ?? view.last.bottom]);
  };
  let last = rest;
  for (const [at, view] of frames.entries()) {
    assert.ok(view.following && Math.abs(view.gap) <= 1, `${label}: frame ${at + 1} is at the end (${view.gap}px off)`);
    const before = new Map(ends(last).map(([row, ...box]) => [row, box]));
    for (const [row, top, end] of ends(view)) {
      if (!before.has(row) || /:thinking:|:band-rest$/.test(row)) continue;
      const [stood, ended] = before.get(row);
      const by = Math.min(top - stood, end - ended);
      assert.ok(by <= SAME, `${label}: ${row} came down ${by.toFixed(1)}px in frame ${at + 1}`);
    }
    last = view;
  }
}

/** Frames between one publish and the next. A turn's end told a second and more after the idle session is still that turn's. */
const SPACINGS = [1, 2, 8, 20];
const LATE = [...SPACINGS, 75];
const SEQUENCES = [
  ['a report comes after the end, and wakes the next', 'tool text stored end report wake tool text stored end'],
  ['a report comes with the answer, before the end', 'text stored report end wake text stored end'],
  ['the next is woken before its report comes', 'text stored end wake report text stored end'],
  ['the end, a report and a wake come at once', 'text stored end+report+wake text stored end'],
  ['the next is woken and says nothing', 'text stored end wake idle end'],
  ['it is stopped, then a report wakes the next', 'text stored stop report wake text stored end'],
  ['a message waits, and the next takes it', 'text waits stored end taken text stored end'],
  ['a message joins the running one', 'tool waits joins text stored end'],
  ['the session is idle before the end comes, after a text', 'text stored idle end', LATE],
  ['the session is idle before the end comes, after a call', 'tool idle end', LATE],
  ['the session is idle, then a report comes and wakes the next', 'text stored idle report wake text stored end', LATE],
  [
    'the session is idle with the answer still to be stored, and a report comes first',
    'text idle report stored end',
    LATE,
  ],
];
for (const [name, sequence, spacings = SPACINGS] of SEQUENCES)
  for (const replyStyle of ['full', 'concise', 'answer'])
    test(`one turn ends and ${name}: no row comes down, however close the steps are${folded(replyStyle)}`, async (t) => {
      const p = await openSwitchPage(browser, { virtualTime: true, replyStyle });
      t.after(async () => {
        const { errors } = p;
        await p.close();
        assert.deepEqual(errors, []);
      });
      await p.run((source) => {
        window.publishes = new Function(`return (${source})`)();
      }, publishes.toString());
      const steps = sequence.split(' ');
      for (const spacing of spacings) {
        const id = `S${spacing}`;
        await p.act((session) => {
          window.rig.core.seed(session, 10, { tools: 1 });
          window.rig.ws.open(window.rig.ws.session(session));
        }, id);
        await p.act(
          (session) => window.rig.core.prompt(session, { id: `sent-${session}`, text: 'Go on', at: Date.now() }),
          id
        );
        const rest = paneFrames(await p.frames(() => {}, { count: 2 })).at(-1);
        const [first, ...later] = steps.map(
          (step, n) => new Function(`window.publishes(${JSON.stringify(id)}, ${JSON.stringify(step)}, ${n});`)
        );
        const at = Object.fromEntries(later.map((step, n) => [1 + (n + 1) * spacing, step]));
        const frames = paneFrames(await p.frames(first, { count: steps.length * spacing + 40, at }));
        assertNoneDown(rest, frames, `${spacing} frames apart`);
      }
    });

/** A running turn that said `A-x1` and runs `npm test`, open under it, which has printed five lines; `beside`: another command
 *  runs with it. */
const commandRuns = (beside) => `(rig) => {
  const { core } = rig;
  localStorage.setItem('mixdog.desktop.tool-activity-expansion.v1', 'commands');
  window.dispatchEvent(new CustomEvent('mixdog:tool-activity-expansion'));
  core.prompt('A');
  core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'tool-use' } });
  core.stream('A', 'I run the tests.', undefined, 'A-x1');
  core.settleText('A');
  const calls = ${beside} ? ['c1', 'c2'] : ['c1'];
  for (const call of calls) core.started('A', call, { name: 'shell', input: { command: 'npm test' } });
  core.step('A', ['A-x1', ...calls], () => ({ command: 'npm test' }));
  core.runtime('A', { progressHint: { outputTail: 'one\\ntwo\\nthree\\nfour\\nfive\\n' } });
}`;
/** The core takes a command's output away as it ends, and tells its result some frames later. */
const outputGoes = (rig) => rig.core.runtime('A', { progressHint: null });
const answered = (rig) =>
  rig.core.answered('A', 'c1', { output: Array.from({ length: 12 }, (_, at) => `line ${at + 1}`).join('\n') });
const liveTails = (p) =>
  p.run(() => [...document.querySelectorAll('[data-live-tail="true"]')].map((tail) => tail.textContent));

for (const beside of [false, true])
  test(`a command${beside ? ' run beside another' : ''} ends: its output goes from the core before its result comes, and no row moves until then, nor down after`, async (t) => {
    const { p, rest } = await ready(t, commandRuns(beside), takenIdle, ['go on']);
    assert.equal((await liveTails(p)).length, 1, 'its last lines are shown');
    const frames = paneFrames(await p.frames(outputGoes, { count: 50, at: { 8: answered } }));
    for (const [at, view] of frames.slice(0, 7).entries())
      assert.deepEqual(view.offsets, rest.offsets, `frame ${at + 1}: nothing moved for the output gone`);
    assertNeverDown(rest, frames, 'the result');
    assert.deepEqual(await liveTails(p), [], 'its result stands for it, and no other call has it');
  });

/** What a reply that says little is as it ends: `tools` ran before it, and its end line is a phrase; or none, and it is the
 *  time alone. */
for (const [tools, replyStyle] of [1, 0].flatMap((ran) => ['full', 'concise', 'answer'].map((style) => [ran, style])))
  test(`a turn ends while its short reply ${tools ? 'after tools' : 'alone'} is still easing in: its end line takes the band's room, and no row comes down${folded(replyStyle)}`, async (t) => {
    const p = await openSwitchPage(browser, { virtualTime: true, replyStyle });
    t.after(async () => {
      const { errors } = p;
      await p.close();
      assert.deepEqual(errors, []);
    });
    for (const spacing of [1, 2, 3, 4, 6, 8]) {
      const id = `S${spacing}`;
      await p.act((session) => {
        window.rig.core.seed(session, 10, { tools: 1 });
        window.rig.ws.open(window.rig.ws.session(session));
      }, id);
      const [rest] = await p.act(
        (session, ran) => {
          const { core } = window.rig;
          core.prompt(session, { id: `sent-${session}`, text: 'Go on', at: Date.now() });
          core.runtime(session, { spinner: { active: true, startedAt: Date.now(), mode: 'requesting' } });
          if (ran) core.tool(session, `${session}-c1`);
        },
        id,
        tools
      );
      const says = new Function(`window.rig.core.stream('${id}', 'Done.')`);
      const ends = new Function(`window.rig.core.reply('${id}'); window.rig.core.end('${id}', { at: Date.now() });`);
      const frames = paneFrames(await p.frames(says, { count: 40, at: { [1 + spacing]: ends } }));
      assertNoneDown(rest, frames, `${spacing} frames after it began`);
    }
  });

for (const [what, before, sequence] of [
  ['a command ends', commandRuns(false), { act: outputGoes, at: { 8: answered } }],
  [
    'a turn ends while its short reply eases in',
    (rig) => {
      rig.core.prompt('A');
      rig.core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'requesting' } });
      rig.core.tool('A', 'A-c1');
    },
    {
      act: (rig) => rig.core.stream('A', 'Done.'),
      at: {
        4: ({ core }) => {
          core.reply('A');
          core.end('A');
        },
      },
    },
  ],
]) {
  test(`${what} while the reader is above the end: their rows stand`, async (t) => {
    const { p } = await ready(t, before, takenIdle, ['go on']);
    const [read] = await p.act(() => window.rig.wheel('pane-1', -120));
    const frames = paneFrames(await p.frames(sequence.act, { count: 50, at: sequence.at }));
    for (const [at, view] of frames.entries())
      for (const key of ['A:A-r20', 'A:A-u21'])
        assert.equal(view.offsets[key], read.offsets[key], `frame ${at + 1}: ${key} stands`);
  });

  test(`${what} while text is selected: no row comes down, and the selection stands`, async (t) => {
    const { p, rest } = await ready(t, before, takenIdle, ['go on']);
    const select = () => {
      const text = document.querySelector('[data-timeline-key="A:A-r20"] .message-body p');
      getSelection().selectAllChildren(text);
      return getSelection().toString();
    };
    const selected = await p.run(select);
    const frames = paneFrames(await p.frames(sequence.act, { count: 50, at: sequence.at }));
    assertNoneDown(rest, frames, 'selected');
    assert.equal(await p.run(() => getSelection().toString()), selected);
  });
}

describe('the rows at the followed end', { concurrency: AT_ONCE }, () => {
  for (const [name, run] of cases) it(name, run);
});

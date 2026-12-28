// At the followed end of a session nothing that comes with a message sent or a turn's work drops the rows: they go up, or
// stand, and come down only in a motion that closes room under them. The strip above the composer closes once the finished
// step list or job it carried is gone, a failed turn's card gives up its Retry, an agent's report lands while a reply
// streams, a turn ends and a report, a message or a wake comes before the next begins. Read as painted, frame by frame, in Chrome over the real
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

/** Session A at its followed end, its turn running after a message sent and the strip over the composer closed: the rows
 *  have come down into its room. */
async function sentUnderStrip(t) {
  const { p, rest } = await ready(t, finishedList, takenIdle, ['a short message']);
  const left = (await sending(p, 90)).at(-1);
  assert.ok(rest.dock < left.dock - 40, `the strip has closed (${left.dock - rest.dock}px)`);
  assert.ok(Math.abs(room(left) - room(rest)) <= 1, `and leaves no room under the rows (${room(left)}px)`);
  return p;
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

async function arrowUp(p) {
  await p.page.focus('.persistent-pane-surface:not([data-retained]) .transcript');
  await readerInput(p, () => p.page.keyboard.press('ArrowUp'));
}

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
  test(`a reader a little up from the end: ${label}, and their rows stand, unfollowed`, async (t) => {
    const p = await sentUnderStrip(t);
    await arrowUp(p);
    const read = (await later(p)).at(-1);
    assert.ok(read.gap > 24, `the reader is ${read.gap}px up`);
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
 *  so with the other (a row can take a line in at its foot, or give up the step over it). A gap on its way out with a turn
 *  that left nothing paints nothing. */
function assertNoneDown(rest, frames, label) {
  const ends = (view) => {
    const rows = Object.entries(view.offsets);
    return rows.map(([row, top], at) => [row, top, rows[at + 1]?.[1] ?? view.last.bottom]);
  };
  const goes = (row) => row.includes(':gap:') && !(row in frames.at(-1).offsets);
  let last = rest;
  for (const [at, view] of frames.entries()) {
    assert.ok(view.following && Math.abs(view.gap) <= 1, `${label}: frame ${at + 1} is at the end (${view.gap}px off)`);
    const before = new Map(ends(last).map(([row, ...box]) => [row, box]));
    for (const [row, top, end] of ends(view)) {
      if (!before.has(row) || /:thinking:|:band-rest$/.test(row) || goes(row)) continue;
      const [stood, ended] = before.get(row);
      const by = Math.min(top - stood, end - ended);
      assert.ok(by <= SAME, `${label}: ${row} came down ${by.toFixed(1)}px in frame ${at + 1}`);
    }
    last = view;
  }
}

/** Frames between one publish and the next. A turn's end told a second and more after the idle session is still that turn's. */
const SPACINGS = [1, 2, 8, 20];
const LATE = [1, 2, 8, 75];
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
  for (const replyStyle of ['full', 'concise'])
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

const PHONE = { phone: true, width: 412, height: 915 };
const PRESSED = ['pane', 'side panel', 'phone'].flatMap((where) => [
  [where, 'full'],
  [where, 'concise'],
]);
for (const [where, replyStyle] of PRESSED)
  test(`the work of a running turn opens and shuts by a press each, whatever comes between (${where})${folded(replyStyle)}`, async (t) => {
    const p = await openSwitchPage(browser, { virtualTime: true, replyStyle, ...(where === 'phone' ? PHONE : {}) });
    t.after(async () => {
      const { errors } = p;
      await p.close();
      assert.deepEqual(errors, []);
    });
    const root = where === 'side panel' ? '.rig-agent-dock' : '.pane-cell';
    await p.act((agent) => {
      const { core, ws, agentPanel } = window.rig;
      core.seed('B', 1);
      core.seed('A', 0);
      ws.open(ws.session(agent ? 'B' : 'A'));
      if (agent) agentPanel('A');
      core.prompt('A');
    }, where === 'side panel');
    let calls = 0;
    /** The call that runs is over, and the next one runs. */
    const goesOn = (count = 1) => {
      const from = calls;
      calls += count;
      return p.act(
        (from, to) => {
          for (let n = from; n < to; n += 1) {
            if (n > 0) window.rig.core.tool('A', `c${n - 1}`);
            window.rig.core.tool('A', `c${n}`, { done: false });
          }
        },
        from,
        calls
      );
    };
    // More than the view holds once open.
    await goesOn(30);
    await p.frames(() => {}, { count: 20 });
    /** The header where the reader has it before them, pressed; what it then says, and the calls under it. */
    const press = async () => {
      const at = await p.run((within) => {
        const header = document.querySelector(`${within} button.tool-activity-header`);
        const { left, top, height } = header.getBoundingClientRect();
        const place = { x: left + 20, y: top + height / 2 };
        return { ...place, seen: header.contains(document.elementFromPoint(place.x, place.y)) };
      }, root);
      assert.ok(at.seen, `the header is in view (${at.y}px)`);
      await p.page.mouse.click(at.x, at.y);
      await p.frames(() => {}, { count: 40 });
      return p.run((within) => {
        const header = document.querySelector(`${within} button.tool-activity-header`);
        const items = [...document.querySelectorAll(`${within} .tool-activity-item`)];
        const under = header.getBoundingClientRect().bottom;
        return [
          header.getAttribute('aria-expanded'),
          items.length,
          items.every((item) => item.getBoundingClientRect().top >= under),
        ];
      }, root);
    };
    for (const between of [
      () => goesOn(),
      () => goesOn(3),
      () => p.act(() => window.rig.core.runtime('A', { thinking: true })),
      () =>
        p.act(
          (last) => {
            window.rig.core.tool('A', last);
            window.rig.core.end('A');
          },
          `c${calls - 1}`
        ),
    ]) {
      const stood = calls;
      assert.deepEqual(await press(), ['true', stood, true]);
      await between();
      assert.deepEqual(await press(), ['false', 0, true]);
    }
    assert.deepEqual(await press(), ['true', calls, true], 'once the turn is over');
    assert.deepEqual(await press(), ['false', 0, true]);
  });

describe('the rows at the followed end', { concurrency: AT_ONCE }, () => {
  for (const [name, run] of cases) it(name, run);
});

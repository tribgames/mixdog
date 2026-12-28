// The followed end of a running turn, as it is painted: what grows there brings the rows up in one glide while the working
// line stands, and nothing that reads a row's place meets the glide.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

let browser;
test.before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
});
test.after(() => browser?.close());

/** Runs in the page: `window.watch(ms, steps)` reads every painted frame for `ms`, `steps` run at their times. */
function installWatch() {
  const shown = (selector) =>
    document.querySelector(`.persistent-pane-surface:not([data-retained]) ${selector}`) ?? undefined;
  const read = () => {
    const view = shown('.transcript');
    const port = view.getBoundingClientRect();
    const rows = [...view.querySelectorAll('.transcript-virtual-row:not([data-pinned-outside])')].map((row) => {
      const { top, bottom } = row.getBoundingClientRect();
      const style = getComputedStyle(row);
      const lower = new DOMMatrix(style.transform).m42;
      const cut = Number(/inset\(\S+ \S+ ([\d.]+)px/.exec(style.clipPath)?.[1] ?? 0);
      const inner = row.querySelector('.turn-work-sign + *, .transcript-virtual-row-content > :first-child');
      return {
        key: row.dataset.timelineKey,
        top: top - port.top,
        bottom: bottom - cut - port.top,
        foot: bottom - port.top,
        shows: (inner?.getBoundingClientRect().top ?? top) - port.top,
        lower,
        styled: Boolean(row.style.transform || row.style.willChange || row.style.clipPath),
      };
    });
    return {
      rows: Object.fromEntries(rows.map((row) => [row.key, row])),
      order: rows.map(({ key }) => key),
      line: shown('.live-activity')?.getBoundingClientRect().top - port.top,
      gap: view.scrollHeight - view.clientHeight - view.scrollTop,
      following: view.dataset.following === 'true',
    };
  };
  window.watch = (ms, steps = []) =>
    new Promise((done) => {
      const due = steps.map(([at, act]) => [at, new Function(`return (${act})`)()]);
      const frames = [];
      const probe = document.body.appendChild(document.createElement('div'));
      const start = performance.now();
      const tick = () => {
        const at = performance.now() - start;
        while (due.length > 0 && due[0][0] <= at) due.shift()[1](window.rig.core);
        const observer = new ResizeObserver(() => {
          observer.disconnect();
          frames.push({ at, ...read() });
          if (at < ms) requestAnimationFrame(tick);
          else {
            probe.remove();
            done(frames);
          }
        });
        observer.observe(probe);
      };
      requestAnimationFrame(tick);
    });
}

const watch = (p, ms, steps = []) =>
  p.run(
    (length, acts) => window.watch(length, acts),
    ms,
    steps.map(([at, act]) => [at, act.toString()])
  );
const streams = (core) =>
  core.stream('A', 'A few more words of the reply come in here and go on a little. ', undefined, 'tx1');
const lines = (count, apart = 220) => Array.from({ length: count }, (_, at) => [at * apart, streams]);
const PROMPT = 'A:A-u20';

/** A long session at its followed end, a reply streaming in its running turn. */
async function streamingPane(t, options = {}) {
  const p = await openSwitchPage(browser, { virtualTime: true, ...options });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  await p.act(({ core, ws } = window.rig) => {
    core.seed('A', 20, { tools: 1 });
    ws.open(ws.session('A'));
  });
  await p.run(installWatch);
  await watch(p, 1500, [
    [0, (core) => core.prompt('A', { text: 'Go on', at: Date.now() })],
    [
      20,
      (core) => core.runtime('A', { busy: true, spinner: { active: true, startedAt: Date.now(), mode: 'thinking' } }),
    ],
    [200, streams],
  ]);
  return p;
}
/** The same, once the turn has replied and made a call: the words streaming (`tx2`) are ones the next take the place of. */
async function workingPane(t) {
  const p = await streamingPane(t, { replyStyle: 'concise' });
  await watch(p, 1500, [
    [0, (core) => core.settleText('A')],
    [50, (core) => core.started('A', 's0', { name: 'shell', input: { command: 'git log' } })],
    [150, (core) => core.step('A', ['tx1', 's0'], () => ({ command: 'git log' }))],
    [250, (core) => core.answered('A', 's0')],
    [
      400,
      (core) => core.stream('A', 'A few more words of the reply come in here and go on a little. ', undefined, 'tx2'),
    ],
  ]);
  return p;
}
const glides = (frame) => Object.values(frame.rows).some(({ lower }) => lower !== 0);

test('lines of a followed reply bring the rows up in one glide: the end is kept, the working line stands, nothing shows over it', async (t) => {
  const p = await streamingPane(t);
  const frames = await watch(p, 3400, lines(12));
  const [first] = frames;
  const moved = first.rows[PROMPT].top - frames.at(-1).rows[PROMPT].top;
  assert.ok(moved > 60, `the reply grew by lines (${moved}px)`);
  assert.ok(frames.filter(glides).length > 40, 'the rows glide');
  let last = first;
  for (const [at, frame] of frames.entries()) {
    assert.ok(frame.following && Math.abs(frame.gap) <= 1, `frame ${at} is at the end (${frame.gap}px off)`);
    assert.ok(Math.abs(frame.line - first.line) <= 1, `frame ${at}: the working line stands`);
    const step = last.rows[PROMPT].top - frame.rows[PROMPT].top;
    assert.ok(step >= -0.05 && step < 14, `frame ${at}: the rows go up by ${step.toFixed(1)}px`);
    for (const { key, lower } of Object.values(frame.rows))
      assert.ok(lower >= 0 && lower <= 60, `frame ${at}: ${key} is ${lower}px behind`);
    for (const [index, key] of frame.order.entries()) {
      const under = frame.rows[frame.order[index + 1]];
      if (under)
        assert.ok(frame.rows[key].bottom <= under.shows + 0.5, `frame ${at}: ${key} reaches over ${under.key}`);
    }
    last = frame;
  }
  assert.ok(
    Object.values(last.rows).every(({ styled }) => !styled),
    'at rest nothing is left on the rows'
  );
});

test('a reader who leaves the end while the rows glide stays at the place they stood, and nothing glides for them', async (t) => {
  const p = await streamingPane(t);
  const before = await watch(p, 500, lines(3, 60));
  const mid = before.findLast(glides);
  assert.ok(mid, 'the rows glide as they leave');
  const place = await p.run((key) => {
    const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    const row = view.querySelector(`[data-timeline-key="${key}"]`);
    window.rig.core.stream(
      'A',
      'One more line of the reply comes in under them and wraps around once more. '.repeat(2)
    );
    view.dispatchEvent(new WheelEvent('wheel', { deltaY: -200, bubbles: true, cancelable: true }));
    view.scrollTop -= 200;
    const lower = new DOMMatrix(getComputedStyle(row).transform).m42;
    return row.getBoundingClientRect().top - lower - view.getBoundingClientRect().top;
  }, PROMPT);
  const settled = await watch(p, 600);
  const frames = await watch(p, 1500, lines(5));
  for (const [at, frame] of [settled.at(-1), ...frames].entries()) {
    assert.equal(frame.following, false);
    assert.ok(!glides(frame), `frame ${at}: a row glides`);
    assert.ok(Math.abs(frame.rows[PROMPT].top - place) <= 1, `frame ${at}: ${frame.rows[PROMPT].top} for ${place}`);
  }
});

test('rows pushed out of view mid-glide stand whole on the ones under them as the reader scrolls back to them', async (t) => {
  const p = await streamingPane(t);
  await watch(p, 700, lines(8, 80));
  const up = () => {
    const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    view.dispatchEvent(new WheelEvent('wheel', { deltaY: -100, bubbles: true, cancelable: true }));
    view.scrollTop -= 100;
  };
  const scrolled = await watch(
    p,
    900,
    [0, 20, 40, 55, 70].map((at) => [at, up])
  );
  assert.ok(glides(scrolled[0]), 'they glide as the reader comes');
  for (const [at, { rows, order }] of scrolled.entries())
    for (const [index, key] of order.slice(0, order.indexOf(PROMPT)).entries()) {
      const under = rows[order[index + 1]];
      if (rows[key].foot < 0) continue;
      const apart = under.top - rows[key].foot;
      assert.ok(Math.abs(apart) <= 1, `frame ${at}: ${under.key} stands ${apart.toFixed(1)}px off ${key}`);
      const blank = rows[key].foot - rows[key].bottom;
      assert.ok(blank <= 1, `frame ${at}: ${key} goes without its last ${blank.toFixed(1)}px`);
    }
  const left = Object.values(scrolled.at(-1).rows).filter(({ styled }) => styled);
  assert.deepEqual(
    left.map(({ key }) => key),
    [],
    'at rest nothing is left on the rows'
  );
});

test('a prompt sent while the rows glide raises them whole, and leaves nothing on them', async (t) => {
  const p = await streamingPane(t);
  const frames = await watch(p, 1600, [
    ...lines(8, 80),
    [700, (core) => core.prompt('A', { text: 'And this too. '.repeat(40), at: Date.now() })],
    [720, streams],
    [760, streams],
  ]);
  const sent = frames.findLast(({ at }) => at < 700);
  assert.ok(glides(sent), 'they glide as it is sent');
  for (const { at, rows, order } of frames.filter((frame) => frame.at >= 700))
    for (const key of order.slice(0, order.indexOf(PROMPT)).filter((above) => rows[above].foot > 0)) {
      const blank = rows[key].foot - rows[key].bottom;
      assert.ok(blank <= 1, `${Math.round(at)}ms: ${key} goes without its last ${blank.toFixed(1)}px`);
    }
  assert.ok(
    Object.values(frames.at(-1).rows).every(({ styled }) => !styled),
    'at rest nothing is left on the rows'
  );
});

test('with reduced motion a line lands at once', async (t) => {
  const p = await streamingPane(t);
  await p.page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  const frames = await watch(p, 1200, lines(4));
  assert.ok(!frames.some(glides));
});

test('an answer that begins as the work over it folds takes the room of its words: the working line does not rise', async (t) => {
  const p = await workingPane(t);
  const frames = await watch(p, 3200, [
    [0, (core) => core.settleText('A')],
    [100, (core) => core.started('A', 's1', { name: 'shell', input: { command: 'git status' } })],
    [500, (core) => core.step('A', ['tx2', 's1'], () => ({ command: 'git status' }))],
    [800, (core) => core.answered('A', 's1')],
    [1500, (core) => core.stream('A', 'The answer begins. ', undefined, 'answer')],
    [1900, (core) => core.stream('A', 'It goes on in the same words. ', undefined, 'answer')],
  ]);
  const began = frames.findIndex(({ order }) => order.includes('A:answer'));
  assert.ok(began > 0, 'the answer comes');
  const line = ({ order, rows }) => rows[order.at(-1)].shows;
  for (const [at, frame] of frames.slice(began).entries())
    assert.ok(Math.abs(line(frame) - line(frames[began - 1])) <= 1, `${at} frames on it stands at ${line(frame)}`);
});

test('the words an answer comes in place of go line for line as it is written: no row moves, no room shows, and what is left of them closes in one motion as the turn ends', async (t) => {
  const p = await workingPane(t);
  const frames = await watch(p, 6400, [
    ...Array.from({ length: 5 }, (_, at) => [at * 100, streams]),
    [1000, (core) => core.settleText('A')],
    [1100, (core) => core.started('A', 's1', { name: 'shell', input: { command: 'git status' } })],
    [1500, (core) => core.step('A', ['tx2', 's1'], () => ({ command: 'git status' }))],
    [1800, (core) => core.answered('A', 's1')],
    [
      2500,
      (core) => {
        // The reader types meanwhile: only a press on what folds is a press.
        document.querySelector('form.composer textarea').dispatchEvent(new KeyboardEvent('keydown', { bubbles: true }));
        core.stream('A', 'The answer begins. ', undefined, 'answer');
      },
    ],
    ...Array.from({ length: 4 }, (_, at) => [
      3000 + at * 250,
      (core) => core.stream('A', 'A few more words of it come in here and go on a little. ', undefined, 'answer'),
    ]),
    [4500, (core) => core.reply('A')],
    [5000, (core) => core.end('A', { at: Date.now(), idle: { spinner: null } })],
  ]);
  const line = ({ order, rows }) => rows[order.at(-1)].shows;
  const printed = ({ rows }) => rows['A:answer'].bottom - rows['A:answer'].shows;
  const stood = frames.findLast(({ at }) => at < 2500);
  const answered = frames.filter(({ order }) => order.includes('A:answer'));
  assert.ok(
    answered.some(({ order }) => order.includes('A:tx2')),
    'the words before it go as it comes'
  );
  for (const [index, frame] of answered.entries()) {
    const at = `${Math.round(frame.at)}ms`;
    const last = answered[index - 1] ?? stood;
    if (frame.at < 4900) assert.ok(Math.abs(line(frame) - line(stood)) <= 1, `${at}: the working line moves`);
    const down = frame.rows[PROMPT].top - last.rows[PROMPT].top;
    if (frame.at < 5000) assert.ok(Math.abs(down) <= 0.5, `${at}: the prompt moves ${down}px as the answer is written`);
    assert.ok(down >= -0.5, `${at}: the prompt goes back up by ${-down}px`);
    for (const [place, key] of frame.order.slice(0, -2).entries()) {
      const apart = frame.rows[frame.order[place + 1]].top - frame.rows[key].foot;
      if (frame.rows[key].foot > 0) assert.ok(Math.abs(apart) <= 1, `${at}: ${apart}px of room under ${key}`);
    }
    if (index > 0 && frame.at < 5000) assert.ok(printed(last) - printed(frame) <= 1, `${at}: some of the answer goes`);
  }
  const closed = answered.at(-1).rows[PROMPT].top - stood.rows[PROMPT].top;
  assert.ok(closed > 20 && !answered.at(-1).order.includes('A:tx2'), `what is left of them closes (${closed}px)`);
});

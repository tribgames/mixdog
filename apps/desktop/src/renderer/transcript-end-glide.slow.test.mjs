// The followed end of a running turn, as it is painted: what grows there brings the rows up in one glide while the working
// line stands, and nothing that reads a row's place meets the glide.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

let browser;
test.before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
});
test.after(() => browser?.close());

/** Runs in the page: `window.watch(ms, steps, said)` reads every painted frame for `ms`, `steps` run at their times. With
 *  `said`, on until the reply shows the words streamed so many times and its rows rest: when it shows them, and how long a
 *  glide takes, goes by the lines they make in the machine's font. */
function installWatch() {
  const shown = (selector) =>
    document.querySelector(`.persistent-pane-surface:not([data-retained]) ${selector}`) ?? undefined;
  const read = () => {
    const view = shown('.transcript');
    const port = view.getBoundingClientRect();
    const rows = [...view.querySelectorAll('.transcript-virtual-row:not([data-pinned-outside])')].map((row) => {
      // What is cut where the row under it stands goes within its box.
      const content = row.firstElementChild;
      const lowered = (node) => new DOMMatrix(getComputedStyle(node).transform).m42;
      const within = lowered(content);
      const box = row.getBoundingClientRect();
      const [top, bottom] = [box.top + within, box.bottom + within];
      const cut = Number(/inset\(\S+ \S+ (-?[\d.]+)px/.exec(getComputedStyle(row).clipPath)?.[1] ?? -Infinity);
      const inner = row.querySelector('.turn-work-sign + *, .transcript-virtual-row-content > :first-child');
      return {
        key: row.dataset.timelineKey,
        top: top - port.top,
        bottom: Math.min(bottom, box.bottom - cut) - port.top,
        foot: bottom - port.top,
        shows: (inner?.getBoundingClientRect().top ?? top) - port.top,
        dated: row.querySelector('.transcript-day-divider') !== null,
        // What a message has under its date: its sender's name, its attachments, its words.
        parts: [...row.querySelectorAll('.message > *')].map((part) => part.getBoundingClientRect().top - port.top),
        lower: lowered(row) + within,
        styled: Boolean(row.style.clipPath) || [row, content].some((node) => node.getAnimations().length > 0),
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
  /** Whether every row stands at its place, where the frame before had it. Not whether anything is left on them. */
  const rests = (frame, before) => {
    const drawn = ({ rows }) => JSON.stringify(Object.values(rows).map(({ key, top, foot }) => [key, top, foot]));
    return Object.values(frame.rows).every(({ lower }) => lower === 0) && drawn(frame) === drawn(before);
  };
  const shows = () =>
    shown('.transcript-virtual-row[data-timeline-key="A:tx1"]').textContent.split('go on a little.').length - 1;
  window.watch = (ms, steps = [], said = 0) =>
    new Promise((done, fail) => {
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
          const ended = at >= ms && (said === 0 || (shows() === said && rests(frames.at(-1), frames.at(-2))));
          if (!ended && at < ms + 10_000) {
            requestAnimationFrame(tick);
            return;
          }
          probe.remove();
          if (ended) done(frames);
          else fail(new Error(`the rows did not come to rest, ${shows()} of ${said} deliveries shown`));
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
/** The same, until the rows rest under all `said` deliveries of the reply. */
const watchToRest = (p, said, steps) =>
  p.run(
    (length, acts, count) => window.watch(length, acts, count),
    steps.at(-1)[0],
    steps.map(([at, act]) => [at, act.toString()]),
    said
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
  const frames = await watchToRest(p, 13, lines(12));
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

test('the browser draws a glide without the page: rows are styled as a line comes, not as they go', async (t) => {
  const p = await streamingPane(t);
  await p.run(() => {
    window.styled = 0;
    window.cutByPage = 0;
    const rows = '.transcript-virtual-row, .transcript-virtual-row-content';
    new MutationObserver((changes) => {
      window.styled += changes.filter(({ target }) => target.matches(rows)).length;
      for (const { effect } of document.getAnimations())
        if (effect.target?.matches(rows) && effect.getKeyframes().some(({ clipPath }) => clipPath))
          window.cutByPage += 1;
    }).observe(document.body, { subtree: true, attributeFilter: ['style'] });
  });
  const frames = await watch(p, 3400, lines(12));
  const { styled, cutByPage } = await p.run(() => ({ styled: window.styled, cutByPage: window.cutByPage }));
  assert.ok(frames.filter(glides).length > 40, 'the rows glide');
  assert.ok(styled <= 48, `their styles are written ${styled} times for 12 lines`);
  assert.equal(cutByPage, 0, 'none is cut in a way only the page can draw');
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
  const scrolled = await watchToRest(
    p,
    9,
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
  // The reply of the turn the prompt starts is told twice.
  const frames = await watchToRest(p, 2, [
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

/** The glide alone over a prompt, a reply and the working band: `lines(n)` makes the reply so long, `drawn` tells how far
 *  under its place the prompt is and what is left on the rows. */
const GLIDE_ALONE = `
  import { createRef, useRef } from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { useEndGlide } from './transcript-list-end-glide';
  const view = createRef();
  const Row = ({ tag, id }) => (
    <div className="transcript-virtual-row" id={id} style={{ contain: 'layout' }}>
      <div data-tag={tag}><p style={{ margin: 0, height: '100%' }}>{id}</p></div>
    </div>
  );
  function List() {
    const spacer = useRef(null);
    window.glide = useEndGlide(view, spacer);
    return (
      <div ref={view} style={{ height: 300, overflowY: 'auto' }}>
        <div ref={spacer} style={{ paddingTop: 400 }}>
          <Row tag="UserMessage" id="prompt" /><Row tag="AssistantPart" id="reply" /><Row tag="Thinking" id="band" />
        </div>
      </div>
    );
  }
  flushSync(() => createRoot(document.getElementById('root')).render(<List />));
  const rows = [...document.querySelectorAll('.transcript-virtual-row')];
  const nodes = rows.flatMap((row) => [row, row.firstElementChild]);
  const moves = () => nodes.flatMap((node) => node.getAnimations());
  window.lines = (count) => {
    document.getElementById('reply').firstElementChild.style.height = count * 26 + 'px';
    view.current.scrollTop = view.current.scrollHeight;
    window.glide.follow(true);
  };
  window.drawn = () => ({
    lower: new DOMMatrix(getComputedStyle(rows[0]).transform).m42,
    left: moves().length + rows.filter((row) => row.style.clipPath).length,
  });
  /** The glide has long ended, and nothing has told the list: the page was held up, or away. */
  window.stall = async () => {
    const ends = moves().map((move) => ((move.onfinish = null), move.finished));
    await Promise.all(ends);
    await new Promise((resolve) => setTimeout(resolve, 600));
  };
  window.frame = () => new Promise(requestAnimationFrame);
`;
async function glidingAlone(t) {
  const { outputFiles } = await build({
    stdin: { contents: GLIDE_ALONE, loader: 'jsx', resolveDir: fileURLToPath(new URL('.', import.meta.url)) },
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    define: { 'process.env.NODE_ENV': '"production"' },
  });
  const page = await browser.newPage();
  t.after(() => page.close());
  await page.setContent('<div id="root"></div>');
  await page.addScriptTag({ content: outputFiles[0].text });
  const lower = await page.evaluate(async () => {
    window.lines(2);
    window.lines(2);
    await window.frame();
    window.lines(3);
    while (document.getAnimations().some(({ startTime }) => startTime === null)) await window.frame();
    return window.drawn().lower;
  });
  assert.ok(lower > 0, `the rows glide (${lower}px)`);
  return page;
}

test('a line that comes once the glide before it is over, before the page is told so, glides from its own beginning', async (t) => {
  const page = await glidingAlone(t);
  const { at, next } = await page.evaluate(async () => {
    await window.stall();
    window.lines(4);
    const at = window.drawn();
    await window.frame();
    await window.frame();
    return { at, next: window.drawn() };
  });
  assert.equal(at.lower, 26);
  assert.ok(next.lower > 15, `two frames on it is ${next.lower}px behind`);
});

test('a glide that is over leaves nothing once the rows are let go of, or stand, before the page is told so', async (t) => {
  for (const act of ['forget', 'follow']) {
    const page = await glidingAlone(t);
    const drawn = await page.evaluate(async (what) => {
      await window.stall();
      window.glide[what](true);
      return window.drawn();
    }, act);
    assert.deepEqual(drawn, { lower: 0, left: 0 }, act);
  }
});

test('what changes over the view in a reply taller than it moves no line in the view; a line under them does', async (t) => {
  const page = await glidingAlone(t);
  const drawn = await page.evaluate(async () => {
    await window.stall();
    const block = (px, tag = 'div') => `<${tag} style="display: block; margin: 0; height: ${px}px"></${tag}>`;
    // What shows of it: many blocks with some that take no room, one list, one code block.
    const shapes = {
      blocks: [`<div class="markdown">${block(500) + block(1).repeat(3000) + (block(100) + block(0)).repeat(6)}</div>`],
      list: [`${block(500)}<ul style="margin: 0; padding: 0">${block(100, 'li').repeat(8)}</ul>`, 'ul'],
      code: [block(500) + block(800, 'pre')],
    };
    const reply = document.getElementById('reply').firstElementChild;
    document.getElementById('band').firstElementChild.style.height = '26px';
    reply.style.height = 'auto';
    const view = reply.closest('[style*="overflow"]');
    const pin = async () => {
      view.scrollTop = view.scrollHeight;
      window.glide.follow(true);
      const moves = document.getAnimations().length;
      await window.frame();
      return moves;
    };
    let reads = 0;
    const read = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function count() {
      reads += 1;
      return read.call(this);
    };
    const drawn = {};
    for (const [shape, [html, grows]] of Object.entries(shapes)) {
      reply.innerHTML = `<div class="message-body">${html}</div>`;
      const body = reply.firstElementChild;
      const first = body.querySelector('div:not(.markdown)');
      await pin();
      await window.stall();
      await pin();
      reads = 0;
      first.style.height = '200px';
      const over = await pin();
      drawn[shape] = { over, few: reads < 60 };
      (body.querySelector(grows ?? '.markdown') ?? body).insertAdjacentHTML('beforeend', block(26, grows ? 'li' : 'div'));
      drawn[shape].under = (await pin()) > 0;
    }
    return drawn;
  });
  const still = { over: 0, few: true, under: true };
  assert.deepEqual(drawn, { blocks: still, list: still, code: still });
});

test('an older row stands at its place at once as the reply loses its head to it, with a row between that draws nothing', async (t) => {
  const page = await glidingAlone(t);
  const moves = await page.evaluate(async () => {
    await window.stall();
    const prompt = document.getElementById('prompt');
    const comesUnderPrompt = (tag, px) =>
      prompt.insertAdjacentHTML(
        'afterend',
        `<div class="transcript-virtual-row"><div data-tag="${tag}" style="height: ${px}px"></div></div>`
      );
    const reply = document.getElementById('reply').firstElementChild;
    document.getElementById('band').firstElementChild.style.height = '26px';
    reply.style.height = 'auto';
    reply.innerHTML = '<div style="height: 56px"></div><div class="message-body" style="height: 180px"></div>';
    const view = reply.closest('[style*="overflow"]');
    const pin = () => {
      view.scrollTop = view.scrollHeight;
      window.glide.follow(true);
      return document.getAnimations().length;
    };
    prompt.firstElementChild.hidden = true;
    comesUnderPrompt('ToolActivity', 0);
    pin();
    await window.stall();
    pin();
    reply.firstElementChild.remove();
    comesUnderPrompt('AssistantPart', 84);
    return pin();
  });
  assert.equal(moves, 0);
});

test('a glide under way ends at its place as the window is hidden, and as reduced motion is turned on', async (t) => {
  const hidden = await glidingAlone(t);
  const away = await hidden.evaluate(() => {
    Object.defineProperty(document, 'hidden', { configurable: true, value: true });
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    return window.drawn();
  });
  assert.deepEqual(away, { lower: 0, left: 0 }, 'hidden');
  const page = await glidingAlone(t);
  await page.evaluate(() => {
    window.lines(4);
    window.reduced = new Promise((resolve) => {
      matchMedia('(prefers-reduced-motion: reduce)').addEventListener('change', () => resolve(window.drawn()));
    });
    // Only the change may end it: its own time stands.
    for (const move of document.getAnimations()) move.playbackRate = 0;
  });
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  assert.deepEqual(await page.evaluate(() => window.reduced), { lower: 0, left: 0 }, 'reduced motion');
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

test('the words an answer comes in place of go line for line as it is written: no row moves, no room shows between them, and what is left of theirs as the turn ends stays under the answer', async (t) => {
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
    const moved = frame.rows[PROMPT].top - stood.rows[PROMPT].top;
    assert.ok(Math.abs(moved) <= 0.5, `${at}: the prompt moves ${moved}px`);
    for (const [place, key] of frame.order.slice(0, -2).entries()) {
      const apart = frame.rows[frame.order[place + 1]].top - frame.rows[key].foot;
      if (frame.rows[key].foot > 0) assert.ok(Math.abs(apart) <= 1, `${at}: ${apart}px of room under ${key}`);
    }
    if (index > 0 && frame.at < 5000) assert.ok(printed(last) - printed(frame) <= 1, `${at}: some of the answer goes`);
  }
  assert.ok(!answered.at(-1).order.includes('A:tx2'), 'the words before it are gone');
});

const said = (text) => [{ type: 'text', text }];
const FIRST = {
  prompt: { content: said('Go on') },
  'prompt of a picture alone': { content: said('[Image #1]') },
  'message of another session': {
    content: said('It is ready.'),
    details: { sender: 'lead', fromSession: 'B', fromName: 'Site' },
  },
};
for (const [where, size] of Object.entries({ PC: {}, phone: { width: 390, height: 780, phone: true } }))
  test(`the first message of a coding page stands still as the rows before it come and it takes its date (${where})`, async (t) => {
    const p = await openSwitchPage(browser, { virtualTime: true, ...size });
    t.after(p.close);
    await p.run(installWatch);
    const viewport = p.page.viewport();
    for (const [kind, message] of Object.entries(FIRST)) {
      await p.page.setViewport(viewport);
      await p.act(
        async (id, first) => {
          const { core, ws } = window.rig;
          const at = Date.now();
          for (let n = 0; n < 6; n += 1) {
            core.prompt(id, { text: 'Go on', at: at - 86_400_000 });
            core.reply(id);
            core.end(id, { at: at - 86_400_000 });
          }
          // The newest rows, 32 items, are this turn and none before it.
          core.wake(id);
          core.record(id, `${id}-first`, [{ type: 'userMessage', id: `${id}-first`, ...first, meta: { at } }]);
          for (let n = 0; n < 29; n += 1) core.tool(id, `${id}-call${n}`);
          core.reply(id, { body: 'One more line.\n\n'.repeat(16) });
          core.end(id, { at });
          core.hold();
          ws.open(ws.session(id));
          await new Promise((resolve) => setTimeout(resolve, 100));
          core.release();
          core.hold();
        },
        kind,
        message
      );
      // The rows fill the view, or it would not be shown yet, and the message stands at its top.
      const over = await p.run(() => {
        const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
        return view.scrollHeight - view.clientHeight;
      });
      await p.page.setViewport({ ...viewport, height: viewport.height + over - 10 });
      await p.act(() => {});
      const frames = await watch(p, 900, [[100, (core) => core.release()]]);
      const [stood, ...later] = frames.map(({ rows }) => rows[`${kind}:${kind}-first`]);
      assert.ok(stood.parts[0] > 0 && !stood.dated, `${kind}: it is in view, with no date yet`);
      assert.ok(later.at(-1).dated, `${kind}: its date comes`);
      for (const [at, { parts }] of later.entries())
        for (const [part, top] of parts.entries())
          assert.ok(Math.abs(top - stood.parts[part]) <= 0.5, `${kind}, frame ${at}: ${top} for ${stood.parts[part]}`);
    }
    assert.deepEqual(p.errors, []);
  });

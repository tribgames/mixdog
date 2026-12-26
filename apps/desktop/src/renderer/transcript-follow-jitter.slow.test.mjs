// The followed end of a running turn in the real pane (test-support/session-switch-*), painted frame by painted frame:
// the tail stays where it sits above the composer through the turn's end, the island and the composer changing height
// and new rows arriving; follow lets go only when the reader scrolls away or a selection collapses above the end.
import assert from 'node:assert/strict';
import test from 'node:test';
import { ISLAND_COLLAPSE_GRACE_MS } from './composer-island-layout.ts';
import { easedAt } from './test-support/height-motion.mjs';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

let browser;
test.before(async () => {
  browser = await launchSwitchBrowser();
});
test.after(() => browser?.close());

/** Page script: `window.__jitter` samples the shown pane after each frame's layout (a ResizeObserver created after the
 *  pane's own), and logs the offsets its scroll events report and the heights written to its spacer. */
function installProbe() {
  const surface = () =>
    document.querySelector('.persistent-pane-surface:not([data-retained]):not([data-preparing])') ?? document;
  const parts = () => {
    const view = surface().querySelector('.transcript');
    return {
      view,
      dock: view.closest('.conversation').querySelector('.composer-region'),
      spacer: view.querySelector('.transcript-virtual-space'),
    };
  };
  const tenth = (value) => Math.round(value * 10) / 10;
  const textGap = (view, status) => {
    const band = status.closest('.transcript-virtual-row');
    const reply = [...view.querySelectorAll('.message.streaming')].at(-1);
    const row = reply?.closest('.transcript-virtual-row');
    if (!band || !row || Number(band.dataset.index) !== Number(row.dataset.index) + 1) return null;
    // The reply's last block as drawn: a paragraph's last line, or a code block's box around its last line.
    const block = reply.querySelector('.markdown')?.lastElementChild;
    if (!block) return null;
    const bottom = block.getBoundingClientRect().bottom;
    const visible =
      getComputedStyle(row).overflowY === 'clip' ? Math.min(bottom, row.getBoundingClientRect().bottom) : bottom;
    return tenth(band.getBoundingClientRect().top - visible);
  };
  const sample = () => {
    const { view, dock } = parts();
    let last = null;
    for (const row of view.querySelectorAll('.transcript-virtual-row')) {
      if (row.getBoundingClientRect().height > 0 && (!last || Number(row.dataset.index) > Number(last.dataset.index)))
        last = row;
    }
    const jump = surface().querySelector('.jump-to-latest');
    // Every live status row the pane draws: the band's is the only one.
    const statuses = [...view.closest('.conversation').querySelectorAll('.live-activity-status')].filter(
      (node) => node.getClientRects().length > 0
    );
    const status = statuses.length === 1 ? statuses[0] : null;
    return {
      client: view.clientHeight,
      statuses: statuses.length,
      // The status row's painted top above the dock's top edge, as it is drawn.
      status: status ? tenth(dock.getBoundingClientRect().top - status.getBoundingClientRect().top) : null,
      // The room from the last line of the streaming reply's text down to the band, when the band follows the reply.
      textGap: status ? textGap(view, status) : null,
      top: tenth(view.scrollTop),
      // The painted tail's distance above the dock's top edge.
      tail: last ? tenth(dock.getBoundingClientRect().top - last.getBoundingClientRect().bottom) : null,
      dock: tenth(dock.getBoundingClientRect().top),
      following: view.dataset.following === 'true',
      jump: Boolean(jump) && jump.getAttribute('aria-hidden') !== 'true',
      end: tenth(view.scrollHeight - view.clientHeight - view.scrollTop),
      // What the dock carries: a change of it lands in the frame that paints it.
      carried: [
        dock.querySelector('.composer-island')?.getAttribute('data-mode') ?? '',
        Boolean(dock.querySelector('.composer-island-approval')),
        Math.round(dock.querySelector('form.composer')?.getBoundingClientRect().height ?? 0),
      ].join(),
    };
  };
  const log = { scrolls: [], spacer: [] };
  let watched = null;
  const watch = () => {
    const { view, spacer } = parts();
    if (watched === view) return;
    watched = view;
    let last = view.scrollTop;
    view.addEventListener(
      'scroll',
      () => {
        log.scrolls.push(tenth(view.scrollTop - last));
        last = view.scrollTop;
      },
      { passive: true }
    );
    new MutationObserver((records) => {
      // Each record holds the height before its write; the last write is the current one.
      for (const [at, record] of records.entries()) {
        if (at > 0)
          log.spacer.push(Number.parseFloat(/height:\s*([\d.]+)px/.exec(record.oldValue ?? '')?.[1] ?? 'NaN'));
      }
      log.spacer.push(Number.parseFloat(spacer.style.height));
    }).observe(spacer, { attributes: true, attributeFilter: ['style'], attributeOldValue: true });
  };
  /** `count` painted frames, `act` run in the first one's animation callback. */
  const paint = (count, act = () => {}) =>
    new Promise((done) => {
      const out = [];
      const probe = document.createElement('div');
      probe.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
      document.body.append(probe);
      let frame = 0;
      const observer = new ResizeObserver(() => {
        if (frame > 0) out.push(sample());
      });
      observer.observe(probe);
      const tick = () => {
        frame += 1;
        if (frame === 1) act(window.rig);
        probe.style.width = `${(frame % 2) + 1}px`;
        if (frame < count) requestAnimationFrame(tick);
        else
          requestAnimationFrame(() => {
            observer.disconnect();
            probe.remove();
            done(out);
          });
      };
      requestAnimationFrame(tick);
    });
  /** Consecutive painted frames, `act` run in the first one's animation callback, until `stop()` holds after at least
   *  `min` frames (or `max` frames elapse). */
  const paintUntil = (stop, act = () => {}, { min = 2, max = 1000 } = {}) =>
    new Promise((done) => {
      const out = [];
      const probe = document.createElement('div');
      probe.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
      document.body.append(probe);
      let frame = 0;
      let reached = false;
      const observer = new ResizeObserver(() => {
        if (frame === 0) return;
        out.push(sample());
        if (frame >= min && stop()) reached = true;
      });
      observer.observe(probe);
      const tick = () => {
        if (reached || frame >= max) {
          observer.disconnect();
          probe.remove();
          done({ frames: out, reached });
          return;
        }
        frame += 1;
        if (frame === 1) act(window.rig);
        probe.style.width = `${(frame % 2) + 1}px`;
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    });
  window.__jitter = {
    sample,
    paint,
    paintUntil,
    log,
    watch,
    reset() {
      log.scrolls.length = 0;
      log.spacer.length = 0;
    },
  };
}

/** The deepest a written spacer height fell below a height written after it: a spacer that shrank first and grew back. */
function spacerDip(heights) {
  let dip = 0;
  for (let at = 0; at < heights.length; at += 1) {
    const later = Math.max(...heights.slice(at + 1));
    if (Number.isFinite(later)) dip = Math.max(dip, Math.min(later, heights[at - 1] ?? later) - heights[at]);
  }
  return Math.round(dip);
}

/** How far the painted tail strayed from where it sat before the change, across `frames`. */
function tailDrift(frames, rest) {
  return Math.max(0, ...frames.filter((frame) => frame.tail !== null).map((frame) => Math.abs(frame.tail - rest)));
}

/** `reply: false`: the turn runs with no reply streaming yet. */
async function streamingPane(t, { reply = true } = {}) {
  const p = await openSwitchPage(browser);
  t.after(async () => {
    const { errors } = p;
    await p.page.close();
    assert.deepEqual(errors, []);
  });
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(installProbe);
  await p.act((reply) => {
    window.rig.core.prompt('A');
    if (reply) window.rig.core.stream('A', 'The reply starts streaming with a first paragraph of words. ');
  }, reply);
  await p.run(() => window.__jitter.watch());
  const rest = await p.run(() => window.__jitter.sample());
  assert.equal(rest.following, true, 'the pane follows the running turn');
  return { p, rest };
}

test('a reader just above the end stays on the same lines when the band behind the dock moves', async (t) => {
  const { p } = await streamingPane(t, { reply: false });
  await p.act(() => window.rig.core.stream('A', 'A long paragraph that fills the transcript. '.repeat(110)));
  // The whole paragraph written and laid out, so the reader leaves an end that has stopped growing: its last words drawn,
  // then the panes at rest by their own signals.
  const written = (ending) =>
    p.run(async (ending) => {
      const reply = () => document.querySelector('.transcript[data-session-key="A"] .message.streaming');
      while (!reply().textContent.trimEnd().endsWith(ending))
        await new Promise((resolve) => requestAnimationFrame(resolve));
      await window.rig.settle();
    }, ending);
  await written('fills the transcript.');
  await p.run(() => window.rig.wheel('pane-1', -80));
  const read = () => {
    const view = document.querySelector('.transcript[data-session-key="A"]');
    const band = view.querySelector('[data-tag="Thinking"]').getBoundingClientRect();
    const reply = view.querySelector('.message.streaming').getBoundingClientRect();
    return {
      following: view.dataset.following,
      top: reply.top,
      bottom: reply.bottom,
      fills: reply.top < view.getBoundingClientRect().top,
      covered:
        band.top >= view.closest('.conversation').querySelector('.composer-region').getBoundingClientRect().top &&
        band.top < view.getBoundingClientRect().bottom,
    };
  };
  const before = await p.run(read);
  assert.equal(before.following, 'false');
  assert.ok(before.fills && before.covered, JSON.stringify(before));
  await p.act(() => window.rig.core.stream('A', `${'\n\nAnother line of the answer. '.repeat(24)}\n\nThe last line.`));
  // The paced reveal writes the new lines over the frames after the stream lands.
  await written('The last line.');
  const after = await p.run(read);
  assert.ok(after.bottom - after.top > before.bottom - before.top, 'the reply grew');
  assert.equal(after.top, before.top, 'a hidden band is not a reading anchor');
});

test('opening a long changes list at the followed end follows until the clicked card heading reaches the top, and closing it comes back to the end', async (t) => {
  const { p } = await streamingPane(t, { reply: false });
  await p.act(() => {
    const { core } = window.rig;
    const paths = Array.from({ length: 14 }, (_, index) => `src/item${index}.ts`);
    core.changes('A-u31', paths);
    core.reply('A', { body: 'Updated the files. '.repeat(200) });
    core.end('A', { changes: true });
    core.prompt('A');
    core.reply('A', { body: 'One more answer.' });
    core.end('A');
  });
  const heading = () => document.querySelector('.turn-changes-card').getBoundingClientRect().top;
  const before = await p.run(heading);
  assert.ok(
    await p.run(() => {
      const card = document.querySelector('.turn-changes-card');
      const top = card.closest('.transcript').getBoundingClientRect().top;
      return (
        card.closest('.transcript-virtual-row').getBoundingClientRect().top < top &&
        card.getBoundingClientRect().top > top
      );
    }),
    'the card is visible under a reply starting above the viewport'
  );
  const atEnd = () => {
    const view = document.querySelector('.turn-changes-card').closest('.transcript');
    return Math.abs(view.scrollHeight - view.clientHeight - view.scrollTop) <= 1;
  };
  // Where the card's heading, above the list and its "more" toggle the reader clicks, stands under the view's top.
  const fromTop = () => {
    const card = document.querySelector('.turn-changes-card');
    return card.getBoundingClientRect().top - card.closest('.transcript').getBoundingClientRect().top;
  };
  const start = await p.run(fromTop);
  assert.ok(start > 0, 'the heading starts in view');
  await p.act(() => document.querySelector('.turn-changes-more').click());
  assert.ok((await p.run(heading)) < before, 'the opened list took its room above the end');
  // The list opens taller than the room above the heading: the view rises with it until the heading reaches the top,
  // stops there and lets follow go.
  const opened = await p.run(fromTop);
  assert.ok(opened >= -1 && opened <= 4, `opened, the heading rests at the top (${opened})`);
  assert.equal((await p.run(() => window.__jitter.sample())).following, false, 'opened, follow let go at the heading');
  assert.equal(await p.run(atEnd), false, 'opened, the rest of the list runs on below the view');
  await p.act(() => document.querySelector('.turn-changes-more').click());
  // Closed, too little stands below the card to keep it at the top: the view comes back to the end it left, the
  // heading where it stood before it opened, and follows it again.
  const closed = await p.run(fromTop);
  assert.ok(Math.abs(closed - start) <= 1, `closed, the heading is back where it stood (${closed}, was ${start})`);
  assert.ok(await p.run(atEnd), 'closed, the end in view');
  assert.equal((await p.run(() => window.__jitter.sample())).following, true, 'closed, following again');
});

test('a turn that ends hands its live band to its footer without the spacer shrinking first or the tail moving', async (t) => {
  const problems = [];
  for (const changes of [false, true]) {
    const { p, rest } = await streamingPane(t);
    await p.run(() => window.__jitter.paint(6, (rig) => rig.core.stream('A', 'to the end of it.')));
    if (changes) await p.run(() => window.rig.core.changes('A-u31', ['src/app.ts', 'src/list.ts']));
    const before = await p.run(() => window.__jitter.sample());
    await p.run(() => window.__jitter.reset());
    const frames = await p.run(() =>
      window.__jitter.paint(24, (rig) => {
        rig.core.reply('A');
        rig.core.end('A');
      })
    );
    const log = await p.run(() => window.__jitter.log);
    const label = changes ? 'with a changes card' : 'with its footer';
    const metrics = {
      spacerDip: spacerDip(log.spacer),
      upwardScrolls: log.scrolls.filter((delta) => delta < 0),
      tailDrift: tailDrift(frames, before.tail),
      following: frames.every((frame) => frame.following),
    };
    t.diagnostic(`turn end ${label}: ${JSON.stringify(metrics)}`);
    if (metrics.spacerDip > 0) problems.push(`${label}: the spacer shrank ${metrics.spacerDip}px before the footer`);
    if (metrics.upwardScrolls.length > 0) problems.push(`${label}: the view was clamped up`);
    if (metrics.tailDrift > 0.5) problems.push(`${label}: the tail moved ${metrics.tailDrift}px`);
    if (!metrics.following || Math.abs(frames.at(-1).end) > 1) problems.push(`${label}: the end was not kept`);
    assert.equal(rest.following, true);
  }
  assert.deepEqual(problems, []);
});

/** What a group keeps over its header (13-tool-cards.css): under a prompt the line stands that much lower in it than in a
 *  row of its own. */
const OVER_HEADER = 2;

/** What is wrong with the way the status goes from `from` down to `to` above the dock: it slides there, one way, and rests. */
function joinProblems(label, frames, from, to) {
  const path = [from, ...frames.map((frame) => frame.status)];
  const problems = path
    .slice(1)
    .flatMap((status, at) =>
      status > path[at] ? [`${label} frame ${at}: the status went back from ${path[at]}px to ${status}px`] : []
    );
  if (!path.some((status) => status < from && status > to)) problems.push(`${label}: the status went there at once`);
  if (path.at(-1) !== to) problems.push(`${label}: the status rests ${path.at(-1)}px above the dock, not ${to}px`);
  return problems;
}

/** Each frame of a followed turn whose live status moved off its place above the dock (`rest`, its top above the dock's
 *  top), was drawn other than once, or whose band stood off the streaming reply's last line by other than `gap`. */
function statusProblems(label, frames, rest, gap) {
  const problems = [];
  for (const [at, frame] of frames.entries()) {
    if (frame.statuses !== 1) {
      problems.push(`${label} frame ${at}: ${frame.statuses} status rows`);
      continue;
    }
    if (rest !== null && Math.abs(frame.status - rest) > 1) {
      problems.push(`${label} frame ${at}: the status is ${frame.status}px above the dock, not ${rest}px`);
    }
    if (frame.textGap !== null && Math.abs(frame.textGap - gap) > 1) {
      problems.push(`${label} frame ${at}: the band is ${frame.textGap}px under the reply's text, not ${gap}px`);
    }
  }
  return problems;
}

const STATUS_WORDS = 'more words of the reply that carry its paragraph on across the reading column, line after line ';

test('the live status stays where it sits above the dock in every frame of a followed turn, drawn once, the band a fixed way under the text', async (t) => {
  const problems = [];
  let rest = null;
  /** The frames of each step `steps` paints in `p`, judged against where the status sat at rest; in the header of a call's
   *  group (`hosted`) it slides to its place there and stays. */
  const judge = async (p, steps) => {
    await p.run(() => window.__jitter.paint(30));
    const still = await p.run(() => window.__jitter.sample());
    assert.equal(still.statuses, 1, 'the running turn draws its status once');
    rest ??= still;
    if (still.textGap !== null) assert.equal(still.textGap, rest.textGap, 'the band stands under the text as it did');
    assert.equal(still.status, rest.status, 'the status sits above the dock as it did');
    let last = still;
    let at = rest.status;
    for (const [label, step, hosted] of steps) {
      const frames = await step();
      t.diagnostic(
        `${label}: ${JSON.stringify(frames.map((frame) => [frame.statuses, frame.status, frame.textGap, frame.top]))}`
      );
      const seat = hosted ? rest.status - OVER_HEADER : rest.status;
      if (hosted && at !== seat) problems.push(...joinProblems(label, frames, at, seat));
      problems.push(...statusProblems(label, frames, hosted && at !== seat ? null : seat, rest.textGap));
      at = seat;
      last = frames.at(-1);
    }
    // The paced reveal shows each step over frames of its own: what grew is judged over them all.
    assert.ok(last.top > still.top + 20, `the transcript grew under the status (${still.top} to ${last.top})`);
  };
  const streamStep = (p, delta) => () =>
    p.run((delta) => window.__jitter.paint(24, (rig) => rig.core.stream('A', delta)), delta);

  // A reply streaming Markdown, its last paragraph then arriving whole and draining out as the reply is stored.
  const streaming = (await streamingPane(t)).p;
  await judge(streaming, [
    ...[1, 2, 3, 4, 5].map((line) => [`line wrap ${line}`, streamStep(streaming, STATUS_WORDS)]),
    ['a paragraph starts', streamStep(streaming, `\n\nA new paragraph opens under the last one, ${STATUS_WORDS}`)],
    ['a list starts', streamStep(streaming, '\n\n- A list item that says a few words\n- And a second item after it\n')],
    ['a code block starts', streamStep(streaming, '\n\n```js\nconst first = 1;\nconst second = 2;\n```\n\n')],
    ['a paragraph after the code', streamStep(streaming, `After the code, ${STATUS_WORDS}`)],
    [
      'the final drain',
      async () => {
        const drain = await streaming.run(
          (words) =>
            window.__jitter.paintUntil(
              () => window.rig.rowText('pane-1', 'A:A-r31')?.includes('drained.'),
              (rig) => {
                rig.core.stream('A', `\n\nThe last paragraph arrives whole: ${words.repeat(4)}drained.`);
                rig.core.reply('A');
              },
              { max: 900 }
            ),
          STATUS_WORDS
        );
        assert.ok(drain.reached, 'the reply drained out');
        return [...drain.frames, ...(await streaming.run(() => window.__jitter.paint(20)))];
      },
    ],
  ]);

  // A tool row arriving under the prompt, completing and easing to its size, and the reply streaming after it.
  const tooled = (await streamingPane(t, { reply: false })).p;
  await judge(tooled, [
    [
      'a tool row arrives',
      () =>
        tooled.run(() =>
          window.__jitter.paint(40, (rig) => rig.core.tool('A', 'A-status', { done: false, name: 'grep' }))
        ),
      true,
    ],
    [
      'the tool row completes and eases',
      () => tooled.run(() => window.__jitter.paint(60, (rig) => rig.core.tool('A', 'A-status', { name: 'grep' }))),
      true,
    ],
    ['the reply streams after it', streamStep(tooled, `The reply after the tool, ${STATUS_WORDS}`)],
  ]);
  assert.deepEqual(problems, []);
});

/** Page script: where a line of the shown pane's text holding `word` stands below the viewport's top (null when none
 *  is laid out), whether the pane follows, and the changes cards it shows. */
function lineProbe(word) {
  const view = document.querySelector(
    '.persistent-pane-surface:not([data-retained]):not([data-preparing]) .transcript'
  );
  const box = view.getBoundingClientRect();
  const state = {
    following: view.dataset.following === 'true',
    cards: view.querySelectorAll('.turn-changes-card').length,
    pill: view.querySelector('.turn-changes-footer-pill')?.dataset.fileCount ?? null,
    update: view.querySelector('.turn-changes-update')?.textContent ?? null,
    // Each turn card drawn: what it lists and how tall it is.
    drawn: [...view.querySelectorAll('.transcript-visualize-turn, .turn-changes-card')]
      .map(
        (card) =>
          `${card.dataset.visualizeCount ? `previews ${card.dataset.visualizeCount}` : `files ${card.dataset.fileCount}`}:${Math.round(card.getBoundingClientRect().height)}`
      )
      .join(' '),
    /** Each card's height by its kind. */
    heights: Object.fromEntries(
      [...view.querySelectorAll('.transcript-visualize-turn, .turn-changes-card')].map((card) => [
        card.dataset.visualizeCount ? 'previews' : 'files',
        Math.round(card.getBoundingClientRect().height),
      ])
    ),
  };
  const walker = document.createTreeWalker(view, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const at = node.data.indexOf(word);
    if (at < 0) continue;
    const range = document.createRange();
    range.setStart(node, at);
    range.setEnd(node, at + word.length);
    const rect = range.getBoundingClientRect();
    if (rect.height > 0) return { ...state, line: Math.round((rect.top - box.top) * 10) / 10 };
  }
  return { ...state, line: null };
}

/** Page script: from now on each painted frame is one 60 Hz frame later than the last, however late it really comes,
 *  and time does not pass within a frame. A motion then paints every step it has on any runner: on a slow one a
 *  delayed frame would otherwise jump past them. */
function installFrameClock() {
  const raf = window.requestAnimationFrame.bind(window);
  let now = performance.now();
  let painted = null;
  Object.defineProperty(performance, 'now', { configurable: true, value: () => now });
  window.requestAnimationFrame = (callback) =>
    raf((real) => {
      if (real !== painted) {
        painted = real;
        now += 1000 / 60;
      }
      callback(now);
    });
}

/** 30 painted frames of the turn's end (`lineProbe` of "Zanzibar" in each): the reply stored and the turn ended in
 *  the first, the reader's wheel up a little in frame `scrollAt`, the held reads of the turn's changes answered in
 *  frame `answerAt`. */
function settleFrames(p, { answerAt, scrollAt = 0, endChanges = undefined }) {
  return p.run(
    (probe, answerAt, scrollAt, endChanges) =>
      new Promise((done) => {
        const sample = new Function(`return (${probe})('Zanzibar')`);
        const out = [];
        const marker = document.createElement('div');
        marker.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
        document.body.append(marker);
        let frame = 0;
        const observer = new ResizeObserver(() => {
          if (frame > 0) out.push({ frame, ...sample() });
        });
        observer.observe(marker);
        const tick = () => {
          frame += 1;
          if (frame === 1) {
            window.rig.core.reply('A');
            window.rig.core.end('A', endChanges ? { changes: endChanges } : undefined);
          }
          if (frame === scrollAt) {
            const log = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
            log.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true, cancelable: true }));
            log.scrollTop -= 40;
          }
          if (frame === answerAt) window.rig.core.answerReads();
          marker.style.width = `${(frame % 2) + 1}px`;
          if (frame < 30) requestAnimationFrame(tick);
          else
            requestAnimationFrame(() => {
              observer.disconnect();
              marker.remove();
              done(out);
            });
        };
        requestAnimationFrame(tick);
      }),
    lineProbe.toString(),
    answerAt,
    scrollAt,
    endChanges
  );
}

test("a tool-heavy turn that settles while followed: its changes card is drawn at once and kept, its read late, and the reply's lines never come back down", async (t) => {
  const p = await openSwitchPage(browser);
  t.after(async () => {
    const { errors } = p;
    await p.page.close();
    assert.deepEqual(errors, []);
  });
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  // Tool rounds with notes between them, a write the turn's records name, and a call still running as the reply
  // starts. The core's read of the turn's changes answers late, and lists nothing.
  await p.act(() => {
    const { core } = window.rig;
    core.prompt('A');
    for (let round = 0; round < 3; round += 1) {
      core.tool('A', `A-p31.${round}`, { name: 'read' });
      core.tool('A', `A-q31.${round}`, { name: 'grep' });
      core.reply('A', { storedId: `A-m31.${round}`, body: `Note ${round} on what the tools found so far.` });
    }
    core.tool('A', 'A-w31', { name: 'write', input: { path: 'src/app.ts', content: 'one\ntwo\n' } });
    core.tool('A', 'A-s31', { done: false, name: 'shell', input: { command: 'npm test' } });
    core.holdReads();
  });
  await p.act(() => {
    const { core } = window.rig;
    core.tool('A', 'A-s31', { name: 'shell', input: { command: 'npm test' } });
    core.stream('A', 'Zanzibar opens the reply with a first paragraph of words long enough to wrap in the pane. ');
    core.stream('A', `${'More words of the reply follow it. '.repeat(8)}\n\n`);
    core.stream('A', '```ts\nconst a = 1;\nconst b = 2;\n```\n\n- one\n- two\n\nThe last words.');
  });
  // The paced text has drained into the row.
  await p.run(
    () =>
      new Promise((done, fail) => {
        const until = performance.now() + 8000;
        const look = () => {
          if (window.rig.rowText('pane-1', 'A:A-r31')?.includes('The last words.')) done();
          else if (performance.now() > until) fail(new Error('the reply never showed its last words'));
          else setTimeout(look, 50);
        };
        look();
      })
  );
  await p.act(() => {});
  const rest = await p.run(lineProbe, 'Zanzibar');
  assert.equal(rest.following, true, 'the pane follows the running turn');
  assert.ok(rest.line !== null && rest.line > 0, 'the line is on screen');
  await p.run(installFrameClock);
  const frames = await settleFrames(p, { answerAt: 6 });
  const arrived = frames.findIndex((frame) => frame.cards > 0);
  assert.ok(arrived >= 0 && arrived < 5, `the card is drawn as the turn ends (frame ${arrived + 1})`);
  const end = frames.at(-1);
  assert.ok(end.line !== null && rest.line - end.line >= end.heights.files, 'the card took its room');
  for (const [at, frame] of frames.entries()) {
    const elapsed = Math.max(0, frame.frame - frames[arrived].frame) * (1000 / 60);
    const expected = easedAt(rest.line, end.line, elapsed);
    assert.ok(
      frame.line !== null && Math.abs(frame.line - expected) <= 1,
      `frame ${at}: line ${frame.line}, curve ${expected}`
    );
    assert.ok(frame.line <= (frames[at - 1]?.line ?? rest.line), `frame ${at}: the line never drops back`);
  }
  assert.ok(
    frames.slice(arrived).every((frame) => frame.cards === 1),
    'and stays after the read answers'
  );
  assert.ok(
    frames.every((frame) => frame.following),
    'follow held'
  );
});

test("a streamed table is laid out as it settles: a followed reply that ends in one, or goes on after one, holds its lines through the turn's end", async (t) => {
  const TABLE =
    '| name | value |\n| --- | --- |\n| alpha | 1 |\n' +
    '| beta | a long cell that goes on well past half of the width of the column, so an even grid would wrap it |\n\n';
  const problems = [];
  for (const [label, tail] of [
    ['ends in a table', ''],
    ['goes on after a table', 'The last words.'],
  ]) {
    const p = await openSwitchPage(browser);
    t.after(async () => {
      const { errors } = p;
      await p.page.close();
      assert.deepEqual(errors, []);
    });
    await p.act(() => {
      window.rig.core.seed('A', 30, { tools: 1 });
      window.rig.ws.open(window.rig.ws.session('A'));
    });
    await p.act(
      (table, tail) => {
        const { core } = window.rig;
        core.prompt('A');
        core.tool('A', 'A-x31.0', { name: 'grep' });
        core.holdReads();
        core.stream('A', 'Zanzibar opens the reply with a first paragraph of words long enough to wrap in the pane. ');
        core.stream('A', `${'More words of the reply follow it. '.repeat(4)}\n\n${table}${tail}`);
      },
      TABLE,
      tail
    );
    await p.run(
      (last) =>
        new Promise((done, fail) => {
          const until = performance.now() + 8000;
          const look = () => {
            if (window.rig.rowText('pane-1', 'A:A-r31')?.includes(last)) done();
            else if (performance.now() > until) fail(new Error('the reply never showed its last words'));
            else setTimeout(look, 50);
          };
          look();
        }),
      tail || 'so an even grid would wrap it'
    );
    await p.act(() => {});
    const rest = await p.run(lineProbe, 'Zanzibar');
    assert.equal(rest.following, true, `${label}: the pane follows the running turn`);
    const frames = await settleFrames(p, { answerAt: 6 });
    const moved = frames.filter((frame) => frame.line !== rest.line);
    t.diagnostic(`${label}: ${JSON.stringify({ rest: rest.line, moved })}`);
    if (moved.length) problems.push(`${label}: the line moved to ${moved.map((frame) => frame.line)}`);
  }
  assert.deepEqual(problems, []);
});

/** Where the line of "Zanzibar" stands in each painted frame of a followed reply ending in a table, whose turn ends
 *  `after` frames after its row stands on a floor with the table's last row (the one holding `marker`) drawn; 0: in that
 *  very frame, before it is laid out. `last`: the last row, streamed once the reply, begun with `first`, stands on a
 *  floor. Virtual time: the words of the last row still fade in as the turn ends (`fading`). */
function tableEndFrames(p, { first, last = '', marker, after }) {
  return p.run(
    (probe, first, last, marker, after) =>
      new Promise((done, fail) => {
        const { core } = window.rig;
        const line = new Function(`return (${probe})('Zanzibar').line`);
        const out = [];
        let frame = 0;
        let row = null;
        let asked = !last;
        let flooredAt = 0;
        let drawnAt = 0;
        let drawnFrame = 0;
        let endedAt = 0;
        let fading = false;
        const end = () => {
          endedAt = out.length;
          core.reply('A');
          core.end('A');
        };
        const changes = new MutationObserver(() => {
          if (row.style.minHeight) flooredAt ||= out.length;
          if (!asked || drawnAt || !row.textContent.includes(marker) || !row.style.minHeight) return;
          drawnAt = out.length;
          drawnFrame = frame;
          if (after === 0) end();
        });
        const marking = document.createElement('div');
        marking.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
        document.body.append(marking);
        const layout = new ResizeObserver(() => {
          if (frame === 0) return;
          if (endedAt === out.length) fading = Boolean(row?.querySelector('.message.streaming'));
          out.push(line());
        });
        layout.observe(marking);
        core.prompt('A');
        core.tool('A', 'A-x31.0', { name: 'grep' });
        core.stream('A', first);
        const tick = () => {
          frame += 1;
          if (!row) {
            row = document.querySelector('.transcript[data-session-key="A"] [data-timeline-key="A:A-r31"]');
            if (row)
              changes.observe(row, { attributes: true, attributeFilter: ['style'], childList: true, subtree: true });
          }
          if (!asked && flooredAt) {
            asked = true;
            core.stream('A', last);
          }
          if (after > 0 && drawnAt && !endedAt && frame === drawnFrame + after) end();
          marking.style.width = `${(frame % 2) + 1}px`;
          if (endedAt && out.length > endedAt + 60) {
            layout.disconnect();
            changes.disconnect();
            done({ endedAt, drawnAt, flooredAt, fading, lines: out });
          } else if (frame > 600) fail(new Error(`asked: ${asked}, drawn: ${drawnAt}, ended: ${endedAt}`));
          else requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
      }),
    lineProbe.toString(),
    first,
    last,
    marker,
    after
  );
}

test("a turn that ends while its table's last words fade in: the status line takes the band's room in one step, whatever floor the reply stands on", async (t) => {
  const held = await launchSwitchBrowser({ virtualTime: true });
  t.after(() => held.close());
  const head = 'Zanzibar.\n\n| name | value |\n| --- | --- |\n';
  const cell = 'medium words here in the cell that wrap when the column is narrow';
  // The last row widens the second column: every row over it takes a line less, and the table ends shorter than it stood.
  const wide = `${head}| ${'a long first cell of many words '.repeat(4)} | ${cell} |\n${`| k | ${cell} |\n`.repeat(16)}`;
  const widest = `| k | widest ${'and a very long cell of words '.repeat(9)} |\n`;
  const problems = [];
  for (const { label, shrinks = false, ...order } of [
    { label: 'the frame that first sets a floor', first: `${head}| beta | 2 |\n`, marker: 'beta', after: 0 },
    { label: 'a table getting shorter', first: wide, last: widest, marker: 'widest', after: 0, shrinks: true },
    { label: 'a table that got shorter', first: wide, last: widest, marker: 'widest', after: 3, shrinks: true },
  ]) {
    const p = await openSwitchPage(held, { virtualTime: true });
    await p.act(() => {
      window.rig.core.seed('A', 30, { tools: 1 });
      window.rig.ws.open(window.rig.ws.session('A'));
    });
    const { endedAt, drawnAt, flooredAt, fading, lines } = await tableEndFrames(p, order);
    assert.ok(fading, `${label}: the last words still faded in`);
    if (!shrinks) assert.equal(flooredAt, drawnAt, `${label}: the reply stood on no floor before`);
    const [before, at, ...rest] = lines.slice(endedAt - 1);
    t.diagnostic(`${label}: ${JSON.stringify([before, at, ...rest])}`);
    if (Math.abs(at - before) > 1) problems.push(`${label}: the line jumped from ${before} to ${at}`);
    // What a shorter table gives up is let go of in eased steps, down only.
    const moved = rest.filter((line, index) => (shrinks ? line < (rest[index - 1] ?? at) : line !== at));
    if (moved.length) problems.push(`${label}: from ${at} the line moved to ${moved}`);
    assert.deepEqual(p.errors, []);
    await p.close();
  }
  assert.deepEqual(problems, []);
});

test("a long reply's text waiting for its parse off the page is drawn as tall as the parse: the followed view holds when it lands", async (t) => {
  const p = await openSwitchPage(browser);
  t.after(async () => {
    const { errors } = p;
    await p.page.close();
    assert.deepEqual(errors, []);
  });
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => {
    const { core } = window.rig;
    core.prompt('A');
    core.tool('A', 'A-x31.0', { name: 'grep' });
    core.holdParses();
    // Past what a commit parses itself (markdown-worker-client.ts): its blocks wait for the worker.
    core.stream('A', `Zanzibar opens a long reply. ${'More words of the reply follow it. '.repeat(130)}\n\n`);
    core.stream('A', 'The last words.');
  });
  await p.run(
    () =>
      new Promise((done, fail) => {
        const until = performance.now() + 8000;
        const look = () => {
          if (window.rig.rowText('pane-1', 'A:A-r31')?.includes('The last words.')) done();
          else if (performance.now() > until) fail(new Error('the reply never showed its last words'));
          else setTimeout(look, 50);
        };
        look();
      })
  );
  await p.act(() => {});
  const replyHeight = () =>
    p.run(() =>
      Math.round(
        document
          .querySelector('.persistent-pane-surface:not([data-retained]) [data-timeline-key="A:A-r31"]')
          .getBoundingClientRect().height
      )
    );
  assert.ok((await p.run(() => window.rig.core.heldParses())) > 0, 'a block waits for its parse');
  const waiting = await replyHeight();
  await p.act(() => window.rig.core.releaseParses());
  const parsed = await replyHeight();
  // The followed reply let go of whatever its waiting text held for it: no floor stands above its content, and nothing
  // eases. Read by its own signals, frame by frame.
  await p.run(
    () =>
      new Promise((done) => {
        const look = () => {
          const row = document.querySelector(
            '.persistent-pane-surface:not([data-retained]) [data-timeline-key="A:A-r31"]'
          );
          const floor = Number.parseFloat(row.style.minHeight) || 0;
          const content = row.firstElementChild.getBoundingClientRect().height;
          if (floor <= Math.ceil(content) && !row.style.height && !row.querySelector('[data-disclosure-animating]'))
            done();
          else requestAnimationFrame(look);
        };
        look();
      })
  );
  await p.act(() => {});
  const rest = await p.run(lineProbe, 'Zanzibar');
  assert.equal(rest.following, true, 'the pane follows the running turn');
  // The turn then ends: nothing it held for the waiting text lands then.
  const frames = await settleFrames(p, { answerAt: 0 });
  const moved = frames.filter((frame) => frame.line !== rest.line);
  t.diagnostic(`long reply: ${JSON.stringify({ waiting, parsed, rest: rest.line, moved })}`);
  assert.equal(waiting, parsed, 'the waiting text is drawn as tall as its parse');
  assert.deepEqual(moved, [], "the reply's lines held through the turn's end");
});

test("a followed turn's end cards: drawn at the end from its records, kept at their height when the read finds more, with visible inline controls and zero downward shift", async (t) => {
  const sealedOf = (paths) => ({
    root: 'C:/repo',
    files: paths.map((path) => ({ path, status: 'M', additions: 3, deletions: 1, state: 'applied' })),
  });
  const cases = [
    {
      label: 'a preview alone',
      writes: ['src/page.html'],
      read: ['src/page.html'],
      endChanges: true,
      end: 'previews 1',
      pill: null,
      update: null,
    },
    {
      label: 'a preview and file changes, the read listing a file more',
      writes: ['src/page.html', 'src/app.ts'],
      read: ['src/page.html', 'src/app.ts', { path: 'build/out.js', outsideTools: true }],
      endChanges: sealedOf(['src/page.html', 'src/app.ts']),
      end: 'previews 1 files 1',
      pill: null,
      update: 'Show 1 more file',
    },
    {
      label: 'the reader scrolled up before the read answers',
      writes: ['src/page.html', 'src/app.ts'],
      read: ['src/page.html', 'src/app.ts', { path: 'build/out.js', outsideTools: true }],
      endChanges: sealedOf(['src/page.html', 'src/app.ts']),
      scrollAt: 4,
      end: 'previews 1 files 1',
      pill: null,
      update: 'Show 1 more file',
    },
    {
      label: 'a turn whose files a command changed: stays zero-shift and surfaces a visible footer pill to reveal them',
      writes: [],
      read: [
        { path: 'build/out.js', outsideTools: true },
        { path: 'src/gen.ts', outsideTools: true },
      ],
      endChanges: undefined,
      end: '',
      pill: '2',
      update: null,
    },
  ];
  const problems = [];
  for (const { label, writes, read, endChanges, scrollAt = 0, end, pill, update } of cases) {
    const p = await openSwitchPage(browser);
    t.after(async () => {
      const { errors } = p;
      await p.page.close();
      assert.deepEqual(errors, []);
    });
    await p.act(() => {
      window.rig.core.seed('A', 30, { tools: 1 });
      window.rig.ws.open(window.rig.ws.session('A'));
    });
    // The turn writes a page its reply links (the turn's end previews it) and the core reads its changes late.
    await p.act(
      (writes, read) => {
        const { core } = window.rig;
        core.prompt('A');
        core.tool('A', 'A-x31.0', { name: 'grep' });
        for (const [k, path] of writes.entries())
          core.tool('A', `A-w31.${k}`, { name: 'write', input: { path, content: 'one\ntwo\n' } });
        core.changes('A-u31', read);
        core.holdReads();
        core.stream('A', 'Zanzibar: the page is written, open [the page](src/page.html) to see it in the panel. ');
        core.stream('A', 'The last words.');
      },
      writes,
      read
    );
    await p.run(
      () =>
        new Promise((done, fail) => {
          const until = performance.now() + 8000;
          const look = () => {
            if (window.rig.rowText('pane-1', 'A:A-r31')?.includes('The last words.')) done();
            else if (performance.now() > until) fail(new Error('the reply never showed its last words'));
            else setTimeout(look, 50);
          };
          look();
        })
    );
    await p.act(() => {});
    const rest = await p.run(lineProbe, 'Zanzibar');
    assert.equal(rest.following, true, `${label}: the pane follows the running turn`);
    assert.equal(rest.drawn, '', `${label}: no card while the turn runs`);
    const frames = await settleFrames(p, { answerAt: 8, scrollAt, endChanges });
    const arrived = frames.findIndex((frame) => frame.drawn !== '');
    // The reader's own wheel moves the reply down; nothing else does: what arrives below it moves it up.
    const steps = frames.filter(
      (frame, at) => frame.frame !== scrollAt && frame.line !== (at > 0 ? frames[at - 1].line : rest.line)
    );
    const down = steps.filter((step) => step.line > (frames[frames.indexOf(step) - 1]?.line ?? rest.line));
    t.diagnostic(`${label}: ${JSON.stringify({ rest: rest.line, arrived: arrived + 1, steps })}`);
    // Records that name files draw their cards with the end; the read answering later never changes card height in view.
    const at = arrived + 1;
    if (end === '' ? arrived !== -1 : at < 1 || at > 2) problems.push(`${label}: the cards were drawn at frame ${at}`);
    for (const [index, frame] of frames.entries()) {
      const before = frames[index - 1]?.heights ?? {};
      for (const [kind, height] of Object.entries(before)) {
        if (frame.heights[kind] !== height)
          problems.push(`${label}: the ${kind} card went from ${height}px to ${frame.heights[kind] ?? 'none'}`);
      }
    }
    const last = frames.at(-1).drawn.replace(/:\d+/g, '');
    if (last !== end) problems.push(`${label}: the turn ended with ${last || 'no card'}, not ${end}`);
    if (frames.at(-1).pill !== pill) problems.push(`${label}: footer pill was ${frames.at(-1).pill}, expected ${pill}`);
    if (frames.at(-1).update !== update)
      problems.push(`${label}: inline update control was ${frames.at(-1).update}, expected ${update}`);
    if (down.length) problems.push(`${label}: the reply moved down ${JSON.stringify(down.map((step) => step.line))}`);
    if (!scrollAt && !frames.every((frame) => frame.following)) problems.push(`${label}: follow was lost`);
    // Clicking the visible footer pill or inline update control reveals all shell-made files on demand.
    if (pill) {
      await p.act(() => document.querySelector('.turn-changes-footer-pill')?.click());
      const revealed = await p.run(lineProbe, 'Zanzibar');
      if (revealed.cards !== 1 || revealed.pill !== null) {
        problems.push(`${label}: clicking footer pill did not reveal the changes card (${JSON.stringify(revealed)})`);
      }
    } else if (update) {
      await p.act(() => document.querySelector('.turn-changes-update')?.click());
      const revealed = await p.run(lineProbe, 'Zanzibar');
      if (!revealed.drawn.includes('files 2') || revealed.update !== null) {
        problems.push(
          `${label}: clicking inline update control did not reveal extra files (${JSON.stringify(revealed)})`
        );
      }
    }
  }
  assert.deepEqual(problems, []);
});

test('a followed turn carrying turnEnd.changes with shell-made files draws complete on frame 1 with zero height change and core undoability', async (t) => {
  const cases = [
    {
      label: 'shell-only sealed turn (view-only, not undoable)',
      writes: [],
      read: [
        { path: 'build/out.js', status: 'A', outsideTools: true },
        { path: 'src/gen.ts', status: 'M', outsideTools: true },
      ],
      reply: 'Zanzibar: ran the code generator. The last words.',
      end: 'files 2',
      wantUndoDisabled: true,
      wantFileUndoDisabled: [true, true],
    },
    {
      label: 'mixed preview + file edit + shell-made file (shell-made does not block turn Undo)',
      writes: ['src/page.html', 'src/app.ts'],
      read: [{ path: 'build/out.js', status: 'A', outsideTools: true }, 'src/app.ts', 'src/page.html'],
      reply: 'Zanzibar: updated [the page](src/page.html) and ran codegen. The last words.',
      end: 'previews 1 files 2',
      wantUndoDisabled: false,
      wantFileUndoDisabled: [true, false],
    },
    {
      label: 'mixed sealed turn with reader scrolled up before read answers',
      writes: ['src/page.html', 'src/app.ts'],
      read: [{ path: 'build/out.js', status: 'A', outsideTools: true }, 'src/app.ts', 'src/page.html'],
      reply: 'Zanzibar: updated [the page](src/page.html) and ran codegen. The last words.',
      scrollAt: 4,
      end: 'previews 1 files 2',
      wantUndoDisabled: false,
      wantFileUndoDisabled: [true, false],
    },
  ];
  const problems = [];
  for (const { label, writes, read, reply, scrollAt = 0, end, wantUndoDisabled, wantFileUndoDisabled } of cases) {
    const p = await openSwitchPage(browser);
    t.after(async () => {
      const { errors } = p;
      await p.page.close();
      assert.deepEqual(errors, []);
    });
    await p.act(() => {
      window.rig.core.seed('A', 30, { tools: 1 });
      window.rig.ws.open(window.rig.ws.session('A'));
    });
    await p.act(
      (writes, read, reply) => {
        const { core } = window.rig;
        core.prompt('A');
        core.tool('A', 'A-s31', { name: 'shell', input: { command: 'npm run gen' } });
        for (const [k, path] of writes.entries())
          core.tool('A', `A-w31.${k}`, { name: 'write', input: { path, content: 'one\ntwo\n' } });
        core.changes('A-u31', read);
        core.holdReads();
        core.stream('A', reply);
      },
      writes,
      read,
      reply
    );
    await p.run(
      () =>
        new Promise((done, fail) => {
          const until = performance.now() + 8000;
          const look = () => {
            if (window.rig.rowText('pane-1', 'A:A-r31')?.includes('The last words.')) done();
            else if (performance.now() > until) fail(new Error('the reply never showed its last words'));
            else setTimeout(look, 50);
          };
          look();
        })
    );
    await p.act(() => {});
    const rest = await p.run(lineProbe, 'Zanzibar');
    assert.equal(rest.following, true, `${label}: pane follows running turn`);
    const frames = await settleFrames(p, { answerAt: 8, scrollAt, endChanges: true });
    const arrived = frames.findIndex((frame) => frame.drawn !== '');
    if (arrived < 0 || arrived > 1) problems.push(`${label}: drawn at frame ${arrived + 1}, expected frame 1-2`);
    for (const [index, frame] of frames.entries()) {
      const before = frames[index - 1]?.heights ?? {};
      for (const [kind, height] of Object.entries(before)) {
        if (frame.heights[kind] !== height)
          problems.push(`${label}: ${kind} changed height ${height}px -> ${frame.heights[kind] ?? 'none'}`);
      }
      if (frame.pill !== null) problems.push(`${label}: unexpected footer pill at frame ${index + 1}`);
      if (frame.update !== null) problems.push(`${label}: unexpected update button at frame ${index + 1}`);
    }
    const last = frames.at(-1).drawn.replace(/:\d+/g, '');
    if (last !== end) problems.push(`${label}: ended with "${last}", expected "${end}"`);
    const steps = frames.filter(
      (frame, at) => frame.frame !== scrollAt && frame.line !== (at > 0 ? frames[at - 1].line : rest.line)
    );
    const down = steps.filter((step) => step.line > (frames[frames.indexOf(step) - 1]?.line ?? rest.line));
    if (down.length) problems.push(`${label}: reply moved down ${JSON.stringify(down.map((step) => step.line))}`);
    if (!scrollAt && !frames.every((frame) => frame.following)) problems.push(`${label}: follow was lost`);
    const buttons = await p.run(() => {
      const card = document.querySelector(
        '.persistent-pane-surface:not([data-retained]):not([data-preparing]) .turn-changes-card'
      );
      return {
        undoDisabled: card?.querySelector('.turn-changes-action')?.disabled ?? null,
        fileUndoDisabled: [...(card?.querySelectorAll('.turn-changes-file .turn-review-revert') ?? [])].map(
          (btn) => btn.disabled
        ),
      };
    });
    if (buttons.undoDisabled !== wantUndoDisabled)
      problems.push(`${label}: turn Undo disabled=${buttons.undoDisabled}, expected ${wantUndoDisabled}`);
    if (JSON.stringify(buttons.fileUndoDisabled) !== JSON.stringify(wantFileUndoDisabled))
      problems.push(
        `${label}: per-file Undo disabled=${JSON.stringify(buttons.fileUndoDisabled)}, expected ${JSON.stringify(wantFileUndoDisabled)}`
      );
  }
  assert.deepEqual(problems, []);
});

/** What a dock change did to the transcript, and what it should not have done. */
function judgeDockChange(t, label, frames, rest, problems, upwardScrolls = []) {
  const metrics = {
    viewportHeights: [...new Set(frames.map((frame) => frame.client))],
    tailDrift: tailDrift(frames, rest.tail),
    upwardScrolls,
    following: frames.every((frame) => frame.following),
  };
  t.diagnostic(`${label}: ${JSON.stringify(metrics)}`);
  if (metrics.viewportHeights.join() !== String(rest.client)) problems.push(`${label}: the viewport changed height`);
  if (metrics.tailDrift > 0.5) problems.push(`${label}: the tail left the dock by ${metrics.tailDrift}px`);
  if (!metrics.following) problems.push(`${label}: follow was lost`);
}

test("the island and the composer changing height never resize the transcript's viewport, and the tail rides on the dock", async (t) => {
  const { p, rest } = await streamingPane(t);
  const problems = [];
  const cases = [
    ['an approval opens in the island', (rig) => rig.core.ask('A', 'approval')],
    ['the approval closes', (rig) => rig.core.answer('A')],
  ];
  for (const [label, act] of cases) {
    await p.run(() => window.__jitter.reset());
    const frames = await p.run(
      (source) => window.__jitter.paint(30, (rig) => new Function('rig', `return (${source})(rig)`)(rig)),
      act.toString()
    );
    judgeDockChange(t, label, frames, rest, problems);
  }
  // The composer grows a line at a time and shrinks back as the text goes, a reply streaming meanwhile.
  await p.page.focus('form.composer textarea');
  for (const [label, keys] of [
    ['the composer grows', ['a', 'Shift+Enter', 'b', 'Shift+Enter', 'c', 'Shift+Enter', 'd']],
    ['the composer shrinks', ['Backspace', 'Backspace', 'Backspace', 'Backspace', 'Backspace', 'Backspace']],
  ]) {
    await p.run(() => window.__jitter.reset());
    const painted = p.run(() => window.__jitter.paint(40));
    for (const key of keys) {
      const [modifier, name] = key.includes('+') ? key.split('+') : [null, key];
      if (modifier) await p.page.keyboard.down(modifier);
      await p.page.keyboard.press(name);
      if (modifier) await p.page.keyboard.up(modifier);
      await p.run(() => window.rig.core.stream('A', 'and a few more words '));
    }
    const frames = await painted;
    const { scrolls } = await p.run(() => window.__jitter.log);
    judgeDockChange(
      t,
      label,
      frames,
      rest,
      problems,
      scrolls.filter((delta) => delta < 0)
    );
  }
  assert.deepEqual(problems, []);
});

test('IME composition that keeps the line count at a fractional chat scale moves neither the composer field nor the tail', async (t) => {
  const { p } = await streamingPane(t);
  // Large chat text (chat-text-size-preference.ts): one line keeps the field's 42px floor, two lay out at 69.6px.
  await p.run(() => document.documentElement.style.setProperty('--mx-chat-scale', '1.15'));
  await p.page.focus('form.composer textarea');
  await p.page.keyboard.type('a');
  await p.page.keyboard.down('Shift');
  await p.page.keyboard.press('Enter');
  await p.page.keyboard.up('Shift');
  await p.page.keyboard.type('b');
  await p.run(() => window.__jitter.paint(40));
  const rest = await p.run(() => window.__jitter.sample());
  const natural = await p.run(() => {
    const field = (
      document.querySelector('.persistent-pane-surface:not([data-retained]):not([data-preparing])') ?? document
    ).querySelector('form.composer .composer-text-field');
    window.__fieldHeights = [];
    new ResizeObserver(([entry]) => window.__fieldHeights.push(entry.borderBoxSize[0].blockSize)).observe(field);
    return field.querySelector('textarea').getBoundingClientRect().height;
  });
  t.diagnostic(`textarea ${natural}px, dock top ${rest.dock}px, tail ${rest.tail}px`);
  assert.notEqual(natural % 1, 0, `the textarea's own height is fractional: ${natural}`);
  // The rows above lay out at fractional heights at this scale, so the tail's own rest is not a whole 24px: the dock's
  // top is what the composer owns.
  assert.equal(rest.dock % 1, 0, `the dock top rests on a whole pixel: ${rest.dock}`);
  const cdp = await p.page.createCDPSession();
  await p.run(() => window.__jitter.reset());
  const painted = p.run(() => window.__jitter.paint(60));
  for (const text of ['ㅎ', '하', '한', '한ㄱ', '한글']) {
    await cdp.send('Input.imeSetComposition', { text, selectionStart: text.length, selectionEnd: text.length });
    await p.run(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  }
  await cdp.send('Input.insertText', { text: '한글' });
  await cdp.detach();
  const frames = await painted;
  const heights = await p.run(() => window.__fieldHeights);
  t.diagnostic(`field heights ${JSON.stringify([...new Set(heights)])}`);
  assert.match(await p.run(() => document.activeElement.value), /^a\n.*한글/);
  assert.equal(new Set(heights).size, 1, `the field kept one height: ${JSON.stringify(heights)}`);
  assert.equal(heights[0] % 1, 0, 'on a whole pixel');
  const problems = [];
  judgeDockChange(t, 'IME composition', frames, rest, problems);
  const docks = [...new Set(frames.map((frame) => frame.dock))];
  const tails = [...new Set(frames.map((frame) => frame.tail).filter((tail) => tail !== null))];
  t.diagnostic(`dock tops ${JSON.stringify(docks)}, tails ${JSON.stringify(tails)}`);
  if (docks.join() !== String(rest.dock)) problems.push(`the dock top moved: ${docks.join()}`);
  if (tails.join() !== String(rest.tail)) problems.push(`the tail moved: ${tails.join()}`);
  assert.deepEqual(problems, []);
});

/** How the painted dock top moved across `frames` from `start`: in one direction only, through how many positions
 *  short of where it ended, and how far. */
function dockMotion(frames, start) {
  const tops = [start, ...frames.map((frame) => frame.dock)];
  const end = tops.at(-1);
  const steps = tops.slice(1).map((top, at) => top - tops[at]);
  return {
    distance: Math.round(end - start),
    oneWay: !(steps.some((step) => step > 0.5) && steps.some((step) => step < -0.5)),
    between: new Set(tops.filter((top) => Math.min(start, end) + 1 < top && top < Math.max(start, end) - 1)).size,
  };
}

/** Painted frames, `source` acted in the first, until the island's slot reaches `until` (its presence, its motion
 *  ended); a slot that never gets there fails the step instead of hanging. Both go to the page as source and read
 *  what they are given alone. */
async function paintUntil(p, label, until, source) {
  const { frames, reached } = await p.run(
    (until, source) => {
      const slot = () =>
        (
          document.querySelector('.persistent-pane-surface:not([data-retained]):not([data-preparing])') ?? document
        ).querySelector('.composer-island-slot');
      const done = () => new Function('slot', `return (${until})(slot)`)(slot());
      const act = (rig) => (source ? new Function('rig', `return (${source})(rig)`)(rig) : null);
      return window.__jitter.paintUntil(done, act);
    },
    until.toString(),
    source?.toString()
  );
  assert.ok(reached, `${label}: the slot never got there`);
  return frames;
}

/** A slot closed and still: no motion running or held at its start. */
const closed = (slot) => slot.dataset.presence === 'closed' && slot.getAnimations().length === 0;

test('the session panel taking the island’s place and giving it back lands the slot at once, and the tail only rides on the dock', async (t) => {
  const { p } = await streamingPane(t);
  const problems = [];
  const pill = (slot) =>
    slot.dataset.presence === 'open' &&
    Boolean(slot.querySelector('.composer-island-seg')) &&
    slot.getAnimations().length === 0;
  await paintUntil(p, 'a shell runs', pill, (rig) => rig.core.shells('A', 1));
  const rest = await p.run(() => window.__jitter.sample());
  const steps = [
    ['the panel opens', closed, (rig) => rig.panel('A')],
    ['the panel closes', pill, (rig) => rig.panel('')],
  ];
  for (const [label, until, source] of steps) {
    const start = await p.run(() => window.__jitter.sample());
    const frames = await paintUntil(p, label, until, source);
    const motion = dockMotion(frames, start.dock);
    t.diagnostic(`${label}: ${JSON.stringify({ ...motion, frames: frames.length })}`);
    judgeDockChange(t, label, frames, rest, problems);
    if (Math.abs(motion.distance) < 8) problems.push(`${label}: the dock did not change height`);
    const late = frames.findIndex((frame) => Math.abs(frame.dock - frames.at(-1).dock) <= 0.5);
    if (late !== 0)
      problems.push(`${label}: the dock reached its height ${late} frames late, through ${motion.between}`);
  }
  assert.deepEqual(problems, []);
});

test('answering an approval by its own button never moves the dock in a step, whatever the dock carries after it', async (t) => {
  const problems = [];
  // Sent to the page as source.
  const pill = (slot) =>
    slot.dataset.presence === 'open' &&
    Boolean(slot.querySelector('.composer-island-seg')) &&
    slot.getAnimations().length === 0;
  const carded = (slot) =>
    slot.dataset.presence === 'open' &&
    Boolean(slot.querySelector('.composer-island-approval')) &&
    slot.getAnimations().length === 0;
  const entering = (slot) =>
    Boolean(slot.querySelector('.composer-island-approval')) &&
    slot.getAnimations().some((motion) => motion.playState === 'running' && motion.currentTime > 40);
  const noticed = (slot) =>
    !slot.querySelector('.composer-island-approval') &&
    Boolean(slot.querySelector('.composer-island-flash')) &&
    slot.getAnimations().length === 0;
  const allow = () => {
    window.__before = window.__jitter.sample();
    const buttons = document.querySelectorAll(
      '.persistent-pane-surface:not([data-retained]):not([data-preparing]) .composer-island-approval button'
    );
    [...buttons].find((button) => /just once/i.test(button.textContent)).click();
  };
  const draft = Array.from({ length: 30 }, (_, at) => `draft line ${at + 1}`).join('\n');
  const cases = [
    { label: 'a running job stays', job: true },
    { label: 'its result notice alone stays' },
    { label: 'a draft taller than a short card comes back', draft, short: true },
    { label: 'answered during its entrance', job: true, early: true },
  ];
  for (const { label, job, draft: text, short, early } of cases) {
    const { p, rest } = await streamingPane(t);
    // A card of its buttons alone, shorter than the composer's five lines.
    if (short)
      await p.page.addStyleTag({
        content:
          '.composer-island-approval .approval-prompt > :not(.composer-island-panel-foot) { display: none !important; }',
      });
    if (job) await paintUntil(p, `${label}: a shell runs`, pill, (rig) => rig.core.shells('A', 1));
    if (text) {
      await p.run((text) => {
        const field = document.querySelector(
          '.persistent-pane-surface:not([data-retained]):not([data-preparing]) form.composer textarea'
        );
        field.focus();
        document.execCommand('insertText', false, text);
      }, text);
    }
    await paintUntil(p, `${label}: the card`, early ? entering : carded, (rig) => rig.core.ask('A', 'approval'));
    const frames = await paintUntil(p, `${label}: answered`, noticed, allow);
    const before = await p.run(() => window.__before);
    const all = [before, ...frames];
    // A change of what the dock carries lands where the dock is painted: the dock goes on only at the pace it had, or
    // a motion's first few pixels.
    for (let at = 1; at < all.length; at += 1) {
      if (all[at].carried === all[at - 1].carried) continue;
      const pace = at > 1 ? Math.abs(all[at - 1].dock - all[at - 2].dock) : 0;
      const step = Math.abs(all[at].dock - all[at - 1].dock);
      if (step > pace + 4)
        problems.push(`${label}: the dock stepped ${Math.round(step)}px as it came to carry ${all[at].carried}`);
    }
    const motion = dockMotion(frames, before.dock);
    t.diagnostic(`${label}: ${JSON.stringify({ ...motion, from: before.carried, to: frames.at(-1).carried })}`);
    judgeDockChange(t, label, frames, rest, problems);
    if (Math.abs(motion.distance) >= 8 && motion.between < 1)
      problems.push(`${label}: the dock moved ${motion.distance}px through ${motion.between} positions`);
    if (text && motion.distance >= 0) problems.push(`${label}: the draft came back no taller than the card`);
  }
  assert.deepEqual(problems, []);
});

test('an approval card taking the composer’s place, answered, and its slot closing move the dock once and continuously, and the tail only rides on it', async (t) => {
  const { p, rest } = await streamingPane(t);
  const problems = [];
  // The island's collapse grace runs on a clock the test holds: a timer of its length waits until released.
  await p.run((grace) => {
    const set = window.setTimeout.bind(window);
    const clear = window.clearTimeout.bind(window);
    const held = new Map();
    let next = -1;
    window.__grace = {
      hold: false,
      release() {
        const due = [...held.values()];
        held.clear();
        for (const fire of due) fire();
      },
    };
    window.setTimeout = (fire, ms, ...args) => {
      if (!window.__grace.hold || ms !== grace) return set(fire, ms, ...args);
      held.set(next, () => fire(...args));
      return next--;
    };
    window.clearTimeout = (id) => {
      if (!held.delete(id)) clear(id);
    };
  }, ISLAND_COLLAPSE_GRACE_MS);
  const paint = (label, until, source) => paintUntil(p, label, until, source);
  const carded = (slot) =>
    slot.dataset.presence === 'open' &&
    Boolean(slot.querySelector('.approval-prompt, .approval-card')) &&
    slot.getAnimations().length === 0;
  const graced = (slot) => slot.dataset.presence === 'grace';
  const judge = (label, frames, start, { moves }) => {
    const motion = dockMotion(frames, start);
    t.diagnostic(`${label}: ${JSON.stringify(motion)}`);
    judgeDockChange(t, label, frames, rest, problems);
    if (!motion.oneWay) problems.push(`${label}: the dock moved one way and back`);
    if (moves && Math.abs(motion.distance) < 8) problems.push(`${label}: the dock did not change height`);
    if (moves && motion.between < 1) problems.push(`${label}: the dock jumped ${motion.distance}px in one step`);
    if (!moves && Math.abs(motion.distance) > 0.5) problems.push(`${label}: the dock moved ${motion.distance}px`);
    return frames.at(-1).dock;
  };
  const ask = (rig) => rig.core.ask('A', 'approval');
  const answer = (rig) => rig.core.answer('A');
  const release = () => window.__grace.release();
  // The card arrives in the composer's place: the dock grows to the card.
  let dock = judge('the card arrives', await paint('the card', carded, ask), rest.dock, { moves: true });
  const asked = await p.run(() => window.__jitter.sample());
  // Answered, the next card arrives within the grace (a Browser Use run, action after action): the dock keeps its height.
  await p.run(() => {
    window.__grace.hold = true;
  });
  const between = [...(await paint('answered', graced, answer)), ...(await paint('the next card', carded, ask))];
  dock = judge('answered, then the next card', between, dock, { moves: false });
  // Answered for good: the composer comes back and the slot closes once its grace is over, the dock changing once.
  const closing = [...(await paint('answered', graced, answer)), ...(await paint('closed', closed, release))];
  await p.run(() => {
    window.__grace.hold = false;
    window.__grace.release();
  });
  dock = judge('answered, and the slot closes', closing, dock, { moves: true });
  if (Math.abs(dock - rest.dock) > 0.5) problems.push(`the dock came back at ${dock}, not ${rest.dock}`);
  if (Math.abs(asked.dock - rest.dock) < 8) problems.push('the card took no more room than the composer');
  assert.deepEqual(problems, []);
});

test('rows that arrive while the turn runs are written at their size: the spacer is not corrected after them', async (t) => {
  const { p } = await streamingPane(t);
  let corrections = 0;
  const sizes = [];
  for (let k = 0; k < 6; k += 1) {
    await p.run(() => window.__jitter.reset());
    await p.run(
      (k) => window.__jitter.paint(8, (rig) => rig.core.tool('A', `A-live${k}`, { done: false, name: 'grep' })),
      k
    );
    const { spacer } = await p.run(() => window.__jitter.log);
    // One height for the row's arrival; any other is the list correcting what it first wrote.
    corrections += Math.max(0, new Set(spacer).size - 1);
    sizes.push(spacer);
  }
  t.diagnostic(`new live rows: ${JSON.stringify({ corrections, spacerWrites: sizes })}`);
  assert.equal(corrections, 0, 'a new row was first written at a size it does not have');
});

test('follow lets go when the reader scrolls away or a selection collapses above the end: not for a one-pixel wheel tick, a click, or a press on the padding', async (t) => {
  const { p } = await streamingPane(t);
  const problems = [];
  let streamed = 0;
  const streamOn = (repeat = 4) => {
    streamed += 1;
    return p.run(
      (repeat, mark) =>
        window.__jitter.paint(20, (rig) =>
          rig.core.stream('A', `${'more words of the streaming reply '.repeat(repeat)}mark${mark}\n\n`)
        ),
      repeat,
      streamed
    );
  };
  // Each case starts at the followed end.
  const rearm = async () => {
    await p.run(() => document.querySelector('.persistent-pane-surface:not([data-retained]) .jump-to-latest')?.click());
    await streamOn(1);
  };
  // A point on a reply's words, read once all that streamed shows: a paced reveal still writing moves the followed text
  // up under a point read earlier.
  const wordPoint = async () => {
    await p.page.waitForFunction(
      (mark) => window.rig.rowText('pane-1', 'A:A-r31')?.includes(mark),
      { polling: 'raf', timeout: 10_000 },
      `mark${streamed}`
    );
    await p.act(() => {});
    return p.run(() => {
      const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
      const box = view.getBoundingClientRect();
      const rows = [...view.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"] .markdown p')];
      const shown = rows.filter((node) => {
        const rect = node.getBoundingClientRect();
        return rect.top > box.top + 60 && rect.bottom < box.top + box.height / 2;
      });
      const range = document.createRange();
      range.selectNodeContents(shown.at(-1).firstChild);
      const line = range.getClientRects()[0];
      return { x: line.left + 30, y: line.top + line.height / 2 };
    });
  };
  // A one-pixel tick toward older rows at the end.
  await p.run(() => {
    const log = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    log.dispatchEvent(new WheelEvent('wheel', { deltaY: -1, bubbles: true, cancelable: true }));
    log.scrollTop -= 1;
  });
  const tick = (await streamOn()).at(-1);
  t.diagnostic(`one-pixel wheel tick: ${JSON.stringify(tick)}`);
  if (!tick.following || Math.abs(tick.end) > 1) problems.push('a one-pixel tick let go of the end');
  await rearm();

  // A click on a reply's words, its pointer trembling a pixel.
  const word = await wordPoint();
  await p.page.mouse.move(word.x, word.y);
  await p.page.mouse.down();
  await p.page.mouse.move(word.x + 1, word.y);
  const clicked = await streamOn();
  await p.page.mouse.up();
  const click = {
    following: clicked.every((frame) => frame.following),
    jump: clicked.some((frame) => frame.jump),
    end: clicked.at(-1).end,
  };
  t.diagnostic(`a trembling click: ${JSON.stringify(click)}`);
  if (!click.following || click.jump || Math.abs(click.end) > 1) problems.push('a click held the end');
  await p.run(() => document.getSelection().removeAllRanges());
  await rearm();

  // A drag that selects words: the end is not written under them, and follow says so as the jump control does.
  const dragFrom = await wordPoint();
  await p.page.mouse.move(dragFrom.x, dragFrom.y);
  await p.page.mouse.down();
  await p.page.mouse.move(dragFrom.x + 120, dragFrom.y, { steps: 6 });
  await p.page.mouse.up();
  const held = await streamOn();
  const outOfStep = held.filter((frame) => frame.following && frame.jump).length;
  t.diagnostic(`a selection held: ${JSON.stringify({ outOfStep, last: held.at(-1) })}`);
  if (outOfStep > 0) problems.push(`follow and the jump control disagree in ${outOfStep} frames of a held selection`);
  if (held.at(-1).following || !(held.at(-1).end > 1)) problems.push('a held selection kept the end');
  await p.run(() => document.getSelection().removeAllRanges());
  // The collapse leaves the view where it is, follow off; the reader comes back by the jump control.
  const released = await streamOn(2);
  t.diagnostic(`a selection collapsed: ${JSON.stringify(released.at(-1))}`);
  if (released.some((frame) => frame.top !== held.at(-1).top)) problems.push('the collapsed selection moved the view');
  if (released.some((frame) => frame.following)) problems.push('the collapsed selection gave the end back');
  if (!released.at(-1).jump) problems.push('no jump control after the collapsed selection');
  await rearm();

  // A press on the transcript's own padding (the room it gives a session rail beside it) held while the approval
  // closes and the end moves under it.
  await p.run(() => window.__jitter.paint(30, (rig) => rig.core.ask('A', 'approval')));
  const pad = await p.run(() => {
    const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    view.style.paddingLeft = '60px';
    const box = view.getBoundingClientRect();
    return {
      x: box.left + 20,
      y: box.top + 80,
      onRoot: document.elementFromPoint(box.left + 20, box.top + 80) === view,
    };
  });
  assert.ok(pad.onRoot, 'the press lands on the transcript itself');
  await streamOn(1);
  await p.page.mouse.move(pad.x, pad.y);
  await p.page.mouse.down();
  const pressed = await p.run(() => window.__jitter.paint(30, (rig) => rig.core.answer('A')));
  await p.page.mouse.up();
  t.diagnostic(`a press on the padding: ${JSON.stringify(pressed.at(-1))}`);
  if (!pressed.every((frame) => frame.following)) problems.push('a press on the padding let a clamp release follow');
  await rearm();

  // The reader's own wheel up does let go.
  await p.run(() => {
    const log = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    log.dispatchEvent(new WheelEvent('wheel', { deltaY: -240, bubbles: true, cancelable: true }));
    log.scrollTop -= 240;
  });
  const away = (await streamOn()).at(-1);
  t.diagnostic(`a wheel up: ${JSON.stringify(away)}`);
  if (away.following || !(away.end > 100)) problems.push("the reader's wheel up did not let go of the end");
  assert.deepEqual(problems, []);
});

// ───────────────────────────── a reader's place under the dock ─────────────────────────────

/** A fresh page whose errors fail the case. */
async function quietPane(t) {
  const p = await openSwitchPage(browser);
  t.after(async () => {
    const { errors } = p;
    await p.page.close();
    assert.deepEqual(errors, []);
  });
  return p;
}

/** Page script: the shown pane's transcript, the part of it the dock leaves shown, and where the row `key` (when
 *  mounted) stands in it (`offset`, below the thread's top padding). */
function placeProbe(key) {
  const view = document.querySelector(
    '.persistent-pane-surface:not([data-retained]):not([data-preparing]) .transcript'
  );
  const thread = view.querySelector('.thread');
  const pad = Number.parseFloat(getComputedStyle(thread).paddingTop) || 0;
  const box = view.getBoundingClientRect();
  const inset = Number.parseFloat(view.style.getPropertyValue('--transcript-dock-inset')) || 0;
  const dock = view.closest('.conversation').querySelector('.composer-region').getBoundingClientRect();
  const row = key ? view.querySelector(`.transcript-virtual-row[data-timeline-key="${key}"]`) : null;
  const rect = row?.getBoundingClientRect();
  return {
    top: view.scrollTop,
    client: view.clientHeight,
    inset,
    // The dock's top edge is where the shown part of the viewport ends.
    shown: Math.round(dock.top - box.top),
    row: rect ? { size: rect.height, offset: rect.top - box.top - pad } : null,
  };
}

test('a record opened in old history is centered in the part of the view the composer dock leaves shown', async (t) => {
  const p = await quietPane(t);
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.openAt('A', 'A-u12'));
  const at = await p.run(placeProbe, 'A:A-u12');
  t.diagnostic(`centered: ${JSON.stringify(at)}`);
  assert.ok(at.inset > 0, 'the dock covers the bottom of the viewport');
  assert.equal(at.client - at.inset, at.shown, 'the inset is what the dock covers');
  assert.ok(at.row, 'the record is on screen');
  assert.ok(
    Math.abs(at.row.offset - (at.shown - at.row.size) / 2) <= 1,
    `its row is mid-way down the shown part (${at.row.offset} for ${(at.shown - at.row.size) / 2})`
  );
});

test('a fast wheel up past the mounted rows shows older messages in the first paint, not a blank strip', async (t) => {
  const p = await quietPane(t);
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  const { top, gap } = await p.run(async () => {
    const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    const firstTop = () =>
      view.querySelector('.transcript-virtual-row:not([data-pinned-outside])').getBoundingClientRect().top -
      view.getBoundingClientRect().top;
    const deltaY = Math.floor(firstTop() - view.clientHeight / 2);
    const paint = new Promise((resolve) => {
      view.addEventListener('scroll', () => requestAnimationFrame(() => resolve(firstTop())), { once: true });
    });
    view.dispatchEvent(new WheelEvent('wheel', { deltaY, bubbles: true, cancelable: true }));
    view.scrollTop += deltaY;
    return { top: view.scrollTop, gap: await paint };
  });
  assert.ok(top > 0, 'there are still older messages above the reader');
  assert.ok(gap <= 1, `the first paint exposed ${gap}px of blank space above the messages`);
});

test('Space and Shift+Space on the focused transcript never page past what the dock covers', async (t) => {
  const p = await quietPane(t);
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.wheel('pane-1', -1500));
  const moves = [];
  for (const shift of [false, true]) {
    const before = await p.run(placeProbe, '');
    await p.run(() =>
      document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript').focus({ preventScroll: true })
    );
    if (shift) await p.page.keyboard.down('Shift');
    await p.page.keyboard.press('Space');
    if (shift) await p.page.keyboard.up('Shift');
    await p.act(() => {});
    const after = await p.run(placeProbe, '');
    const focused = await p.run(() => document.activeElement?.tagName.toLowerCase() ?? null);
    moves.push({ shift, moved: after.top - before.top, shown: before.shown, focused });
  }
  t.diagnostic(`space: ${JSON.stringify(moves)}`);
  for (const { shift, moved, shown } of moves) {
    assert.ok(
      Math.abs(moved) <= shown,
      `${shift ? 'Shift+Space' : 'Space'} moved ${moved}px past the ${shown}px shown`
    );
  }
});

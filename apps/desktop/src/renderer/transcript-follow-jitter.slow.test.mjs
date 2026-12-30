// The followed end of a running turn in the real pane (test-support/session-switch-*), painted frame by painted frame:
// the tail stays where it sits above the composer through the turn's end, the island and the composer changing height
// and new rows arriving; follow lets go only when the reader scrolls away or a selection collapses above the end.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

let browser;
test.before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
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
  const p = await openSwitchPage(browser, { virtualTime: true });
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

test("a streamed table is laid out as it settles: a followed reply that ends in one, or goes on after one, holds its lines through the turn's end", async (t) => {
  const TABLE =
    '| name | value |\n| --- | --- |\n| alpha | 1 |\n' +
    '| beta | a long cell that goes on well past half of the width of the column, so an even grid would wrap it |\n\n';
  const problems = [];
  for (const [label, tail] of [
    ['ends in a table', ''],
    ['goes on after a table', 'The last words.'],
  ]) {
    const p = await openSwitchPage(browser, { virtualTime: true });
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
    // The last line's glide has ended: until then the rows are drawn under their places.
    await p.run(async () => {
      const glides = () =>
        document
          .getAnimations()
          .some(({ effect }) => effect.target.matches('.transcript-virtual-row, .transcript-virtual-row-content'));
      while (glides()) await new Promise(requestAnimationFrame);
    });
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
    const from = Number((await p.run(() => window.__jitter.sample())).carried.split(',')[2]);
    // Every frame from before the first key until the composer stands at its new height after the last.
    const painted = p.run(() => {
      let still = 0;
      let last = '';
      window.typed = false;
      return window.__jitter.paintUntil(() => {
        const { carried } = window.__jitter.sample();
        still = window.typed && carried === last ? still + 1 : 0;
        last = carried;
        return still >= 20;
      });
    });
    for (const key of keys) {
      const [modifier, name] = key.includes('+') ? key.split('+') : [null, key];
      if (modifier) await p.page.keyboard.down(modifier);
      await p.page.keyboard.press(name);
      if (modifier) await p.page.keyboard.up(modifier);
      await p.run(() => window.rig.core.stream('A', 'and a few more words '));
    }
    await p.run(() => {
      window.typed = true;
    });
    const { frames, reached } = await painted;
    assert.ok(reached, `${label}: it comes to rest`);
    const heights = frames.map(({ carried }) => Number(carried.split(',')[2]));
    const grown = heights.at(-1) - from;
    assert.ok(label.endsWith('grows') ? grown > 40 : grown < -40, `${label}: by ${grown}px`);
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

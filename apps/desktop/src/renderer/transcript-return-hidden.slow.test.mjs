// The page hidden (a minimised window, a backgrounded phone app) while the shown reply goes on and ends, then shown again,
// in the real pane (test-support/session-switch-*): the frames from the return go from the one kept to the final one in
// one step, the reader's place kept, and none of what arrived away paints while the page is hidden. A reply that goes on is
// shown the same way, and paced from there.
import assert from 'node:assert/strict';
import test from 'node:test';
import { rig } from './test-support/session-switch-transcript.mjs';

const words = (word, count) => `${word} `.repeat(count);
const squashed = (text) => text.replace(/\s+/g, ' ').trim().length;
const first = `Reading the files ${words('first', 40)}`;
// Longer than a commit parses on the page (markdown-worker-client.ts SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS): its parse is the
// worker's, which the rig holds until it says so.
const away = words('away', 900);
const KEY = 'A:A-r4';

/** Session A shown, its fourth turn's reply streaming `first`, all of it shown; `up`: then the reader wheels that far up. */
async function shownStreaming(p, up) {
  await p.act((text) => {
    const { core, ws } = window.rig;
    core.seed('A', 3);
    ws.open(ws.session('A'));
    core.prompt('A');
    core.stream('A', text);
  }, first);
  await p.run(
    async (key, whole) => {
      for (let at = 0; at < 600; at += 1) {
        const text = document.querySelector(`[data-timeline-key="${key}"] .message.assistant .markdown`)?.textContent;
        if (text && text.replace(/\s+/g, ' ').trim().length >= whole) return;
        await new Promise((resolve) => requestAnimationFrame(resolve));
      }
    },
    KEY,
    squashed(first)
  );
  if (up) await p.run((delta) => window.rig.wheel('pane-1', -delta), up);
  await p.run(() => window.rig.settle());
}

/** Hides the page and lets the reply stream on and end with the worker's parses held, shows the page again, and releases
 *  the parses `release` frames after the return. `wake`: as a phone's feed does, the session's publications are held while
 *  away and the reply's end is published `wake` frames after the return (its wake confirmed), not while hidden. `call`: the
 *  reply settles with a call after it and the turn goes on, instead of ending. What the pane painted: the frame before
 *  hiding, each frame while hidden, each from the return until it rests, with whether the composer offers Stop and whether
 *  the session's live lane is busy. */
function returnFrames(p, { release, wake, call = false }) {
  return p.run(
    async (key, text, release, wake, call) => {
      const { core, store } = window.rig;
      const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
      const read = () => {
        const shown = document.querySelector('.persistent-pane-surface:not([data-retained]):not([data-preparing])');
        const log = shown?.querySelector('.transcript');
        const row = [...(shown?.querySelectorAll('.transcript-virtual-row') ?? [])].find(
          (node) => node.dataset.timelineKey === key
        );
        const markdown = row?.querySelector('.message.assistant .markdown');
        const logTop = log?.getBoundingClientRect().top ?? 0;
        const rows = Object.fromEntries(
          [...(shown?.querySelectorAll('.transcript-virtual-row') ?? [])].map((node) => [
            node.dataset.timelineKey,
            Math.round(node.getBoundingClientRect().top - logTop),
          ])
        );
        const all = [...(shown?.querySelectorAll('.transcript-virtual-row') ?? [])];
        return {
          chars: markdown ? markdown.textContent.replace(/\s+/g, ' ').trim().length : null,
          streaming: markdown?.classList.contains('streaming') ?? null,
          pending: Boolean(row?.querySelector('[data-transcript-pending]')),
          height: row ? Math.round(row.getBoundingClientRect().height) : null,
          gap: log ? Math.round(log.scrollHeight - log.clientHeight - log.scrollTop) : null,
          rows,
          // The rows under the reply, with their heights.
          after: all
            .slice(all.indexOf(row) + 1)
            .map((node) => `${node.dataset.timelineKey}:${Math.round(node.getBoundingClientRect().height)}`),
          stop: Boolean(shown?.querySelector('[aria-label="Stop generation"]')),
          liveBusy: Boolean(store.get('A')?.busy),
        };
      };
      const ends = () => {
        core.stream('A', text);
        core.reply('A');
        if (call) core.tool('A', 'c1');
        else core.end('A');
      };
      let state = 'visible';
      const visibility = (next) => {
        state = next;
        document.dispatchEvent(new Event('visibilitychange'));
      };
      Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
      Object.defineProperty(document, 'hidden', { configurable: true, get: () => state === 'hidden' });
      try {
        const kept = read();
        core.holdParses();
        visibility('hidden');
        if (wake == null) ends();
        else window.rig.catchUp(['A']);
        const hidden = [];
        for (let at = 0; at < 20; at += 1) {
          await frame();
          hidden.push(read());
        }
        visibility('visible');
        const back = [];
        for (let at = 0; at < 240; at += 1) {
          if (at === wake) {
            ends();
            window.rig.catchUp([]);
          }
          if (at === release) core.releaseParses();
          await frame();
          back.push(read());
          if (at > release + 30) break;
        }
        return { kept, hidden, back };
      } finally {
        window.rig.catchUp([]);
        core.releaseParses();
        delete document.visibilityState;
        delete document.hidden;
      }
    },
    KEY,
    away,
    release,
    wake,
    call
  );
}

const view = ({ chars, streaming, pending, height }) => ({ chars, streaming, pending, height });

function assertOneStep({ kept, hidden, back }, label) {
  const whole = squashed(first + away);
  assert.equal(kept.chars, squashed(first), `${label}: the reply showed what streamed before the page was hidden`);
  for (const [at, frame] of hidden.entries()) {
    assert.deepEqual(view(frame), view(kept), `${label}: hidden frame ${at + 1} paints what the page left`);
  }
  const final = back.at(-1);
  assert.equal(final.chars, whole, `${label}: the whole reply shows`);
  assert.equal(final.streaming, false, `${label}: settled`);
  const steps = back.filter((frame, at) => JSON.stringify(view(frame)) !== JSON.stringify(view(back[at - 1] ?? kept)));
  assert.deepEqual(
    steps.map(view),
    [view(final)],
    `${label}: kept → final in one step (${JSON.stringify(back.map(view))})`
  );
  // The rows wait; Stop is the live lane's in every frame, so it never stands for a turn the rows no longer show.
  assert.equal(kept.stop, true, `${label}: Stop is offered while the reply streams`);
  for (const [at, frame] of [...hidden, ...back].entries()) {
    assert.equal(frame.stop, frame.liveBusy, `${label}: frame ${at + 1}: Stop follows the live lane`);
  }
  assert.ok(
    back.some((frame) => frame.streaming && !frame.stop),
    `${label}: while the rows still show the kept reply, the composer already shows the turn ended`
  );
}

// The parses are released a few frames after the return (after the wake's catch-up), well inside the pane's bound
// (conversation-return-hold.ts).
const RELEASE_AT = 6;

test('a phone back to a running reply shows what it missed in one step, and what comes after it paced', async (t) => {
  const p = await rig(t, { width: 360, height: 800, phone: true, virtualTime: true });
  await p.act((text) => {
    const { core, ws } = window.rig;
    core.seed('A', 3);
    ws.open(ws.session('A'));
    core.prompt('A');
    core.stream('A', text, { snapshotRevision: 1 });
  }, first);
  /** The characters the reply shows in every painted frame from the one `text` comes in until `whole` of them show. */
  const shownAs = (text, revisions, whole) =>
    p.run(
      (key, delta, told, until) =>
        new Promise((done, fail) => {
          const counts = [];
          const look = () => {
            const reply = document.querySelector(`[data-timeline-key="${key}"] .message.assistant .markdown`);
            counts.push(reply?.textContent.replace(/\s+/g, ' ').trim().length ?? 0);
            if (counts.at(-1) >= until) done(counts);
            else if (counts.length > 1200) fail(new Error(`it shows ${counts.at(-1)} of ${until}`));
            else requestAnimationFrame(look);
          };
          requestAnimationFrame(() => {
            if (delta) window.rig.core.stream('A', delta, told);
            look();
          });
        }),
      KEY,
      text,
      revisions,
      whole
    );
  let before = squashed(first);
  await shownAs('', undefined, before);
  let text = first;
  const missed = words('missed', 60);
  for (const revisions of [{ snapshotRevision: 2 }, { catchUpRevision: 1 }]) {
    text += missed;
    const whole = squashed(text);
    const counts = await shownAs(missed, revisions, whole);
    assert.deepEqual(
      counts.filter((count) => count !== before),
      [whole],
      `${JSON.stringify(revisions)}: in one step`
    );
    before = whole;
  }
  const whole = squashed(text + missed);
  const counts = await shownAs(missed, undefined, whole);
  const steps = counts.slice(1).map((count, at) => count - counts[at]);
  assert.ok(Math.min(...steps) >= 0, 'nothing shown goes');
  assert.ok(Math.max(...steps) < squashed(missed) / 3, `paced, the largest step ${Math.max(...steps)} characters`);
});

for (const [surface, options] of [
  ['PC', {}],
  ['phone', { width: 360, height: 800, phone: true }],
]) {
  test(`${surface}: back from hidden reading above the reply, kept → final in one step, the rows read stay put`, async (t) => {
    const p = await rig(t, options);
    await shownStreaming(p, 300);
    const frames = await returnFrames(p, { release: RELEASE_AT });
    assert.ok(frames.kept.gap > 1, `${surface}: the reader is above the end (gap ${frames.kept.gap})`);
    assertOneStep(frames, `${surface} scrolled up`);
    const anchors = Object.entries(frames.kept.rows).filter(([key, top]) => key !== KEY && top >= 0);
    assert.ok(anchors.length > 0, 'rows above the reply are shown');
    const [anchor, top] = anchors[0];
    for (const [at, frame] of [...frames.hidden, ...frames.back].entries()) {
      assert.equal(frame.rows[anchor], top, `${surface}: frame ${at}: ${anchor} stays where the reader left it`);
    }
  });
}

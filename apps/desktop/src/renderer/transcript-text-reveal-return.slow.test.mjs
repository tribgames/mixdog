// A session the pane keeps mounted, its reply streaming, left for another session and switched back to, in the real pane
// (test-support/session-switch-*): what the reply received while the reader was away, and what it receives after.
import assert from 'node:assert/strict';
import test from 'node:test';
import { rig } from './test-support/session-switch-transcript.mjs';

const words = (word, count) => `${word} `.repeat(count);
const open = (id) => new Function('rig', `rig.ws.open(rig.ws.session('${id}'));`);

const squashed = (text) => text.replace(/\s+/g, ' ').trim().length;

/** The painted characters of the reply row `key` in the shown pane (null while the pane shows no such row, or is not
 *  revealed), each frame from the one `act` runs before until `until(painted)` holds or `cap` frames. */
function paintedFrames(p, act, key, { until = 0, cap = 600 } = {}) {
  return p.run(
    async (source, key, until, cap) => {
      const surface = () =>
        document.querySelector('.persistent-pane-surface:not([data-retained]):not([data-preparing])');
      const painted = () => {
        const shown = surface();
        if (!shown || shown.querySelector('.conversation[data-transcript-entering]')) return null;
        const row = [...shown.querySelectorAll('.transcript-virtual-row')].find(
          (node) => node.dataset.timelineKey === key
        );
        const text = row?.querySelector('.message.assistant .markdown')?.textContent;
        return text === undefined ? null : text.replace(/\s+/g, ' ').trim().length;
      };
      // Switch inside a frame and read after layout, before the next frame can advance the reveal.
      await new Promise((resolve) => requestAnimationFrame(resolve));
      new Function('rig', `return (${source})(rig)`)(window.rig);
      const out = [];
      const firstPaint = await new Promise((resolve) => {
        const observer = new ResizeObserver(() => {
          observer.disconnect();
          resolve(painted());
        });
        observer.observe(document.documentElement);
      });
      out.push(firstPaint);
      while (out.length < cap && !(until > 0 && out.at(-1) >= until)) {
        await new Promise((resolve) => requestAnimationFrame(resolve));
        out.push(painted());
      }
      return out;
    },
    act.toString(),
    key,
    until,
    cap
  );
}

const first = `Reading the files ${words('first', 40)}`;
const away = words('away', 60);
const later = words('later', 60);
const KEY = 'A:A-r4';

/** Session A shown, its fourth turn's reply streaming `first`, all of it shown; then the sessions `after` opened in turn. */
async function leftStreaming(p, after) {
  await p.act(
    (text, after) => {
      const { core, ws } = window.rig;
      for (const id of ['A', ...after]) core.seed(id, 3);
      ws.open(ws.session('A'));
      core.prompt('A');
      core.stream('A', text);
    },
    first,
    after
  );
  const shown = await paintedFrames(p, () => {}, KEY, { until: squashed(first), cap: 300 });
  assert.equal(shown.at(-1), squashed(first), 'the first text showed before the reader left');
  for (const id of after) await p.act((session) => window.rig.ws.open(window.rig.ws.session(session)), id);
}

test('a phone shows a restored reply in one step and paces only new live text', async (t) => {
  const p = await rig(t, { width: 360, height: 800, phone: true });
  await p.act((text) => {
    const { core, ws } = window.rig;
    core.seed('A', 3);
    ws.open(ws.session('A'));
    core.prompt('A');
    core.stream('A', text, { snapshotRevision: 1 });
  }, first);
  let initial = squashed(first);
  const shown = await paintedFrames(p, () => {}, KEY, { until: initial });
  assert.equal(shown.at(-1), initial);
  let text = first;
  for (const change of [{ snapshotRevision: 2 }, { catchUpRevision: 1 }]) {
    const resume = new Function('rig', `rig.core.stream('A', ${JSON.stringify(away)}, ${JSON.stringify(change)});`);
    text += away;
    const restored = squashed(text);
    const back = await paintedFrames(p, resume, KEY, { until: restored });
    assert.equal(back.at(-1), restored);
    assert.deepEqual([...new Set(back.filter((n) => n !== null && n !== initial))], [restored]);
    initial = restored;
  }
  const complete = squashed(text + later);
  const live = await paintedFrames(p, new Function('rig', `rig.core.stream('A', ${JSON.stringify(later)});`), KEY, {
    until: complete,
  });
  assert.ok(live.some((n) => n > initial && n < complete));
  assert.equal(live.at(-1), complete);
});

test('back to a kept session whose reply streamed on while the reader was away: it goes on from what it showed, paced', async (t) => {
  const p = await rig(t);
  // With one session after it, A stays mounted under it (session-switch-transcript.mjs leftLongSession).
  await leftStreaming(p, ['B']);
  // The reply streams on while B is shown, and the reader comes back in the same frame: a kept list is shown at once,
  // not entered (use-transcript-reveal.ts), so what it received meanwhile reveals paced from what showed.
  const act = new Function('rig', `rig.core.stream('A', ${JSON.stringify(away)}); rig.ws.open(rig.ws.session('A'));`);
  const back = await paintedFrames(p, act, KEY, { until: squashed(first + away) });
  t.diagnostic(JSON.stringify(back));
  assert.equal(back[0], squashed(first), 'the frame of the switch shows what showed when the reader left');
  for (let at = 1; at < back.length; at += 1) {
    assert.ok(back[at] >= back[at - 1], `frame ${at}: nothing shown goes`);
    assert.ok(back[at] - back[at - 1] < squashed(away) / 3, `frame ${at}: paced, not shown at once`);
  }
  assert.equal(back.at(-1), squashed(first + away), 'all of it shows');
});

test('back to a session the pane let go whose reply streamed on meanwhile: shown whole when it is revealed, paced only from there', async (t) => {
  const p = await rig(t);
  // With three sessions after it, A is let go: back to it, its list mounts anew and enters.
  await leftStreaming(p, ['B', 'C', 'D']);
  const act = new Function('rig', `rig.core.stream('A', ${JSON.stringify(away)}); rig.ws.open(rig.ws.session('A'));`);
  const back = await paintedFrames(p, act, KEY, { until: squashed(first + away) });
  t.diagnostic(JSON.stringify(back));
  const revealed = back.findIndex((painted) => painted !== null);
  assert.ok(revealed >= 0, 'A is revealed');
  assert.equal(back[revealed], squashed(first + away), 'what arrived while it entered shows whole when it is revealed');
  const more = await paintedFrames(p, new Function('rig', `rig.core.stream('A', ${JSON.stringify(later)});`), KEY, {
    until: squashed(first + away + later),
  });
  t.diagnostic(JSON.stringify(more));
  assert.ok(more[0] < squashed(first + away + later), 'what arrives after the reveal is paced');
  assert.equal(more.at(-1), squashed(first + away + later), 'and all of it shows');
});

const more = words('more', 100);

/** Page side: the painted characters of reply `key` in the shown pane, null while none shows (paintedFrames). */
const PAINTED = `(key) => {
  const shown = document.querySelector('.persistent-pane-surface:not([data-retained]):not([data-preparing])');
  if (!shown || shown.querySelector('.conversation[data-transcript-entering]')) return null;
  const row = [...shown.querySelectorAll('.transcript-virtual-row')].find((node) => node.dataset.timelineKey === key);
  const text = row?.querySelector('.message.assistant .markdown')?.textContent;
  return text === undefined ? null : text.replace(/\\s+/g, ' ').trim().length;
}`;

/** Session A shown with `first` all shown, and the sessions `after` seeded; then `more` streams in and, `frames` frames
 *  into its reveal, the first of `after` opens: the reader leaves with text still to show. With `back`, that many frames
 *  later A opens again and each frame from there is painted until all of it shows. What showed as the reader left, and
 *  those frames. */
async function leaveRevealing(p, after, { frames = 6, back = 0 } = {}) {
  await leftStreaming(p, []);
  await p.act((after) => {
    for (const id of after) window.rig.core.seed(id, 3);
    // The gap between `first` and `more` sets how long `more` takes to show (use-transcript-text-reveal.ts revealLag),
    // at most 1.2 s. It is that long here on every runner: after a short one all of `more` may show before A is back.
    window.rig.advance(1_200);
  }, after);
  return p.run(
    async (painted, more, away, key, whole, frames, back) => {
      const read = new Function(`return (${painted})`)();
      const { core, ws } = window.rig;
      // The reveal paces by the page clock, the case counts frames: the clock moves a 60 Hz frame each frame, so a slow
      // runner's long frames do not run the reveal ahead of them.
      const clock = performance.now;
      let time = clock();
      performance.now = () => time;
      const frame = () =>
        new Promise((resolve) =>
          requestAnimationFrame(() => {
            time += 1000 / 60;
            resolve();
          })
        );
      try {
        core.stream('A', more);
        for (let at = 0; at < frames; at += 1) await frame();
        const left = read(key);
        ws.open(ws.session(away));
        const out = [];
        if (back === 0) return { left, frames: out };
        for (let at = 0; at < back; at += 1) await frame();
        ws.open(ws.session('A'));
        for (let at = 0; at < 600 && !(out.at(-1) >= whole); at += 1) {
          await frame();
          out.push(read(key));
        }
        return { left, frames: out };
      } finally {
        const ahead = Math.max(0, time - clock());
        performance.now = () => clock() + ahead;
      }
    },
    PAINTED,
    more,
    after[0],
    KEY,
    squashed(first + more),
    frames,
    back
  );
}

test('back to a kept session the reader left with its reply still revealing: it goes on from what it showed, paced', async (t) => {
  const p = await rig(t);
  const { left, frames } = await leaveRevealing(p, ['B'], { back: 6 });
  t.diagnostic(JSON.stringify({ left, frames }));
  const whole = squashed(first + more);
  assert.ok(
    left > squashed(first) && left < whole - squashed(more) / 2,
    `left with most of it still to show (${left})`
  );
  const shown = frames.findIndex((painted) => painted !== null);
  assert.ok(shown >= 0, 'A is shown again');
  assert.ok(frames[shown] >= left, 'nothing that showed goes');
  assert.ok(frames[shown] < whole, 'what still waited is not shown at once');
  for (let at = shown + 1; at < frames.length; at += 1) {
    assert.ok(frames[at] >= frames[at - 1], `frame ${at}: nothing shown goes`);
    assert.ok(frames[at] - frames[at - 1] < squashed(more) / 3, `frame ${at}: paced, not shown at once`);
  }
  assert.equal(frames.at(-1), whole, 'all of it shows');
});

test('back to a session the pane let go while its reply was still revealing: shown whole when it is revealed', async (t) => {
  const p = await rig(t);
  const { left } = await leaveRevealing(p, ['B', 'C', 'D']);
  const whole = squashed(first + more);
  assert.ok(
    left > squashed(first) && left < whole - squashed(more) / 2,
    `left with most of it still to show (${left})`
  );
  for (const id of ['C', 'D']) await p.act((session) => window.rig.ws.open(window.rig.ws.session(session)), id);
  const back = await paintedFrames(p, open('A'), KEY, { until: whole });
  t.diagnostic(JSON.stringify(back));
  const revealed = back.findIndex((painted) => painted !== null);
  assert.ok(revealed >= 0, 'A is revealed');
  // Its list mounts anew and enters (use-transcript-text-reveal.ts TranscriptEnteringContext): what it received shows
  // whole, as the rest of the pane does, with nothing revealing on under the reader.
  assert.equal(back[revealed], whole, 'what it had received shows whole when it is revealed');
  assert.ok(
    back.slice(revealed).every((painted) => painted === whole),
    'and stays'
  );
});

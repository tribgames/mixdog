import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import {
  COLD,
  assertAtEnd,
  assertHandover,
  assertMountedWithinMargin,
  assertPainted,
  assertStill,
  one,
  rig,
  switchTo,
} from './test-support/session-switch-transcript.mjs';

// ───────────────────────────── split panes ─────────────────────────────

test('two panes on one session, each read from a place of its own, both let go: each comes back to the end, followed, and neither moves the other', async (t) => {
  const p = await rig(t);
  await p.act((others) => {
    window.rig.core.seed('A', 300, { tools: 1 });
    for (const id of others) window.rig.core.seed(id, 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  }, COLD);
  await p.act(() => window.rig.ws.split(window.rig.ws.session('A')));
  await p.run(() => window.rig.wheel('pane-1', -2000));
  await p.run(() => window.rig.wheel('pane-2', -5200));
  const panes = await p.act(() => {});
  const left = Object.fromEntries(panes.map((view) => [view.pane, view]));
  assert.notDeepEqual(left['pane-1'].shown, left['pane-2'].shown, 'the two panes read different rows');
  // Both panes leave the session, far enough that neither keeps it; then each comes back.
  for (const id of COLD) {
    await p.act((session) => {
      window.rig.ws.open(window.rig.ws.session(session), 'pane-1');
      window.rig.ws.open(window.rig.ws.session(session), 'pane-2');
    }, id);
  }
  assert.ok(!(await p.run(() => window.rig.core.followed())).includes('A'), 'no pane keeps the session');
  const first = await p.frames(({ ws }) => ws.open(ws.session('A'), 'pane-2'), { count: 14 });
  const second = await p.frames(({ ws }) => ws.open(ws.session('A'), 'pane-1'), { count: 14 });
  assertPainted(paneFrames(first, 'pane-2'), 'the pane that returned first');
  const returned = paneFrames(first, 'pane-2').at(-1);
  assertAtEnd([returned], 'A:A-r300', 'the pane that returned first');
  assertPainted(paneFrames(second, 'pane-1'), 'the pane that returned second');
  assertAtEnd([paneFrames(second, 'pane-1').at(-1)], 'A:A-r300', 'the pane that returned second');
  assertStill(paneFrames(second, 'pane-2'), returned, 'the other pane, meanwhile');
});

// ───────────────────────────── memory ─────────────────────────────

test('a session followed from its first turn through twenty-four turns of streamed text and tool rounds: the rows mounted do not grow with the turns', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 1);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  // One step of a turn per frame: the prompt, two rounds of streamed text stored and two tool calls run, the reply
  // streamed and stored, the end.
  const step = ({ core }) => {
    const t = core.threads.get('A');
    window.__step = (window.__step ?? 0) + 1;
    const s = window.__step % 14;
    const round = s < 6 ? 0 : 1;
    const call = (k) => `A-c${t.turn}.${round}.${k}`;
    if (s === 1) core.prompt('A');
    else if (s === 2 || s === 7) core.stream('A', 'Reading the files the change touches. ');
    else if (s === 3 || s === 8) core.reply('A', { storedId: `A-m${t.turn}.${round}` });
    else if (s === 4 || s === 9) for (const k of [0, 1]) core.tool('A', call(k), { done: false });
    else if (s === 5 || s === 10) for (const k of [0, 1]) core.tool('A', call(k));
    else if (s === 11 || s === 12) core.stream('A', 'The change is in place and its tests pass. ');
    else if (s === 13) core.reply('A');
    else if (s === 0) core.end('A');
  };
  const count = 24 * 14 + 2;
  const at = Object.fromEntries(Array.from({ length: count - 2 }, (_, n) => [n + 2, step]));
  const frames = paneFrames(await p.frames(() => {}, { count, at }));
  assertPainted(frames, 'followed from the start');
  const mounted = frames.map((view) => view.mounted.length);
  const all = await p.run(() => document.querySelectorAll('.transcript-virtual-row').length);
  t.diagnostic(
    `twenty-four turns followed: ${Math.max(...mounted)} rows mounted at most, ${mounted.at(-1)} at rest (${all} in the document), ${frames.at(-1).shown.length} in view`
  );
  frames.forEach((view, index) => {
    assertMountedWithinMargin(view, `frame ${index + 1}`);
  });
  assert.equal(all, mounted.at(-1), 'no row is mounted outside the list shown');
});

test('what is held: a long session by the window around its reader, many sessions by the conversations the panes keep', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 3000, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  const atEnd = await p.run(() => window.rig.memory());
  await p.run(() => window.rig.wheel('pane-1', -4000));
  const reading = await p.run(() => window.rig.memory());
  t.diagnostic(
    `a session of 11,999 rows: ${atEnd.windowRows.A} rows held at its end, ${reading.windowRows.A} read from above; ${reading.mountedRows} rows mounted`
  );
  assert.ok(atEnd.windowRows.A <= 400, `${atEnd.windowRows.A} rows at the end`);
  assert.ok(reading.windowRows.A <= 2_048 + 96 + 400, `${reading.windowRows.A} rows read from above`);
  assert.ok(reading.mountedRows <= 120, `${reading.mountedRows} rows mounted`);
  // Forty sessions shown in turn, each left read from above.
  await p.run(async () => {
    const { core, ws, settle, wheel } = window.rig;
    for (let n = 0; n < 40; n += 1) {
      core.seed(`M${n}`, 120, { tools: 1 });
      ws.open(ws.session(`M${n}`));
      await settle();
      await wheel('pane-1', -1500);
    }
  });
  const many = await p.run(() => window.rig.memory());
  await p.run(() => window.rig.store.sweepHidden());
  const swept = await p.run(() => window.rig.memory());
  t.diagnostic(
    `41 sessions shown in turn: ${many.followed.length} followed (${Object.values(many.windowRows).reduce((a, b) => a + b, 0)} rows), ` +
      `${many.conversations} conversations and ${many.mountedRows} rows mounted, sizes of ${many.measuredRows.rows} rows in ${many.measuredRows.sessions} sessions, ` +
      `${many.places} places; rows of sessions not shown: ${many.hiddenRows} before a sweep, ${swept.hiddenRows} after (${swept.hiddenBytes} bytes estimated)`
  );
  assert.equal(many.followed.length, 3, 'the session shown and the two before it');
  assert.equal(many.conversations, 3);
  assert.ok(many.mountedRows <= 120);
  assert.equal(many.places, 41, 'one place per tab read from above');
  assert.ok(many.measuredRows.sessions <= 16);
  assert.ok(
    swept.hiddenRows <= (swept.lanes - 3) * 512,
    `${swept.hiddenRows} rows of ${swept.lanes - 3} sessions not shown`
  );
  // The first session comes back at its end.
  const before = await one(p);
  const frames = await switchTo(p, 'A');
  const arrived = assertHandover(frames, before, 'A', 'after forty sessions');
  assertAtEnd(frames.slice(arrived), 'A:A-r3000', 'after forty sessions');
});

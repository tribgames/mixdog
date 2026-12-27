import assert from 'node:assert/strict';
import test from 'node:test';
import { describe, rig } from './test-support/session-switch-transcript.mjs';

// A visit of a session shows its rows as soon as they are in hand, mounted and placed: no reply's parse, font, page
// above them or dock is waited for. One still not shown a while after its records are in hand (a read it waits on is
// out) writes what it waits on to the diagnostics file once, alongside the visit's milestones.

/** use-conversation-timeline.ts `TRANSCRIPT_ENTRY_REPORT_MS`. */
const REPORT_MS = 5_000;
// Names, counts and times: no field that could carry what the transcript says.
const RECORD_FIELDS = new Set([
  'kind',
  'sessionId',
  'traceId',
  'stage',
  'atMs',
  'elapsedMs',
  'itemCount',
  'hasLane',
  'waits',
]);

const entryRecords = (p, id) =>
  p.run(
    (session) =>
      window.rig.diagnostics().filter((entry) => entry.stage === 'entry-waiting' && entry.sessionId === session),
    id
  );

/** The first line `id`'s visit writes, polled for until `limit` ms; null if none. */
const entryRecord = (p, id, limit = REPORT_MS + 3_000) =>
  p.run(
    async ([session, ms]) => {
      const started = performance.now();
      for (;;) {
        const found = window.rig
          .diagnostics()
          .find((entry) => entry.stage === 'entry-waiting' && entry.sessionId === session);
        if (found || performance.now() - started > ms) return found ?? null;
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
    },
    [id, limit]
  );

/** The pane's view once it shows rows of `id`, polled for until `limit` ms; its last view if it never does. */
const shownView = (p, id, limit = 2_000) =>
  p.run(
    async ([session, ms]) => {
      const started = performance.now();
      for (;;) {
        const [view] = window.rig.view();
        if ((view.session === session && view.shown !== null) || performance.now() - started > ms) return view;
        await new Promise((resolve) => setTimeout(resolve, 50));
      }
    },
    [id, limit]
  );

const wait = (p, ms) => p.run((delay) => new Promise((resolve) => setTimeout(resolve, delay)), ms);

const view = (p) => p.run(() => window.rig.view()).then(([pane]) => pane);

function assertNamesOnly(record) {
  assert.deepEqual(
    Object.keys(record).filter((field) => !RECORD_FIELDS.has(field)),
    [],
    'no field but names, counts and times'
  );
}

/** Session A (300 turns) shown, then B: A stays mounted and followed. Its tail in hand, A is then opened at a record
 *  outside it, whose read is held: A waits on that read. */
async function placeReadHeld(t) {
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  await p.run(() => window.rig.core.hold());
  await p.run(() => window.rig.openAt('A', 'A-u40'));
  return p;
}

test('a session whose newest records show no row waits on the page above them: held, it writes that once; landed, it is shown with the rows above them', async (t) => {
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
  await p.act(() => {
    window.rig.core.seed('A', 12, { tools: 1 });
    window.rig.core.seed('B', 6, { tools: 1 });
    // A lead waiting on its agents: every record the default tail holds is a wait the transcript does not show.
    for (let n = 0; n < 48; n += 1) {
      window.rig.core.tool('B', `B-wait${n}`, { name: 'task', input: { action: 'wait' } });
    }
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.core.hold());
  await p.run(() => window.rig.ws.open(window.rig.ws.session('B')));
  // B's tail lands; the page above it is asked, and held.
  await wait(p, 300);
  await p.run(() => {
    window.rig.core.release();
    window.rig.core.hold();
  });
  const record = await entryRecord(p, 'B');
  t.diagnostic(`B waits: ${JSON.stringify(record)}`);
  assert.ok(record, `B, unshown past ${REPORT_MS} ms with only waits in hand, writes what it waits on`);
  assert.ok(record.itemCount > 0, `the waits it holds are counted (${record.itemCount})`);
  assert.ok(record.waits.includes('read-older'), `it names the page above (${record.waits})`);
  assertNamesOnly(record);
  const unshown = await view(p);
  assert.ok(
    unshown.session !== 'B' || unshown.shown === null,
    `B is not shown while the page is held (${describe(unshown)})`
  );
  assert.equal(unshown.composerUsable, true, 'the composer is usable');
  await p.run(() => window.rig.core.release());
  const seen = await shownView(p, 'B');
  t.diagnostic(`B: ${describe(seen)}; ${seen.mounted.length} rows`);
  assert.ok(
    seen.session === 'B' && seen.shown !== null,
    `B is shown with the rows above its waits (${describe(seen)})`
  );
  assert.equal((await entryRecords(p, 'B')).length, 1, 'one line for the visit');
});

/** The failed read's notice in the pane, and its Retry. */
const failure = (p) =>
  p.run(() => {
    const notice = document.querySelector('.transcript-history-failed');
    return notice ? { text: notice.textContent, role: notice.getAttribute('role') } : null;
  });
const retry = (p) => p.act(() => document.querySelector('.transcript-history-failed button').click());

test('a visit whose read around its place goes unanswered, asked again too: past the bound it is shown at its end with a Retry, and Retry opens the place', async (t) => {
  const p = await placeReadHeld(t);
  const waits = async () => {
    await wait(p, 300);
    const waiting = await view(p);
    assert.ok(waiting.session !== 'A' || waiting.shown === null, `A waits on the read (${describe(waiting)})`);
    assert.ok((await p.run(() => window.rig.core.pendingCount())) > 0, 'the read is out');
  };
  await waits();
  await p.run(() => {
    window.rig.core.expireMoves();
    window.rig.core.hold();
  });
  await waits();
  await p.act(() => window.rig.core.expireMoves());
  const shown = await shownView(p, 'A');
  t.diagnostic(`A after the read failed: ${describe(shown)}`);
  assert.ok(shown.session === 'A' && shown.shown !== null, `A is shown with the rows in hand (${describe(shown)})`);
  assert.ok(shown.following, 'at its end');
  assert.equal((await failure(p))?.role, 'alert', 'the failed read says so, with a Retry');
  await retry(p);
  const placed = await p.run(async () => {
    const started = performance.now();
    for (;;) {
      const [now] = window.rig.view();
      const on = now.shown?.some((entry) => entry.startsWith('A:A-u40@'));
      if (on || performance.now() - started > 4_000) return now;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  });
  t.diagnostic(`A after Retry: ${describe(placed)}; ${placed.shown?.join(' ')}`);
  assert.ok(
    placed.shown?.some((entry) => entry.startsWith('A:A-u40@')),
    `Retry opens the place (${describe(placed)})`
  );
  assert.equal(await failure(p), null, 'the notice goes with the read answered');
});

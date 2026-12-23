import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { assertPainted, describe, open, rig } from './test-support/session-switch-transcript.mjs';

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

const milestones = (p, id) =>
  p.run(
    (session) =>
      window.rig.diagnostics().filter((entry) => entry.kind === 'transcript-read' && entry.sessionId === session),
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

/** Past the deadline of whatever visit is counted now: a timer that was to fire has fired. */
const pastDeadline = (p) => wait(p, REPORT_MS + 1_000);

const view = (p) => p.run(() => window.rig.view()).then(([pane]) => pane);

function assertNamesOnly(record) {
  assert.deepEqual(
    Object.keys(record).filter((field) => !RECORD_FIELDS.has(field)),
    [],
    'no field but names, counts and times'
  );
}

// Its lane in hand, the session is shown in the switch; read late, the pane keeps what it shows and, past the spinner's
// delay, covers it until its lane lands.
for (const [how, late] of [
  ['in hand', false],
  ['read late', true],
]) {
  test(`a session whose replies are never parsed, its lane ${how}, is shown with them unparsed, still, without an entry wait`, async (t) => {
    const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
    await p.act(() => {
      for (const id of ['A', 'B']) window.rig.core.seed(id, 12, { tools: 1, rich: true, long: true });
      window.rig.ws.open(window.rig.ws.session('A'));
    });
    // The replies B shows are parsed by no one: no parse of them is kept from A's, and none is answered.
    await p.run(() => {
      window.rig.reclaim();
      window.rig.core.holdParses();
    });
    if (late) await p.run(() => window.rig.core.hold());
    await p.run(() => {
      window.switchedAt = performance.now();
      window.rig.ws.open(window.rig.ws.session('B'));
    });
    if (late) {
      // Read 300 ms into the switch by the page's own clock: the spinner's delay has not passed.
      const { view: held, at } = await p.run(async () => {
        while (performance.now() - window.switchedAt < 300) await new Promise((resolve) => setTimeout(resolve, 10));
        return { view: window.rig.view()[0], at: Math.round(performance.now() - window.switchedAt) };
      });
      assert.ok(
        held.session === 'A' && held.shown !== null,
        `the pane keeps A while B is read (${describe(held)}, ${at} ms into the switch)`
      );
      await wait(p, 300);
      const covered = await view(p);
      assert.ok(covered.session !== 'A', `past the delay the pane leaves A (${describe(covered)})`);
      assert.ok(covered.cover && covered.shown === null, `B is covered while it is read (${describe(covered)})`);
      assert.ok(
        covered.laneCover && !covered.composerUsable,
        'its lane read, the conversation is covered whole, composer too'
      );
      const waiting = await milestones(p, 'B');
      assert.equal(waiting.find((entry) => entry.stage === 'entry-covered')?.hasLane, false);
      assert.ok(!waiting.some((entry) => entry.stage === 'entry-visible'));
      await p.run(() => window.rig.core.release());
    }
    const seen = await shownView(p, 'B');
    assert.ok(seen.session === 'B' && seen.shown !== null, `B is shown with its replies unparsed (${describe(seen)})`);
    assert.equal(seen.composerUsable, true, 'its own composer is usable');
    assert.ok(seen.pending.length > 0, `a reply of B waits for its parse as B is shown (${seen.mounted.join(' ')})`);
    await pastDeadline(p);
    const later = await view(p);
    assert.deepEqual(later.shown, seen.shown, `nothing moved since B was shown (${describe(later)})`);
    assert.deepEqual(await entryRecords(p, 'B'), [], 'B, shown, reports no wait');
    const entries = await milestones(p, 'B');
    assert.deepEqual(
      entries
        .map((entry) => entry.stage)
        .filter((stage) =>
          [
            'entry-start',
            'visible-register',
            'frame-received',
            'frame-applied',
            'entry-lane',
            'entry-visible',
          ].includes(stage)
        ),
      ['entry-start', 'visible-register', 'frame-received', 'frame-applied', 'entry-lane', 'entry-visible']
    );
    assert.equal(new Set(entries.map((entry) => entry.traceId)).size, 1, 'one correlation id through display');
    assert.equal(
      entries.some((entry) => entry.stage === 'entry-covered'),
      late
    );
    await p.run(() => window.rig.core.releaseParses());
  });
}

test('a session opened cold at a record whose replies are never parsed is shown at the record', async (t) => {
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1, long: true });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('B'));
  });
  await p.run(() => {
    window.rig.reclaim();
    window.rig.core.holdParses();
  });
  await p.run(() => window.rig.openAt('A', 'A-u40'));
  const seen = await shownView(p, 'A');
  assert.ok(seen.session === 'A' && seen.shown !== null, `A is shown (${describe(seen)})`);
  assert.ok(
    seen.shown.some((entry) => entry.startsWith('A:A-u40@')),
    `the record opened is in view (${seen.shown.join(' ')})`
  );
  await pastDeadline(p);
  assert.deepEqual(await entryRecords(p, 'A'), [], 'A, shown, writes nothing');
  await p.run(() => window.rig.core.releaseParses());
});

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

test('a visit waiting on the read of its place writes what it waits on once, and is shown when the read lands', async (t) => {
  const p = await placeReadHeld(t);
  const record = await entryRecord(p, 'A');
  t.diagnostic(`A waits: ${JSON.stringify(record)}`);
  assert.ok(record, `A, unshown past ${REPORT_MS} ms with its records in hand, writes what it waits on`);
  assert.equal(record.kind, 'transcript-read');
  assert.ok(record.elapsedMs >= REPORT_MS - 100, `written after the visit waited (${record.elapsedMs} ms)`);
  assert.ok(record.itemCount > 0, 'its records are in hand');
  for (const name of ['reader-place', 'read-around'])
    assert.ok(record.waits.includes(name), `it names ${name} (${record.waits})`);
  assertNamesOnly(record);
  const written = await view(p);
  assert.ok(
    written.session !== 'A' || written.shown === null,
    `A is not shown as the line is written (${describe(written)})`
  );
  await pastDeadline(p);
  assert.equal((await entryRecords(p, 'A')).length, 1, 'one line for the visit');
  const [rested] = await p.act(() => window.rig.core.release());
  assert.equal(rested.session, 'A');
  assert.ok(
    rested.shown?.some((entry) => entry.startsWith('A:A-u40@')),
    `A is shown at the record (${describe(rested)})`
  );
  assert.equal((await entryRecords(p, 'A')).length, 1, 'still one line');
  const visits = await milestones(p, 'A');
  const shown = visits.filter((entry) => entry.stage === 'entry-visible');
  assert.equal(shown.length, 2, 'the warm return has its own display milestone');
  assert.notEqual(shown[0].traceId, record.traceId);
  assert.equal(shown[1].traceId, record.traceId);
});

test('a visit left before the deadline records departure without a wait', async (t) => {
  const p = await placeReadHeld(t);
  await wait(p, 1_000);
  await p.run(() => window.rig.ws.open(window.rig.ws.session('B')));
  const back = await shownView(p, 'B');
  assert.ok(back.session === 'B' && back.shown !== null, `the pane is back on B (${describe(back)})`);
  await pastDeadline(p);
  assert.deepEqual(await entryRecords(p, 'A'), [], 'A, left, writes nothing');
  assert.deepEqual(await entryRecords(p, 'B'), [], 'B, shown, writes nothing');
  await p.run(() => window.rig.core.release());
  const visits = await milestones(p, 'A');
  const left = visits.find((entry) => entry.stage === 'entry-left');
  assert.ok(left, 'leaving the covered visit ends its trace');
  assert.ok(!visits.some((entry) => entry.stage === 'entry-visible' && entry.traceId === left.traceId));
});

test('a hidden carousel pane is followed but its visit starts only when shown', async (t) => {
  const p = await rig(t, { width: 680, height: 792 });
  await p.act(() => {
    window.rig.core.seed('A', 10);
    window.rig.core.seed('B', 0);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.split(window.rig.ws.session('B')));
  assert.ok(await p.run(() => window.rig.core.followed().includes('B')));
  assert.ok(await p.run(() => Boolean(document.querySelector('.pane-carousel-item[data-carousel-active="false"]'))));
  assert.deepEqual(await milestones(p, 'B'), []);
  await p.act(() => window.rig.ws.focus('pane-2'));
  const entries = await milestones(p, 'B');
  assert.equal(entries.filter((entry) => entry.stage === 'entry-visible').length, 1);
});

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

test('a visit whose read around its place goes unanswered: past the bound it is shown at its end with a Retry, and Retry opens the place', async (t) => {
  const p = await placeReadHeld(t);
  await wait(p, 300);
  const waiting = await view(p);
  assert.ok(waiting.session !== 'A' || waiting.shown === null, `A waits on the read (${describe(waiting)})`);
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

test('a session whose newest records show no row and whose page above goes unanswered: shown, with a Retry that reads the page', async (t) => {
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
  await p.act(() => {
    window.rig.core.seed('A', 12, { tools: 1 });
    window.rig.core.seed('B', 6, { tools: 1 });
    for (let n = 0; n < 48; n += 1) {
      window.rig.core.tool('B', `B-wait${n}`, { name: 'task', input: { action: 'wait' } });
    }
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.core.hold());
  await p.run(() => window.rig.ws.open(window.rig.ws.session('B')));
  await wait(p, 300);
  await p.run(() => {
    window.rig.core.release();
    window.rig.core.hold();
  });
  await wait(p, 300);
  const waiting = await view(p);
  assert.ok(waiting.session !== 'B' || waiting.shown === null, `B waits on the page above (${describe(waiting)})`);
  await p.act(() => window.rig.core.expireMoves());
  const failed = await failure(p);
  assert.equal(failed?.role, 'alert', 'the failed read says so, with a Retry');
  const entered = await view(p);
  assert.ok(
    entered.session === 'B' && !entered.cover && !entered.hidden,
    `B is entered, uncovered (${describe(entered)})`
  );
  assert.equal(entered.composerUsable, true, 'the composer is usable');
  await retry(p);
  const seen = await shownView(p, 'B');
  t.diagnostic(`B after Retry: ${describe(seen)}; ${seen.mounted.length} rows`);
  assert.ok(seen.session === 'B' && seen.shown !== null, `Retry reads the rows above the waits (${describe(seen)})`);
  assert.equal(await failure(p), null, 'the notice goes with the read answered');
});

test('a session whose tail does not fill the pane is covered until the page above lands, and is then shown filling the view in one commit, its last row on the pane foot', async (t) => {
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
  await p.act(() => {
    window.rig.core.seed('A', 12);
    window.rig.core.seed('B', 20, { tools: 1 });
    // Waits fill most of the tail: the rows it draws are the last turn's prompt and reply.
    for (let n = 0; n < 30; n += 1) {
      window.rig.core.tool('B', `B-wait${n}`, { name: 'task', input: { action: 'wait' } });
    }
    window.rig.core.turn('B');
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.core.hold());
  const step = ({ core }) => {
    core.release();
    core.hold();
  };
  const frames = paneFrames(
    await p.frames(open('B'), { count: 30, at: { 3: step, 12: ({ core }) => core.release() }, rest: false })
  );
  await p.act(() => window.rig.core.release());
  const answered = frames.findIndex((view) => view.session === 'B' && view.shown !== null);
  const shown = frames.slice(answered);
  t.diagnostic(shown.map((view) => `${view.mounted.length} rows, ${view.last?.key}@${view.last?.bottom}`).join('; '));
  assert.ok(answered >= 11, `B is covered until the page above lands (shown in frame ${answered + 1})`);
  for (const [index, view] of shown.entries()) {
    const frame = `shown frame ${index + 1}`;
    assert.ok(view.session === 'B' && view.shown !== null, `${frame}: B stays shown (${describe(view)})`);
    assert.ok(view.first.offset <= 0.5, `${frame}: the rows fill the view (${describe(view)})`);
    assert.equal(view.mounted.length, shown[0].mounted.length, `${frame}: the rows came in one commit`);
    assert.equal(view.last?.key, 'B:B-r21:band-rest', `${frame}: the last reply and its rest are the last rows`);
    assert.equal(view.last.bottom, shown[0].last.bottom, `${frame}: the last row's bottom edge stays`);
  }
});

test('a session opened at a record that shows no row is shown at the first row after it', async (t) => {
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
  await p.act(() => {
    window.rig.core.seed('A', 100, { tools: 1 });
    // A built-in skill's load: a stored record the transcript draws no row for.
    window.rig.core.tool('A', 'A-skill', {
      name: 'skill',
      input: { name: 'notes' },
      output: 'Loaded built-in skill: notes',
    });
    window.rig.core.seed('A', 100, { tools: 1 });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('B'));
  });
  await p.run(() => window.rig.reclaim());
  const [rested] = await p.act(() => window.rig.openAt('A', 'A-skill'));
  t.diagnostic(`A: ${describe(rested)}; ${rested.shown?.join(' ')}`);
  assert.equal(rested.session, 'A');
  assert.ok(rested.shown !== null, `A is shown (${describe(rested)})`);
  assert.ok('A:A-u101' in rested.offsets, `the first row after the record is in view (${rested.shown.join(' ')})`);
  assert.equal(rested.following, false, 'the reader is at the record, not at the end');
  assert.deepEqual(await entryRecords(p, 'A'), []);
  // Where a jump to that row itself puts it.
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  const [direct] = await p.act(() => window.rig.openAt('A', 'A-u101'));
  assert.ok(
    Math.abs(rested.offsets['A:A-u101'] - direct.offsets['A:A-u101']) < 0.5,
    `A-u101 at ${rested.offsets['A:A-u101']}, as a jump to it puts it at ${direct.offsets['A:A-u101']}`
  );
});

test('a session opened at a record that shows no row and is the last it holds is shown at its end, waiting on nothing', async (t) => {
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    // A built-in skill's load the session's idle tail ends with: no row is drawn for it, and none after it.
    window.rig.core.tool('A', 'A-skill', {
      name: 'skill',
      input: { name: 'notes' },
      output: 'Loaded built-in skill: notes',
    });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('B'));
  });
  await p.run(() => window.rig.reclaim());
  const [rested] = await p.act(() => window.rig.openAt('A', 'A-skill'));
  t.diagnostic(`A: ${describe(rested)}; ${rested.shown?.join(' ')}`);
  assert.equal(rested.session, 'A');
  assert.ok(rested.shown !== null, `A is shown (${describe(rested)})`);
  assert.equal(rested.following, true, 'the reader is at the end');
  assert.ok(
    rested.shown.some((entry) => entry.startsWith('A:A-r30@')),
    `the last row is in view (${rested.shown.join(' ')})`
  );
  assert.deepEqual(await entryRecords(p, 'A'), []);
});

/** Every frame that mounts the row `key` the reader is put on shows it: no frame lies between the commit that mounts
 *  it and the one that places the reader. */
function assertNoFrameMountedUnshown(frames, key, label) {
  for (const [index, view] of frames.entries()) {
    if (!view.mounted?.some((entry) => entry.endsWith(`:${key}`))) continue;
    assert.ok(view.shown !== null, `${label}: frame ${index + 1} mounts ${key} unshown (${describe(view)})`);
  }
}

for (const [how, act, key] of [
  ['at its end', ({ ws }) => ws.open(ws.session('A')), 'A:A-r300'],
  ['at a record outside its tail', ({ openAt }) => openAt('A', 'A-u40'), 'A:A-u40'],
]) {
  test(`a cold session opened ${how} is shown in the frame that mounts its rows`, async (t) => {
    const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
    await p.act(() => {
      window.rig.core.seed('A', 300, { tools: 1, rich: true });
      window.rig.core.seed('B', 12);
      window.rig.ws.open(window.rig.ws.session('B'));
    });
    await p.run(() => {
      window.rig.reclaim();
      window.rig.core.hold();
    });
    const step = ({ core }) => {
      core.release();
      core.hold();
    };
    const frames = paneFrames(
      await p.frames(act, { count: 24, at: { 3: step, 6: step, 9: step, 12: step }, rest: false })
    );
    await p.act(() => window.rig.core.release());
    const arrived = frames.findIndex((view) => view.session === 'A' && view.shown !== null);
    t.diagnostic(`A shown in frame ${arrived + 1}`);
    assert.ok(arrived >= 0, 'A is shown');
    assert.ok(
      frames[arrived].shown.some((entry) => entry.startsWith(`${key}@`)),
      `${key} is in view`
    );
    assertNoFrameMountedUnshown(frames, key, `opened ${how}`);
  });
}

// A wait past the delay shows the spinner: session-switch-reveal.slow.test.mjs.
test("a switch that lands before the spinner's delay never shows it", async (t) => {
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
  await p.act(() => {
    for (const id of ['A', 'B', 'C']) window.rig.core.seed(id, 12, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  // Back to A, kept mounted with its rows: every frame paints rows, no cover.
  const warm = paneFrames(await p.frames(open('A'), { count: 8 }));
  assertPainted(warm, 'a warm switch');
  assert.ok(
    warm.every((frame) => !frame.cover),
    'a warm switch shows no cover'
  );
  // C, never read: A stays as it was until C's lane lands a few frames later; no cover, no spinner.
  await p.run(() => window.rig.core.hold());
  const cold = paneFrames(await p.frames(open('C'), { count: 12, at: { 6: ({ core }) => core.release() } }));
  assertPainted(cold, 'a cold switch that lands before the delay');
  assert.ok(
    cold.every((frame) => !frame.cover && (frame.session === 'A' || frame.session === 'C')),
    `every frame shows A or C, uncovered (${cold.map(describe).join('; ')})`
  );
  assert.ok(cold.at(-1).session === 'C' && cold.at(-1).shown !== null, `C is shown (${describe(cold.at(-1))})`);
});

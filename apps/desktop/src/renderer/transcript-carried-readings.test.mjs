// What a pane reads of its transcript on every event is carried on from the list before; through sessions that change the
// ways a session's do, each reading is the one made of the whole list (test-support/whole-list-readings.mjs).
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>' });

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
const { handoffLinesAt, taskReportHidden, taskWaitEndedAt, taskWaitPromptAt } = await import('./agent-chat-place.ts');
const { useComposerUserMessages } = await import('./conversation-pane-user-messages.ts');
const { createTurnIndexer, turnOf: carriedTurnOf } = await import('./conversation-turn-index.ts');
const { noteCarried, sharedPrefix } = await import('./list-carry.ts');
const { mergeStoredPrompts, navPrompts, promptAtRow, rowOfPrompt, sameNavPrompts } = await import(
  './prompt-nav-model.ts'
);
const { transcriptTurnKeys } = await import('./renderer-logic.mjs');
const { useLiveArrivals } = await import('./transcript-list-arrivals.ts');
const { transcriptVariantsChangedBefore } = await import('./transcript-list-estimates.ts');
const { useLeavingRows } = await import('./transcript-list-leaving-rows.ts');
const { appendLiveTranscriptRows, createSettledProjector, submissionIdentity } = await import('./transcript-rows.ts');
const { joinedTurnLoop, loopSettlementsKey, sameTurnLoop, turnLoopEndOf, turnLoopOf } = await import('./turn-loop.ts');
const { withWorkerOpens } = await import('./visualize-card-model.ts');
const whole = await import('./test-support/whole-list-readings.mjs');

function randomOf(seed) {
  let state = seed;
  const next = () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 0x100000000;
  };
  const int = (count) => Math.floor(next() * count);
  return { next, int, pick: (list) => list[int(list.length)], chance: (odds) => next() < odds };
}

const AGENTS = ['agent-a', 'agent-b', 'agent-c'];

/** One session's items, changed a step at a time: turns that run, end, are stopped and tried again, prompts steered in,
 *  agents handed work that report on it, calls withdrawn, older pages, a window that lets its oldest rows go, an undo and a
 *  compaction. `opening`: its first turns, which hand work off and take prompts in before they have a reply. */
function sessionOf(random, prefix, opening = false) {
  let serial = 0;
  const id = (kind) => `${prefix}${kind}${++serial}`;
  const sends = [];
  let loop = 1;
  const prompt = (extra = {}) => {
    const key = id('u');
    const item = { id: key, kind: 'user', text: random.chance(0.05) ? ' ' : `prompt ${serial}`, at: serial, ...extra };
    return random.chance(0.9) ? setHistoryPositions(item, `pos-${key}`, `pos-${key}`) : item;
  };
  const tool = (extra) => ({ id: id('t'), kind: 'tool', name: 'read', args: {}, startedAt: serial, ...extra });
  const send = () => {
    const sessionId = random.pick(AGENTS);
    if (random.chance(0.2)) {
      const result = JSON.stringify({ session_id: sessionId, title: 'Task' });
      return tool({ name: 'session', args: { action: 'create', prompt: 'x' }, result });
    }
    const sendId = random.chance(0.75) ? id('send') : '';
    if (sendId) sends.push([sessionId, sendId]);
    const result = JSON.stringify({ accepted: true, ...(sendId ? { sendId } : {}) });
    return tool({ name: 'session', args: { action: 'send', session_id: sessionId, prompt: 'x' }, result });
  };
  const report = () => {
    const status = random.pick(['working', 'working', 'started', 'blocked', 'blocked', 'completed', 'failed']);
    const [sessionId, sendId] =
      sends.length > 0 && random.chance(0.6) ? random.pick(sends) : [random.pick(AGENTS), undefined];
    const others = sends.filter(([other]) => other === sessionId).slice(-2);
    const routine = {
      kind: 'task',
      status,
      ...(random.chance(0.95) ? { sessionId } : {}),
      ...(status === 'working' ? { line: `line ${serial}` } : {}),
      ...(sendId ? { sendId } : {}),
      ...(sendId && random.chance(0.3) ? { sendIds: others.map(([, other]) => other) } : {}),
    };
    return { id: id('n'), kind: 'notice', text: 'report', routine, at: serial };
  };
  const end = () => {
    const closes = random.chance(0.6);
    const startedAt = loop;
    if (closes) loop += 1;
    return {
      id: id('d'),
      kind: 'turndone',
      status: random.pick(['completed', 'completed', 'completed', 'cancelled', 'failed']),
      ...(random.chance(0.85) ? { loopStartedAt: startedAt } : {}),
      ...(closes && random.chance(0.7) ? { loopSettledAt: serial } : {}),
    };
  };
  const workerOpen = () =>
    tool({
      name: 'visualize',
      args: { action: 'open', input: { targets: ['a.html'] } },
      openedBy: { tabs: [{ id: 'v1', target: 'a.html' }], launchCallId: random.pick(['call-1', 'call-2']) },
    });
  const make = () => {
    const roll = random.next();
    if (opening) {
      if (roll < 0.2) return prompt({ steered: true });
      if (roll < 0.55) return send();
      if (roll < 0.65) return report();
      if (roll < 0.85) return tool({ result: 'ok', completedAt: serial });
      return { id: id('a'), kind: 'assistant', text: 'reply', at: serial };
    }
    if (roll < 0.09) return prompt();
    if (roll < 0.15) return prompt({ steered: true });
    if (roll < 0.3) return { id: id('a'), kind: 'assistant', text: random.chance(0.1) ? '' : 'reply', at: serial };
    if (roll < 0.45) return send();
    if (roll < 0.65) return report();
    if (roll < 0.8) return tool(random.chance(0.6) ? { result: 'ok', completedAt: serial } : { provisional: true });
    if (roll < 0.83) return tool({ callId: random.pick(['call-1', 'call-2']) });
    if (roll < 0.86) return workerOpen();
    if (roll < 0.88)
      return { id: id('l'), kind: 'loopdone', loopStartedAt: 1 + random.int(loop), loopSettledAt: serial };
    if (roll < 0.9) return { id: id('s'), kind: 'statusdone', status: 'compacted' };
    return end();
  };
  const change = (item) => {
    if (item.kind === 'tool') return { ...item, provisional: undefined, result: item.result ?? 'done' };
    if (item.kind === 'notice') return { ...item, routine: { ...item.routine, status: 'completed' } };
    const text = `${item.text ?? ''} (again)`;
    return item.kind === 'user' ? setHistoryPositions({ ...item, text }, `pos-${item.id}`, '') : { ...item, text };
  };
  const several = (count, one) => Array.from({ length: 1 + random.int(count) }, one);
  let items = opening ? [prompt()] : [];
  return {
    step() {
      const roll = random.next();
      if (items.length < 4 || roll < 0.55) items = [...items, ...several(3, make)];
      else if (roll < 0.72) {
        const at = Math.max(0, items.length - 1 - random.int(random.chance(0.8) ? 4 : items.length));
        items = [...items.slice(0, at), change(items[at]), ...items.slice(at + 1)];
      } else if (roll < 0.78 && items.at(-1).provisional) items = items.slice(0, -1);
      else if (roll < 0.81) {
        const stopped = { id: id('d'), kind: 'turndone', status: 'cancelled', loopStartedAt: loop };
        items = [...items, stopped, prompt({ text: 'again' })];
      } else if (roll < 0.85) items = [...several(12, make), ...items];
      else if (roll < 0.88) items = items.slice(random.int(Math.ceil(items.length / 3)));
      else if (roll < 0.91) items = items.slice(0, items.length - random.int(Math.ceil(items.length / 2)));
      else if (roll < 0.93) {
        const upTo = random.int(items.length);
        const divider = { id: id('s'), kind: 'statusdone', status: 'compacted' };
        items = [...items.map((item, at) => (at < upTo ? { ...item, archived: true } : item)), divider];
      } else if (roll < 0.97) {
        const at = random.int(items.length + 1);
        items = random.chance(0.5) ? [...items.slice(0, at), make(), ...items.slice(at)] : items.toSpliced(at, 1);
      } else items = items.slice();
      return items;
    },
    prompt,
    items: () => items,
  };
}

/** The pane's lists, frame by frame: the items as the lane hands them over, and the rows made of them. */
function paneOf(random, opening = false) {
  const sessions = { s1: sessionOf(random, 'x', opening), s2: sessionOf(random, 'y', opening) };
  const projectors = { s1: createSettledProjector(), s2: createSettledProjector() };
  const lanes = {};
  let session = 's1';
  let shown;
  let queued = [];
  let live = null;
  return () => {
    if (random.chance(0.03)) session = session === 's1' ? 's2' : 's1';
    const source = sessions[session];
    const items = random.chance(0.85) || source.items().length === 0 ? source.step() : source.items();
    const lane = lanes[session];
    if (lane && lane !== items && random.chance(0.85)) noteCarried(items, lane, sharedPrefix(items, lane));
    lanes[session] = items;
    if (random.chance(0.15)) queued = [...queued, source.prompt({ steer: random.pick(['pending', 'sending']) })];
    if (random.chance(0.2)) queued = queued.slice(1);
    if (random.chance(0.4)) {
      live = random.chance(opening ? 0.1 : 0.6)
        ? { id: `live-${session}`, kind: 'assistant', text: 'streaming', streaming: true, at: random.int(1e6) }
        : null;
    }
    const settled = projectors[session].project({
      sessionKey: session,
      items,
      turnKeys: transcriptTurnKeys(items),
      failedTurns: new Set(),
    });
    const thinking = random.chance(opening ? 0.15 : 0.6);
    const input = {
      sessionKey: session,
      settled,
      steerItems: queued,
      liveItem: live,
      thinking,
      room: !thinking && random.chance(0.4),
      closing: random.chance(0.1),
      turnRunning: random.chance(0.6),
    };
    const prior = shown;
    shown = appendLiveTranscriptRows({ ...input, prior });
    return { items, session, rows: shown, prior, input };
  };
}

/** A component that hands what `read` answers of its props to the test. */
async function probe(t, read) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let seen;
  let renders = 0;
  function Probe({ value }) {
    renders += 1;
    seen = read(value);
    return null;
  }
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return {
    async show(value) {
      await act(async () => root.render(React.createElement(Probe, { value })));
      return seen;
    },
    seen: () => seen,
    renders: () => renders,
  };
}

/** What the rows say of hand-offs and reports is what the whole list says; answers the latter. */
function assertHandoffs(rows, where) {
  const handoffs = whole.wholeHandoffs(rows);
  for (const at of rows.keys()) {
    assert.deepEqual(handoffLinesAt(rows, at), handoffs.lines.get(at) ?? [], `lines of row ${at}, ${where}`);
    assert.equal(taskReportHidden(rows, at), handoffs.hiddenReports.has(at), `hidden report ${at}, ${where}`);
    assert.equal(taskWaitEndedAt(rows, at), handoffs.waitEnded.get(at), `ended wait ${at}, ${where}`);
    assert.equal(taskWaitPromptAt(rows, at), handoffs.waitPrompts.has(at), `question card ${at}, ${where}`);
  }
  return handoffs;
}

const SEEDS = [2, 11, 58, 733, 2026];
const FRAMES = 260;

for (const seed of SEEDS)
  test(`hand-offs, turn loops, cards, prompts and the run's band are those of the whole list, session ${seed}`, () => {
    const random = randomOf(seed);
    const frame = paneOf(random);
    let lined = 0;
    let heldPrompts = [];
    for (let step = 0; step < FRAMES; step += 1) {
      const { items, rows, prior, input } = frame();
      const where = `frame ${step} (${rows.length} rows)`;

      const handoffs = assertHandoffs(rows, where);
      lined += handoffs.lines.size;
      if (prior) {
        const before = whole.wholeHandoffs(prior);
        const kept = sharedPrefix(rows, prior);
        const variant = (read, at) => `${read.lines.get(at)?.length ?? 0}:${read.hiddenReports.has(at)}`;
        const moved = rows.findIndex((_, at) => at < kept && variant(before, at) !== variant(handoffs, at));
        assert.equal(transcriptVariantsChangedBefore(rows, prior, kept), moved < 0 ? kept : moved, `moved, ${where}`);
      }

      const startedAt = random.int(8);
      const open = random.chance(0.6)
        ? { startedAt: 1 + random.int(8), agents: random.int(2), shells: random.int(2) }
        : null;
      const liveLoop = { runningStartedAt: startedAt, open };
      const loop = turnLoopOf(items, liveLoop);
      const ends = whole.wholeTurnLoopEnds(items, liveLoop);
      for (const item of items) {
        const expected = item.kind === 'turndone' && item.id ? ends.get(String(item.id)) : undefined;
        assert.deepEqual(turnLoopEndOf(loop, item), expected, `loop of ${item.id}, ${where}`);
      }
      const stretch = items.slice(0, random.int(items.length));
      const joined = joinedTurnLoop(turnLoopOf(stretch, liveLoop), loop);
      const joinedEnds = new Map([...whole.wholeTurnLoopEnds(stretch, liveLoop), ...ends]);
      for (const [id, end] of joinedEnds) {
        assert.deepEqual(turnLoopEndOf(joined, { kind: 'turndone', id }), end, `joined loop of ${id}, ${where}`);
      }
      const idle = turnLoopOf(items, { runningStartedAt: 0, open: null });
      const idleEnds = whole.wholeTurnLoopEnds(items, { runningStartedAt: 0, open: null });
      const settlements = (all) => [...all].filter(([, end]) => end.settledAt && !end.continues);
      assert.equal(
        loopSettlementsKey(loop) === loopSettlementsKey(idle),
        JSON.stringify(settlements(ends)) === JSON.stringify(settlements(idleEnds)),
        `settlements, ${where}`
      );
      assert.equal(
        sameTurnLoop(loop, idle),
        JSON.stringify([...ends]) === JSON.stringify([...idleEnds]),
        `same loops, ${where}`
      );

      const { turnOf } = createTurnIndexer();
      for (const turnKey of new Set(rows.map((row) => row.turnKey))) {
        const toolItems = turnOf(rows, turnKey)?.toolItems() ?? [];
        assert.deepEqual(
          withWorkerOpens(toolItems, items),
          whole.wholeWorkerOpens(toolItems, items),
          `cards, ${where}`
        );
      }

      const band = rows.at(-1);
      if (band?._tag === 'Thinking') {
        // With no list before it, the band is named by the turn its run began under.
        const fresh = appendLiveTranscriptRows(input);
        const active = input.steerItems.length ? appendLiveTranscriptRows({ ...input, steerItems: [] }) : fresh;
        const above = fresh.slice(0, fresh.at(-2)?._tag === 'TurnGap' ? -2 : -1);
        const run = whole.wholeRunTurnKey(above, active.at(-1).turnKey);
        assert.equal(fresh.at(-1).key, `${input.sessionKey}:thinking:${submissionIdentity(run)}`, `band, ${where}`);
      }

      const prompts = navPrompts(rows);
      const wholePrompts = navPrompts(rows.slice());
      const facts = (list) => list.map(({ key, rowIndex, position, label }) => ({ key, rowIndex, position, label }));
      assert.deepEqual(facts(prompts), facts(wholePrompts), `prompts, ${where}`);
      const stored = prompts.filter((prompt) => prompt.position && !prompt.key.includes('7'));
      const listed = mergeStoredPrompts(
        prompts,
        [{ position: 'older' }, ...stored].map(({ position }) => ({ position, text: 'stored' }))
      );
      for (const at of [-1, 0, random.int(rows.length), rows.length, Number.POSITIVE_INFINITY]) {
        const liveEnd = random.chance(0.5);
        assert.equal(
          promptAtRow(listed, at, liveEnd),
          whole.wholePromptAtRow(listed, at, liveEnd),
          `at ${at}, ${where}`
        );
      }
      const looked = [...listed.slice(-3), ...heldPrompts.slice(-3), random.pick(listed)];
      for (const prompt of looked) {
        const last = random.int(rows.length);
        assert.equal(rowOfPrompt(rows, prompt, last), whole.wholeRowOfPrompt(rows, prompt), `row, ${where}`);
      }
      const sameEach =
        heldPrompts.length === prompts.length &&
        heldPrompts.every((prompt, at) => {
          const other = prompts[at];
          return (
            prompt === other ||
            (prompt.position !== undefined && JSON.stringify(facts([prompt])) === JSON.stringify(facts([other])))
          );
        });
      assert.equal(sameNavPrompts(heldPrompts, prompts), sameEach, `same prompts, ${where}`);
      heldPrompts = prompts;
    }
    assert.ok(lined > 100, 'the session painted hand-off lines');
  });

test('hand-offs made before any reply or band go to the one a prompt taken in brings', () => {
  let reached = 0;
  for (let seed = 1; seed <= 400; seed += 1) {
    const frame = paneOf(randomOf(seed), true);
    let before;
    for (let step = 0; step < 10; step += 1) {
      const { rows, prior } = frame();
      const handoffs = assertHandoffs(rows, `session ${seed}, frame ${step}`);
      const anchors = rows.some((row) => row._tag === 'Thinking' || row.item?.kind === 'assistant');
      const kept = prior ? sharedPrefix(rows, prior) : 0;
      // A turn none of whose own rows changed, with its line in another's row now.
      const moved = [...(before?.lines.keys() ?? [])].some(
        (at) =>
          rows[at] === prior[at] &&
          !handoffs.lines.has(at) &&
          !rows.some((row, n) => n >= kept && row.turnKey === rows[at]?.turnKey)
      );
      if (before && !before.anchors && anchors && moved) reached += 1;
      before = { lines: handoffs.lines, anchors };
    }
  }
  assert.ok(reached > 20, `the order came up ${reached} times`);
});

test('a gap that opens a turn shown before is known by the key it had there', async (t) => {
  const model = { rows: [], indexOfKey: (key) => model.rows.findLastIndex((row) => row.key === key) };
  const pane = await probe(t, (rows) => {
    model.rows = rows;
    return [...useLiveArrivals(model, rows, 's', false).arrivalsRef.current];
  });
  const reply = (key) => ({ _tag: 'AssistantPart', key, turnKey: 't', item: { kind: 'assistant', id: key } });
  const gap = () => ({ _tag: 'TurnGap', key: 'gap', turnKey: 't' });
  const queued = { _tag: 'UserMessage', key: 'q', turnKey: 't', item: { kind: 'user', id: 'q', steer: 'pending' } };
  const before = [reply('a'), gap(), reply('b')];
  const after = [...before, gap(), queued];
  await pane.show(before);
  assert.deepEqual(await pane.show(after), ['q']);
  assert.deepEqual(whole.wholeArrivals({ rows: before, sessionKey: 's' }, after, 's'), ['q']);
});

for (const seed of SEEDS)
  test(`leaving rows, arriving rows and the composer's prompts are those of the whole list, session ${seed}`, async (t) => {
    const random = randomOf(seed);
    const frame = paneOf(random);
    const leavingWhole = whole.wholeLeavingRows();
    const model = { rows: [], indexOfKey: (key) => model.rows.findLastIndex((row) => row.key === key) };
    const pane = await probe(t, ({ rows, items, session }) => {
      const drawn = useLeavingRows(rows, session);
      model.rows = drawn.rows;
      const { arrivalsRef } = useLiveArrivals(model, drawn.rows, session, false);
      return { ...drawn, arrived: [...arrivalsRef.current], messages: useComposerUserMessages(items) };
    });
    let committed = null;
    let left = 0;
    let arrived = 0;
    for (let step = 0; step < FRAMES; step += 1) {
      const shown = frame();
      const where = `frame ${step} (${shown.rows.length} rows)`;
      const before = pane.renders();
      const seen = await pane.show(shown);
      assert.equal(pane.renders(), before + 1, `drawn once, ${where}`);
      leavingWhole.show(shown.rows, shown.session);
      const expected = leavingWhole.drawn();
      assert.deepEqual([...seen.leaving], expected.leaving, `leaving, ${where}`);
      assert.deepEqual(
        seen.rows.map((row) => row.key),
        expected.rows.map((row) => row.key),
        `drawn, ${where}`
      );
      assert.ok(
        seen.rows.every((row, at) => row === expected.rows[at]),
        `the very rows, ${where}`
      );
      const news = committed ? whole.wholeArrivals(committed, seen.rows, shown.session) : [];
      assert.deepEqual(seen.arrived, news, `arrivals, ${where}`);
      assert.deepEqual(seen.messages, whole.wholeComposerMessages(shown.items), `prompts, ${where}`);
      assertHandoffs(seen.rows, `drawn, ${where}`);
      const { turnOf } = createTurnIndexer();
      const ofTurn = (turn) => turn && [turn.key, turn.lastRow, turn.cardOwnerRow, turn.trailing, turn.running];
      for (const turnKey of new Set(seen.rows.map((row) => row.turnKey))) {
        assert.deepEqual(
          ofTurn(carriedTurnOf(seen.rows, turnKey)),
          ofTurn(turnOf(seen.rows.slice(), turnKey)),
          `turn ${turnKey}, ${where}`
        );
      }
      left += expected.leaving.length;
      arrived += news.length;
      if (expected.leaving.length > 0 && random.chance(0.5)) {
        const key = random.pick(expected.leaving);
        await act(async () => seen.leave(key));
        leavingWhole.leave(key);
        assert.deepEqual(
          pane.seen().rows.map((row) => row.key),
          leavingWhole.drawn().rows.map((row) => row.key),
          `once ${key} was let go, ${where}`
        );
      }
      committed = { rows: pane.seen().rows, sessionKey: shown.session };
    }
    assert.ok(left > 10 && arrived > 50, `rows left (${left}) and arrived (${arrived})`);
  });

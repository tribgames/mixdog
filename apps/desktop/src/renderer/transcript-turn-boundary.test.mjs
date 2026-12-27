// What stands around a turn's end, as the pane mounts it: the rows, the changed-files card and the reads the card makes.
import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { assertSteadyFrames, mountTranscriptPane } from './test-support/transcript-pane.mjs';
import { turnOf } from './conversation-turn-index.ts';
import { isRowVisuallyStreaming } from './transcript-row.tsx';

const settle = (ms = 20) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));

const prompt = { kind: 'user', id: 'prompt', text: 'Change a file', at: 1_000 };
const reply = { kind: 'assistant', id: 'reply', text: 'Changed it.', at: 4_000 };
const done = {
  kind: 'turndone',
  id: 'done',
  status: 'done',
  verb: 'Completed',
  checkpointId: 'cp',
  finalAssistantId: 'reply',
  elapsedMs: 3_000,
  at: 4_000,
};

/** The shared pane with its turn's changes record unsealed: pending, as the core answers while the turn holds it. */
async function mountPane(t) {
  const view = await mountTranscriptPane(t);
  view.sealed = false;
  return view;
}

test('a wake with no prompt keeps the finished turn’s card while its reply streams', async (t) => {
  const view = await mountPane(t);
  view.sealed = true;
  await view.render({ items: [prompt, reply, done], busy: false });
  assert.ok(view.card());
  const finishedTurn = view.rows.find((row) => row._tag === 'AssistantPart').turnKey;
  // A task report starts a turn whose kickoff is hidden: the first thing of it is a reply still arriving.
  const arriving = { kind: 'assistant', id: 'wake-reply', text: 'The worker is done.', streaming: true, at: 9_100 };
  await view.render({ items: [prompt, reply, done], busy: true, liveItem: arriving, activityAt: 9_000 });
  assert.deepEqual(view.tags(), ['UserMessage', 'AssistantPart', 'TurnGap', 'AssistantPart', 'Thinking']);
  assert.equal(turnOf(view.rows, finishedTurn).running, false, 'the finished turn is not running again');
  assert.notEqual(view.rows.at(-1).turnKey, finishedTurn);
  assert.ok(view.card(), 'its card stays mounted');
  assert.equal(view.reads, 1, 'and is not read again');
});

/** The finished turn as a wake leaves it: its rows, not running, with its card mounted and read once. */
function assertFinishedTurnStands(view, finishedTurn, when) {
  assert.equal(turnOf(view.rows, finishedTurn).running, false, `${when}: the finished turn is not running again`);
  const first = view.rows.findIndex((row) => row.turnKey !== finishedTurn);
  assert.equal(view.rows[first]._tag, 'TurnGap', `${when}: a gap follows the finished turn`);
  assert.ok(
    view.rows.slice(first).every((row) => row.turnKey !== finishedTurn),
    `${when}: nothing after it takes its key`
  );
  assert.ok(view.card(), `${when}: its card stays mounted`);
  assert.equal(view.reads, 1, `${when}: and is not read again`);
}

test('an end that names a reply still arriving closes no earlier reply of its turn', async (t) => {
  const view = await mountPane(t);
  const first = { kind: 'assistant', id: 'first', text: 'I will check.', at: 1_500 };
  const tool = {
    kind: 'tool',
    id: 'tool',
    name: 'read',
    args: { file_path: 'a.ts' },
    result: 'ok',
    completedAt: 2_000,
  };
  const arriving = { ...reply, streaming: true };
  await view.render({ items: [prompt, first, tool], busy: true, liveItem: arriving, activityAt: 1_000 });
  const footers = () => view.rows.filter((row) => row.completion).map((row) => row.item.id);
  assert.deepEqual(footers(), []);
  // The end names the final reply, which has not settled: the first reply does not take its footer.
  await view.render({ items: [prompt, first, tool, done], busy: true, liveItem: arriving, activityAt: 1_000 });
  assert.deepEqual(footers(), [], 'no footer above the tool');
  assert.equal(view.rows.at(-1)._tag, 'Thinking');
  await view.render({ items: [prompt, first, tool, done, reply], busy: false });
  assert.deepEqual(footers(), ['reply']);
});

test('a reply that settles after the end that names it stays in its turn, under its footer', async (t) => {
  const view = await mountPane(t);
  const shape = () => view.rows.map((row) => [row._tag, row.turnKey, Boolean(row.completion)]);
  // The turn with its end settled before its reply, the session still winding down.
  await view.render({ items: [prompt, done, reply], busy: true, activityAt: 1_000 });
  const late = shape();
  assert.deepEqual(
    view.tags(),
    ['UserMessage', 'AssistantPart', 'Thinking'],
    'no gap above the reply; the band keeps the place of the footer held with the card'
  );
  assert.equal(view.document.querySelector('.response-footer'), null, 'the footer waits with the card');
  assert.equal(late[1][2], true, 'the reply carries the end as its footer');
  assert.equal(view.reads, 0, 'the card still waits for idle');
  // The same turn in order reads the same.
  await view.render({ items: [prompt, reply, done], busy: true, activityAt: 1_000 });
  assert.deepEqual(shape(), late);
});

test('a message sent during a streaming wake leaves its reply out of the finished turn', async (t) => {
  const view = await mountPane(t);
  view.sealed = true;
  await view.render({ items: [prompt, reply, done], busy: false });
  const finishedTurn = view.rows.find((row) => row._tag === 'AssistantPart').turnKey;
  const arriving = { kind: 'assistant', id: 'wake-reply', text: 'The worker is done.', streaming: true, at: 9_100 };
  const wake = { items: [prompt, reply, done], busy: true, liveItem: arriving, activityAt: 9_000 };
  await view.render(wake);
  const liveBefore = view.rows.find((row) => row.live);
  await view.render({ ...wake, steerItems: [{ kind: 'user', id: 'steer', text: 'Also check the tests', at: 9_200 }] });
  assertFinishedTurnStands(view, finishedTurn, 'a steer pending');
  const live = view.rows.findIndex((row) => row.live);
  assert.equal(view.rows[live - 1]._tag, 'TurnGap', 'the gap above the reply stands');
  assert.equal(view.rows[live].turnKey, liveBefore.turnKey, 'the reply keeps its turn');
  assert.deepEqual(
    view.rows
      .slice(live + 1)
      .map((row) => row._tag)
      .filter((tag) => tag !== 'TurnGap'),
    ['UserMessage', 'Thinking']
  );
});

test('late-settled named reply after d1 does not erase d1 or cp1 card while a2 (cp2) streams', async (t) => {
  const view = await mountTranscriptPane(t);
  view.files = (cp) =>
    cp === 'cp-late-1'
      ? [{ path: 'src/first.ts', status: 'M', additions: 3, deletions: 1, state: 'applied', revertable: true }]
      : [{ path: 'src/second.ts', status: 'A', additions: 7, deletions: 0, state: 'applied', revertable: true }];

  const p1 = { kind: 'user', id: 'u-late', checkpointId: 'cp-late-1', text: 'Run task', at: 1_000 };
  const d1 = {
    kind: 'turndone',
    id: 'd-late-1',
    status: 'done',
    verb: 'Completed',
    attemptId: 'att-late-1',
    turnId: 'turn-late-1',
    checkpointId: 'cp-late-1',
    finalAssistantId: 'a-late-1',
    at: 1_250,
  };
  const a1 = {
    kind: 'assistant',
    id: 'a-late-1',
    attemptId: 'att-late-1',
    turnId: 'turn-late-1',
    text: 'First attempt done.',
    at: 1_260,
  };
  const a2Live = {
    kind: 'assistant',
    id: 'a-late-2',
    attemptId: 'att-late-2',
    turnId: 'turn-late-2',
    text: 'Second attempt streaming...',
    streaming: true,
    at: 1_400,
  };
  const a2 = {
    kind: 'assistant',
    id: 'a-late-2',
    attemptId: 'att-late-2',
    turnId: 'turn-late-2',
    text: 'Second attempt done.',
    at: 1_450,
  };
  const d2 = {
    kind: 'turndone',
    id: 'd-late-2',
    status: 'done',
    verb: 'Completed',
    attemptId: 'att-late-2',
    turnId: 'turn-late-2',
    checkpointId: 'cp-late-2',
    finalAssistantId: 'a-late-2',
    at: 1_500,
  };

  // Frame 1: d1 settles before its own named reply a1, while a2 streams immediately with no idle frame.
  await view.render({ items: [p1, d1, a1], busy: true, liveItem: a2Live, activityAt: 1_000 });
  assert.ok(
    view.rows.find((row) => row.key === 's1:a-late-1')?.completion,
    'frame 1: d1 stays intact when its own named reply a1 sits after d1 while a2 streams'
  );
  assert.equal(view.cards(), 1, 'frame 1: cp1 card is visible while a2 streams');
  assert.ok(
    view.document
      .querySelector('[data-row-key="s1:a-late-1"] .turn-changes-card')
      ?.textContent?.includes('src/first.ts'),
    'frame 1: a1 owns cp1 card'
  );

  // Frame 2: a2 settles while session stays busy.
  await view.render({ items: [p1, d1, a1, a2], busy: true, activityAt: 1_000 });
  assert.ok(view.rows.find((row) => row.key === 's1:a-late-1')?.completion, 'frame 2: d1 stays intact');
  assert.equal(view.cards(), 1, 'frame 2: cp1 card stays visible');
  assert.ok(
    view.document
      .querySelector('[data-row-key="s1:a-late-1"] .turn-changes-card')
      ?.textContent?.includes('src/first.ts'),
    'frame 2: a1 still owns cp1 card'
  );

  // Frame 3: d2 arrives while still busy -> cp1 stays visible, cp2 waits for idle.
  await view.render({ items: [p1, d1, a1, a2, d2], busy: true, activityAt: 1_000 });
  assert.equal(view.cards(), 1, 'frame 3: cp1 card stays visible while cp2 winds down');
  assert.ok(
    view.document.querySelector('[data-row-key="s1:a-late-1"] .turn-changes-card'),
    'frame 3: a1 still owns cp1'
  );

  // Frame 4: idle -> both cp1 and cp2 cards are pinned.
  await view.render({ items: [p1, d1, a1, a2, d2], busy: false });
  assert.equal(view.cards(), 2, 'frame 4: both cp1 and cp2 cards render at idle');
  assert.ok(
    view.document
      .querySelector('[data-row-key="s1:a-late-1"] .turn-changes-card')
      ?.textContent?.includes('src/first.ts'),
    'frame 4: a1 keeps cp1'
  );
  assert.ok(
    view.document
      .querySelector('[data-row-key="s1:a-late-2"] .turn-changes-card')
      ?.textContent?.includes('src/second.ts'),
    'frame 4: a2 keeps cp2'
  );
});

const contentOrder = (view) =>
  view.rows
    .filter((row) => row._tag === 'AssistantPart' || row._tag === 'ToolActivity')
    .map((row) => (row._tag === 'AssistantPart' ? String(row.item.id) : 'tools'));

const liveOf = (item, follows) => ({ ...item, streaming: true, follows });

// Only the last row reveals its text paced. A row coming after a text still revealing or still arriving (a call, a newer
// reply, the turn's end, a steered prompt) shows that text whole in the very commit it lands, below it; no frame shows the
// row above or beside text still partly shown, nor leaves it out.
test('a row arriving after a text still revealing shows the text whole at once and the row below it', async (t) => {
  const first = 'Let me check the files. ';
  const said = first + Array.from({ length: 10 }, (_, i) => `Sentence ${i + 1} says what comes next.`).join(' ');
  const text = { kind: 'assistant', id: 'say', text: said, at: 2_000 };
  const call = {
    kind: 'tool',
    id: 'call:c1',
    name: 'shell',
    args: { command: 'ls' },
    startedAt: 2_100,
    result: 'a.ts',
  };
  const steered = { kind: 'user', id: 'steer', text: 'Also look at the tests', at: 2_200, steered: true };
  const end = { kind: 'turndone', id: 'end', status: 'done', verb: 'Completed', at: 2_300 };
  const more = { kind: 'assistant', id: 'more', text: 'There is one file, and it reads well.', at: 2_400 };
  const whole = (view) =>
    view
      .frame()
      .find((row) => row.key === 's1:say')
      ?.text.includes('Sentence 10') ?? false;
  const order = (view) =>
    view.rows
      .filter((row) => row._tag !== 'Thinking' && row._tag !== 'TurnGap' && row.item?.id !== 'prompt')
      .map((row) => (row._tag === 'ToolActivity' ? 'tools' : String(row.item.id)));
  for (const [label, arriving, after, settledFirst = true] of [
    ['a call', { items: [prompt, text, call], busy: true }, ['say', 'tools']],
    [
      'a call while the text still arrives',
      { items: [prompt, call], busy: true, liveItem: liveOf(text, 'prompt') },
      ['say', 'tools'],
      false,
    ],
    ['a newer reply', { items: [prompt, text], busy: true, liveItem: liveOf(more, 'say') }, ['say', 'more']],
    ['the turn’s end after its call', { items: [prompt, text, call, end], busy: false }, ['say', 'tools', 'end']],
    ['a steered prompt', { items: [prompt, text, steered], busy: true }, ['say', 'steer']],
  ]) {
    await t.test(label, async (st) => {
      const view = await mountPane(st);
      // JSDOM defaults `document.hidden` to true, which disables paced text drain.
      Object.defineProperty(view.document, 'hidden', { configurable: true, value: false });
      await view.render({ items: [prompt], busy: true, liveItem: liveOf({ ...text, text: first }, 'prompt') });
      view.renderSync({ items: [prompt], busy: true, liveItem: liveOf(text, 'prompt') });
      // The last row reveals paced, arriving and once settled.
      assert.equal(whole(view), false, `${label}: the text arriving reveals paced`);
      if (settledFirst) {
        view.renderSync({ items: [prompt, text], busy: true });
        assert.equal(isRowVisuallyStreaming('s1:say'), true, `${label}: the settled text, the last row, still reveals`);
        assert.equal(whole(view), false, `${label}: paced`);
      }
      view.renderSync(arriving);
      // The very next commit: the text whole, the row below it.
      const frames = [];
      for (let at = 0; at < 6; at += 1) {
        if (settledFirst)
          assert.equal(isRowVisuallyStreaming('s1:say'), false, `${label}: frame ${at}: the text no longer reveals`);
        assert.equal(whole(view), true, `${label}: frame ${at}: the text shows whole`);
        assert.deepEqual(order(view), after, `${label}: frame ${at}: the row stands below the text`);
        frames.push(view.frame());
        await settle(25);
      }
      assertSteadyFrames(frames);
    });
  }
});

test('text, a call it announces, the call done, then more text: the rows keep their order through the turn and its end', async (t) => {
  const view = await mountPane(t);
  const text = { kind: 'assistant', id: 'say', text: 'Let me check the files.', at: 2_000 };
  const call = { kind: 'tool', id: 'call:c1', name: 'shell', args: { command: 'ls' }, startedAt: 2_100 };
  const finished = { ...call, result: 'a.ts' };
  const more = { kind: 'assistant', id: 'more', text: 'There is one file.', at: 3_000 };
  await view.render({ items: [prompt], busy: true, liveItem: liveOf(text, 'prompt'), activityAt: 1_000 });
  await view.render({ items: [prompt, call], busy: true, liveItem: liveOf(text, 'prompt'), activityAt: 1_000 });
  assert.deepEqual(contentOrder(view), ['say', 'tools']);
  await view.render({ items: [prompt, text, call], busy: true, activityAt: 1_000 });
  assert.deepEqual(contentOrder(view), ['say', 'tools'], 'the settled text stays above the call');
  await view.render({ items: [prompt, text, finished], busy: true, activityAt: 1_000 });
  assert.deepEqual(contentOrder(view), ['say', 'tools'], 'the finished call stays under the text');
  await view.render({
    items: [prompt, text, finished],
    busy: true,
    liveItem: liveOf(more, 'call:c1'),
    activityAt: 1_000,
  });
  assert.deepEqual(contentOrder(view), ['say', 'tools', 'more'], 'the text after the call follows it');
  await view.render({ items: [prompt, text, finished, more], busy: true, activityAt: 1_000 });
  assert.deepEqual(contentOrder(view), ['say', 'tools', 'more']);
  // The turn ends and the window is read again from the store: the reply's record comes before its call.
  const end = { kind: 'turndone', id: 'end', status: 'done', verb: 'Completed', finalAssistantId: 'more', at: 3_500 };
  await view.render({ items: [prompt, text, finished, more, end], busy: false, activityAt: 1_000 });
  assert.deepEqual(contentOrder(view), ['say', 'tools', 'more'], 'the ended turn reads as it did live');
  // What comes after it is placed from where it lands: the rows of the turn before are the rows drawn before.
  const drawn = view.rows.slice(0, view.rows.findIndex((row) => row._tag === 'ToolActivity') + 1);
  const next = { kind: 'user', id: 'next', text: 'And now?', at: 4_000 };
  await view.render({ items: [prompt, text, finished, more, end, next], busy: true, activityAt: 4_000 });
  for (const [at, row] of drawn.entries()) {
    assert.equal(view.rows[at], row, `row ${row.key} is carried, not made again`);
  }
  assertSteadyFrames(view.frames);
});

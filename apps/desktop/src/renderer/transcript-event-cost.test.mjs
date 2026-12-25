// What one event of a conversation (a call that starts or ends, a report, a turn's end) makes a pane read of the transcript
// is what the event added or changed: the entries read are as many over 200 rows as over 5,000.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>' });

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
const { handoffLinesAt } = await import('./agent-chat-place.ts');
const { turnOf } = await import('./conversation-turn-index.ts');
const { useComposerUserMessages } = await import('./conversation-pane-user-messages.ts');
const { noteCarried } = await import('./list-carry.ts');
const { promptAtRow } = await import('./prompt-nav-model.ts');
const { laneUpdateIsUrgent } = await import('./session-lane-store.ts');
const { useActiveRowIndexes } = await import('./transcript-list-active-rows.ts');
const { useLiveArrivals } = await import('./transcript-list-arrivals.ts');
const { TranscriptFlowModel } = await import('./transcript-flow-virtualizer.ts');
const { useLeavingRows } = await import('./transcript-list-leaving-rows.ts');
const { appendLiveTranscriptRows } = await import('./transcript-rows.ts');
const { turnLoopOf } = await import('./turn-loop.ts');
const { withWorkerOpens } = await import('./visualize-card-model.ts');

/** Entries that tell which of them were read. */
function watching() {
  const read = new Set();
  const watch = (entry) => {
    const watched = new Proxy(entry, {
      get(target, field, receiver) {
        read.add(watched);
        return Reflect.get(target, field, receiver);
      },
    });
    return watched;
  };
  return { read, watch };
}

const call = (id, extra) => ({ id, kind: 'tool', name: 'read', args: {}, provisional: true, ...extra });
const prompt = (id, extra) => setHistoryPositions({ id, kind: 'user', text: id, ...extra }, `at-${id}`, `at-${id}`);

/** `count` items in turns of ten: a prompt, calls, a reply and an end, of a loop each two turns share. */
function itemsOf(count, watch) {
  return Array.from({ length: count }, (_, at) => {
    const turn = Math.floor(at / 10);
    const id = `i${at}`;
    if (at % 10 === 0) return watch(prompt(id));
    if (at % 10 === 8) return watch({ id, kind: 'assistant', text: 'reply' });
    if (at % 10 < 8) return watch(call(id));
    return watch({ id, kind: 'turndone', status: 'completed', loopStartedAt: 1 + Math.floor(turn / 2) });
  });
}

/** What each event lands: a call starts, it ends in its place, an agent's report comes, the turn ends. */
const ITEM_EVENTS = [
  ['a call starts', 0, () => call('new')],
  ['the call ends', 1, () => call('new', { provisional: undefined, result: 'ok' })],
  ['a report comes', 0, () => ({ id: 'report', kind: 'notice', text: 'done' })],
  ['the turn ends', 0, () => ({ id: 'end', kind: 'turndone', status: 'completed', loopStartedAt: 1e6 })],
];

const row = (at, tag, extra) => ({ _tag: tag, key: `r${at}`, turnKey: `t${Math.floor(at / 10)}`, ...extra });
const session = (id, args, result) => call(id, { name: 'session', args, result: JSON.stringify(result) });

/** `count` rows in turns of ten, each with a hand-off and the report that ends it. */
function rowsOf(count, watch) {
  return Array.from({ length: count }, (_, at) => {
    const id = `i${at}`;
    const kind = at % 10;
    if (kind === 0) return watch(row(at, 'UserMessage', { item: prompt(id) }));
    if (kind === 1) return watch(row(at, 'ToolActivity', { items: [handOff(id, `send-${at + 1}`)] }));
    if (kind === 2) return watch(row(at, 'AssistantPart', { item: report(id, 'completed', `send-${at}`) }));
    if (kind === 8) return watch(row(at, 'AssistantPart', { item: { id, kind: 'assistant', text: 'reply' } }));
    return watch(row(at, 'ToolActivity', { items: [call(id)] }));
  });
}

function handOff(id, sendId) {
  return session(id, { action: 'send', session_id: 'agent', prompt: 'x' }, { accepted: true, sendId });
}
function report(id, status, sendId) {
  const routine = { kind: 'task', sessionId: 'agent', status, line: 'half way', sendId };
  return { id, kind: 'notice', text: status, routine };
}

/** The same for the rows: the last turn's calls, a hand-off, its progress and its end, and the reply that ends the turn. */
const ROW_EVENTS = [
  ['a call starts', 0, (at) => row(at, 'ToolActivity', { items: [call('new')] })],
  ['the call ends', 1, (at) => row(at, 'ToolActivity', { items: [call('new', { result: 'ok' })] })],
  ['work is handed to an agent', 0, (at) => row(at, 'ToolActivity', { items: [handOff('hand-off', 'send-new')] })],
  ['the agent tells how far it is', 0, (at) => row(at, 'AssistantPart', { item: report('p', 'working', 'send-new') })],
  ['the agent asks', 0, (at) => row(at, 'AssistantPart', { item: report('w', 'blocked', 'send-new') })],
  ['the agent ends', 0, (at) => row(at, 'AssistantPart', { item: report('e', 'completed', 'send-new') })],
  ['a reply lands', 0, (at) => row(at, 'AssistantPart', { item: { id: 'reply', kind: 'assistant', text: 'done' } })],
];

/** How many entries `reading` reads at each event over `count` of them, once it has read the list. */
async function readsPerEvent(count, listOf, events, reading) {
  const { read, watch } = watching();
  let list = listOf(count, watch);
  await reading(list);
  const reads = [];
  for (const [name, replaced, make] of events) {
    const kept = list.length - replaced;
    const next = [...list.slice(0, kept), watch(make(kept))];
    noteCarried(next, list, kept);
    read.clear();
    await reading(next);
    reads.push([name, read.size]);
    list = next;
  }
  return reads;
}

async function assertSameReads(listOf, events, readingOf) {
  const short = await readsPerEvent(200, listOf, events, await readingOf());
  const long = await readsPerEvent(5000, listOf, events, await readingOf());
  assert.deepEqual(long, short);
  for (const [name, count] of long) assert.ok(count <= 8, `${name}: ${count} entries read`);
}

/** A reading made by a component: `read` is a hook over the list. */
async function rendered(t, read) {
  const root = createRoot(document.createElement('main'));
  t.after(() => act(async () => root.unmount()));
  function Probe({ list }) {
    read(list);
    return null;
  }
  return (list) => act(async () => root.render(React.createElement(Probe, { list })));
}

test("a turn's loop: the items an event brings", async () => {
  const live = { runningStartedAt: 0, open: { startedAt: 1, agents: 1, shells: 0 } };
  await assertSameReads(itemsOf, ITEM_EVENTS, () => (items) => turnLoopOf(items, live));
});

test("other sessions' cards: the items an event brings", async () => {
  await assertSameReads(itemsOf, ITEM_EVENTS, () => (items) => withWorkerOpens([call('launch')], items));
});

test("the composer's prompts: the items an event brings and the prompts listed", async (t) => {
  const steered = (count, watch) => [
    ...Array.from({ length: 4 }, (_, at) => watch(prompt(`p${at}`))),
    ...itemsOf(count, watch).map((item) => (item.kind === 'user' ? watch(prompt(item.id, { steered: true })) : item)),
  ];
  await assertSameReads(steered, ITEM_EVENTS, () => rendered(t, useComposerUserMessages));
});

test('whether a frame is shown at once: the places of the items it brings', () => {
  for (const count of [200, 5000]) {
    let looked = 0;
    const lane = (items, prior, kept) => {
      const list = new Proxy(items, {
        get(target, field, receiver) {
          if (typeof field === 'string' && /^\d+$/.test(field)) looked += 1;
          return Reflect.get(target, field, receiver);
        },
      });
      if (prior) noteCarried(list, prior.items, kept);
      return { sessionId: 's', busy: true, items: list };
    };
    let items = itemsOf(count, (item) => item);
    let shown = lane(items);
    const first = lane(items, shown, items.length);
    laneUpdateIsUrgent(shown, first);
    shown = first;
    for (const [name, replaced, make] of ITEM_EVENTS) {
      const kept = items.length - replaced;
      items = [...items.slice(0, kept), make()];
      const next = lane(items, shown, kept);
      looked = 0;
      laneUpdateIsUrgent(shown, next);
      assert.ok(looked <= 8, `${name}, over ${count} items: ${looked} places looked at`);
      shown = next;
    }
  }
});

test('hand-off lines: the rows an event brings and the row their turn goes on under', async () => {
  await assertSameReads(rowsOf, ROW_EVENTS, () => (rows) => handoffLinesAt(rows, 0));
});

test('rows that leave: the rows an event brings, drawn once', async (t) => {
  await assertSameReads(rowsOf, ROW_EVENTS, () => rendered(t, (rows) => useLeavingRows(rows, 's')));
});

test('rows that arrive: the rows an event brings', async (t) => {
  const places = new Map(Array.from({ length: 5100 }, (_, at) => [`r${at}`, at]));
  const model = { indexOfKey: (key) => places.get(key) ?? -1 };
  await assertSameReads(rowsOf, ROW_EVENTS, () => rendered(t, (rows) => useLiveArrivals(model, rows, 's', false)));
});

/** A row that eases out at the end of `count` rows, and the calls that start and end meanwhile and after: how many rows all
 *  that is read of the rows drawn reads at each step. The band's room goes to the call that starts. */
async function readsWhileEasing(t, count, easing) {
  const { read, watch } = watching();
  const model = new TranscriptFlowModel();
  const estimate = () => 40;
  let drawn;
  const show = await rendered(t, (rows) => {
    drawn = useLeavingRows(rows, 's');
    useActiveRowIndexes(drawn.rows);
    model.setRows(drawn.rows, estimate);
    useLiveArrivals(model, drawn.rows, 's', false);
    handoffLinesAt(drawn.rows, 0);
    turnOf(drawn.rows, 't0');
  });
  const reads = [];
  const step = async (name, act) => {
    read.clear();
    await act();
    reads.push([name, read.size]);
  };
  let list = rowsOf(count, watch);
  const change = (replaced, ...rows) => {
    const kept = list.length - replaced;
    const next = [...list.slice(0, kept), ...rows.map(watch)];
    noteCarried(next, list, kept);
    list = next;
    return show(next);
  };
  const started = (id) => row(list.length, 'ToolActivity', { items: [call(id)] });
  const ended = (id) => row(list.length - 1, 'ToolActivity', { items: [call(id, { result: 'ok' })] });
  const keys = easing.map(({ key }) => key);
  await show(list);
  await change(0, ...easing);
  await step('it leaves', () => change(easing.length));
  assert.deepEqual([...drawn.leaving], keys);
  await step('a call starts as it eases', () => change(0, started('c1')));
  await step('the call ends as it eases', () => change(1, ended('c1')));
  await step('another call starts as it eases', () => change(0, started('c2')));
  assert.deepEqual([...drawn.leaving], easing[0]._tag === 'Thinking' ? [] : keys);
  await step('it is gone', () => act(async () => keys.forEach(drawn.leave)));
  assert.equal(drawn.rows, list);
  await step('a call starts after it', () => change(0, started('c3')));
  return reads;
}

const EASING = {
  'a steered prompt': [
    { _tag: 'TurnGap', key: 'gap', turnKey: 'queued' },
    {
      _tag: 'UserMessage',
      key: 'queued',
      turnKey: 'queued',
      item: { id: 'q', kind: 'user', text: 'q', steer: 'sending' },
    },
  ],
  'a withdrawn call': [{ _tag: 'ToolActivity', key: 'withdrawn', turnKey: 'open', items: [call('withdrawn')] }],
  "the band's room": [{ _tag: 'Thinking', key: 'band', turnKey: 'open', active: false }],
};
for (const [name, easing] of Object.entries(EASING)) {
  test(`rows drawn while ${name} eases out: the rows an event brings and the ones that ease`, async (t) => {
    const long = await readsWhileEasing(t, 5000, easing);
    assert.deepEqual(long, await readsWhileEasing(t, 200, easing));
    for (const [step, count] of long) assert.ok(count <= 8, `${step}: ${count} rows read`);
  });
}

test('the rows shown while a turn runs: the settled rows an event brings and the ones the live rows stand under', async () => {
  const live = () => {
    let shown;
    return (rows) => {
      const settled = {
        rows,
        currentTurnKey: 'steered-away',
        previousRowWasUser: false,
        itemCount: rows.length,
        openTurnKey: 'steered-away',
        afterEndTurnKey: '',
        hasSettledItem: () => false,
        hasRowKey: () => false,
        hasGroupKey: () => false,
        groupKeyMemory: { keys: new Map(), leaving: new Set() },
      };
      shown = appendLiveTranscriptRows({ sessionKey: 's', settled, thinking: true, turnRunning: true, prior: shown });
    };
  };
  await assertSameReads(rowsOf, ROW_EVENTS, live);
});

test('the prompt being read as the view scrolls: a step for each halving of the prompts', () => {
  const { read, watch } = watching();
  const prompts = Array.from({ length: 5000 }, (_, at) => watch({ key: `u${at}`, rowIndex: at * 2, label: '' }));
  assert.equal(promptAtRow(prompts, 9000, true), 4500);
  for (const at of [0, 777, 9999, Number.POSITIVE_INFINITY]) {
    read.clear();
    assert.equal(promptAtRow(prompts, at, true), Math.min(Math.floor(at / 2), 4999));
    assert.ok(read.size <= 13, `${read.size} prompts read`);
  }
});

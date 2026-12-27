// What one event of a conversation (a call that starts or ends, a report, a turn's end) makes a pane read of the transcript
// is what the event added or changed: the entries read are as many over 200 rows as over 5,000.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>' });
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
const { noteCarried } = await import('./list-carry.ts');
const { appendLiveTranscriptRows } = await import('./transcript-rows.ts');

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

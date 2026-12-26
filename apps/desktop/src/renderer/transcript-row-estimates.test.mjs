import assert from 'node:assert/strict';
import test from 'node:test';
import {
  createTranscriptRowHeightStore,
  transcriptRowInitialPrior,
  transcriptRowShape,
} from './transcript-row-estimates.ts';
import {
  TRANSCRIPT_BAND_LEAD_PX,
  TRANSCRIPT_COLLAPSED_TOOL_ROW_PX,
  TRANSCRIPT_LIVE_ASSISTANT_ROW_PX,
  TRANSCRIPT_PART_STEP_PX,
  TRANSCRIPT_ROW_ESTIMATE,
  TRANSCRIPT_THINKING_ROW_PX,
} from './transcript-virtual-cache.ts';

const reply = (id, text) => ({
  _tag: 'AssistantPart',
  key: `s:${id}`,
  turnKey: 't',
  item: { id, kind: 'assistant', text },
});
const tools = (id, count) => ({
  _tag: 'ToolActivity',
  key: `s:tools:${id}`,
  turnKey: 't',
  items: Array.from({ length: count }, (_, index) => ({ id: `${id}-${index}`, kind: 'tool' })),
});
const report = (n) => `Steps ${n} done.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\`\`\`js\nconsole.log(${n});\n\`\`\``;

function memoryStorage() {
  const data = new Map();
  return { getItem: (key) => data.get(key) ?? null, setItem: (key, value) => data.set(key, value), data };
}

test('an unknown row starts at the flat estimate', () => {
  const store = createTranscriptRowHeightStore(null);
  assert.equal(store.estimate(reply(1, 'hello'), 400), TRANSCRIPT_ROW_ESTIMATE);
  assert.equal(store.estimate(undefined, 400), TRANSCRIPT_ROW_ESTIMATE);
  assert.equal(store.estimate(reply(1, 'hello'), 0), TRANSCRIPT_ROW_ESTIMATE);
});

test('rows of a measured shape take that shape’s median height', () => {
  const store = createTranscriptRowHeightStore(null);
  store.record(reply(1, report(1)), 411, 264);
  store.record(reply(2, report(5)), 411, 272);
  store.record(reply(3, report(9)), 411, 264);
  store.record(tools(1, 4), 411, 38);
  // Never-measured rows of the same shapes.
  assert.equal(store.estimate(reply(4, report(13)), 411), 264);
  assert.equal(store.estimate(tools(2, 4), 411), 38);
  // Another width is not guessed from them.
  assert.equal(store.estimate(reply(4, report(13)), 1200), TRANSCRIPT_ROW_ESTIMATE);
});

test('a row of a shape not measured yet takes the median height of its kind and length, not the flat estimate', () => {
  const store = createTranscriptRowHeightStore(null);
  store.record(reply(1, report(1)), 411, 264);
  store.record(reply(2, 'a short reply'), 411, 30);
  store.record(reply(3, '- one\n- two'), 411, 34);
  store.record(tools(1, 4), 411, 38);
  // A short reply of another shape, a round of four calls of other kinds: each from the rows of its kind.
  assert.equal(store.estimate(reply(4, '```\nx\n```'), 411), 34);
  const searches = { ...tools(2, 4), items: tools(2, 4).items.map((item) => ({ ...item, kind: 'search' })) };
  assert.equal(store.estimate(searches, 411), 38);
  assert.equal(store.knows(searches, 411), false, 'a kind estimate is still a guess the session may relearn');
  // A reply of a length never measured is not guessed from short or long ones; a single-call tool round takes its deterministic collapsed prior.
  assert.equal(store.estimate(reply(5, 'x'.repeat(600)), 411), TRANSCRIPT_ROW_ESTIMATE);
  assert.equal(store.estimate(tools(3, 1), 411), TRANSCRIPT_COLLAPSED_TOOL_ROW_PX);
});

test('a row remembers its own height, and one row is one shape sample', () => {
  const store = createTranscriptRowHeightStore(null);
  const row = reply(1, report(1));
  for (const size of [100, 120, 140, 160, 300]) store.record(row, 411, size);
  assert.equal(store.estimate(row, 411), 300, 'its own latest height wins');
  // The re-measured row counted once: the shape still holds its first height.
  assert.equal(store.estimate(reply(2, report(2)), 411), 100);
});

test('a row drawn another way is not as tall as it was: its own height is remembered of each way', () => {
  const store = createTranscriptRowHeightStore(null);
  const words = reply(1, report(1));
  const calls = tools(1, 4);
  const ways = [
    [words, 264],
    [{ ...words, inside: true }, 300],
    [calls, 38],
    [{ ...calls, made: true }, 180],
    [{ ...calls, inside: true }, 50],
    [{ ...calls, inside: true, bare: true }, 90],
  ];
  for (const [at, [row, height]] of ways.entries()) {
    assert.equal(store.remembers(row, 411), false, `way ${at} was not drawn yet`);
    store.record(row, 411, height);
  }
  assert.deepEqual(
    ways.map(([row]) => store.estimate(row, 411)),
    ways.map(([, height]) => height)
  );
});

test('heights survive a reload through storage; positional keys do not', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const storage = memoryStorage();
  const first = createTranscriptRowHeightStore(storage);
  first.record(reply(7, report(1)), 411, 264);
  const positional = {
    _tag: 'AssistantPart',
    key: 's:assistant-3',
    turnKey: 't',
    item: { kind: 'assistant', text: 'x' },
  };
  first.record(positional, 411, 500);
  t.mock.timers.tick(2_100);
  const second = createTranscriptRowHeightStore(storage);
  assert.equal(second.estimate(reply(7, report(1)), 411), 264);
  assert.equal(second.estimate(reply(8, report(2)), 411), 264, 'learned shape restored too');
  const stored = JSON.parse(storage.data.get('mixdog.transcript-row-heights.v2'));
  assert.equal(
    stored.keys.some(([key]) => key.endsWith('s:assistant-3')),
    false
  );
});

test('an agent chat learns its hidden tool rounds as 0px; coding estimates stay its own', () => {
  const store = createTranscriptRowHeightStore(null);
  store.record(tools(1, 1), 411, 26);
  store.record(tools(2, 1), 411, 0, 'agent');
  store.record(tools(3, 1), 411, 0, 'agent');
  assert.equal(store.estimate(tools(4, 1), 411, 'agent'), 0, 'a measured 0px row teaches its shape');
  assert.equal(store.knows(tools(4, 1), 411, 'agent'), true);
  assert.equal(store.estimate(tools(3, 1), 411, 'agent'), 0, 'and its own key');
  assert.equal(store.estimate(tools(4, 1), 411), 26, 'coding keeps what coding measured');
  assert.equal(store.estimate(tools(4, 1), 411, 'coding'), 26);
  // An agent chat's bubble never moves a coding reply's median.
  store.record(reply(1, report(1)), 411, 264);
  store.record(reply(2, report(2)), 411, 120, 'agent');
  store.record(reply(3, report(3)), 411, 120, 'agent');
  assert.equal(store.estimate(reply(9, report(9)), 411), 264);
  assert.equal(store.estimate(reply(9, report(9)), 411, 'agent'), 120);
  assert.equal(store.estimate(reply(8, report(8)), 411, 'agent'), 120, "a new reply takes the agent chat's own");
  assert.equal(store.estimate(reply(8, 'ok'), 411, 'agent'), TRANSCRIPT_ROW_ESTIMATE);
});

test('coding heights stored before surfaces existed still restore', () => {
  const storage = memoryStorage();
  storage.setItem(
    'mixdog.transcript-row-heights.v2',
    JSON.stringify({ keys: [['411|s:7', 264]], shapes: [[`416|${transcriptRowShape(reply(7, report(1)))}`, [250]]] })
  );
  const store = createTranscriptRowHeightStore(storage);
  assert.equal(store.estimate(reply(7, report(1)), 411), 264);
  assert.equal(store.estimate(reply(8, report(2)), 411), 250);
  assert.equal(store.estimate(reply(8, report(2)), 411, 'agent'), TRANSCRIPT_ROW_ESTIMATE);
});

test('heights measured under the previous typography are discarded', () => {
  const storage = memoryStorage();
  storage.setItem(
    'mixdog.transcript-row-heights.v1',
    JSON.stringify({ keys: [['411|s:7', 264]], shapes: [[`416|${transcriptRowShape(reply(7, report(1)))}`, [250]]] })
  );
  const store = createTranscriptRowHeightStore(storage);
  assert.equal(store.knows(reply(7, report(1)), 411), false);
  assert.equal(store.estimate(reply(7, report(1)), 411), TRANSCRIPT_ROW_ESTIMATE);
  assert.equal(store.estimate(reply(8, report(2)), 411), TRANSCRIPT_ROW_ESTIMATE);
});

test('shapes separate the features that change a reply’s height', () => {
  assert.notEqual(transcriptRowShape(reply(1, 'short')), transcriptRowShape(reply(2, report(1))));
  assert.notEqual(transcriptRowShape(tools(1, 1)), transcriptRowShape(tools(2, 4)));
  assert.equal(transcriptRowShape(reply(1, report(1))), transcriptRowShape(reply(2, report(7))));
});

test('coding rows get deterministic height priors without 60px overshoot', () => {
  const user = { _tag: 'UserMessage', key: 's:u1', turnKey: 't', item: { id: 'u1', kind: 'user', text: 'hi' } };
  const liveReply = {
    _tag: 'AssistantPart',
    key: 's:live',
    turnKey: 't',
    live: true,
    item: { id: 'live', kind: 'assistant', text: 'Working', streaming: true },
  };
  const thinking = { _tag: 'Thinking', key: 's:think', turnKey: 't', active: true };
  const tool = tools(10, 1);

  assert.equal(transcriptRowInitialPrior([user, thinking], 1, 'coding'), TRANSCRIPT_THINKING_ROW_PX);
  assert.equal(
    transcriptRowInitialPrior([user, liveReply, thinking], 2, 'coding'),
    TRANSCRIPT_THINKING_ROW_PX + TRANSCRIPT_BAND_LEAD_PX
  );
  assert.equal(transcriptRowInitialPrior([user, liveReply], 1, 'coding'), TRANSCRIPT_LIVE_ASSISTANT_ROW_PX);
  assert.equal(
    transcriptRowInitialPrior([user, tool, liveReply], 2, 'coding'),
    TRANSCRIPT_LIVE_ASSISTANT_ROW_PX + TRANSCRIPT_PART_STEP_PX
  );
  assert.equal(transcriptRowInitialPrior([user, tool], 1, 'coding'), TRANSCRIPT_COLLAPSED_TOOL_ROW_PX);
  assert.equal(
    transcriptRowInitialPrior([user, liveReply, tool], 2, 'coding'),
    TRANSCRIPT_COLLAPSED_TOOL_ROW_PX + TRANSCRIPT_PART_STEP_PX
  );
});

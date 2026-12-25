import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><div id="root"></div></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement'],
});

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { useTranscriptRowEstimates, transcriptRowVariant } = await import('./transcript-list-estimates.ts');
const {
  TRANSCRIPT_BAND_LEAD_PX,
  TRANSCRIPT_COLLAPSED_TOOL_ROW_PX,
  TRANSCRIPT_LIVE_ASSISTANT_ROW_PX,
  TRANSCRIPT_PART_STEP_PX,
  TRANSCRIPT_ROW_ESTIMATE,
  TRANSCRIPT_THINKING_ROW_PX,
} = await import('./transcript-virtual-cache.ts');
const { transcriptRowHeightStore } = await import('./transcript-row-estimates.ts');

const WIDTH = 733;
// No session waits for the user.
const NONE = new Set();
const tools = (id) => ({
  _tag: 'ToolActivity',
  key: `est:tools:${id}`,
  turnKey: 't',
  items: [{ id: `est-${id}`, kind: 'tool' }],
});
const reply = (id) => ({
  _tag: 'AssistantPart',
  key: `est:${id}`,
  turnKey: 't',
  item: { id, kind: 'assistant', text: 'hi' },
});

async function mountEstimates(rows, surface) {
  const rowsRef = { current: rows };
  let estimates;
  const Probe = () => {
    estimates = useTranscriptRowEstimates({
      rowsRef,
      viewport: { current: null },
      hasScrollGestureRef: { current: () => false },
      surfaceRef: { current: surface },
    });
    return null;
  };
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(React.createElement(Probe)));
  estimates.timelineWidth.current = WIDTH;
  // A laid-out row whose content box is `size` px tall; `blank` when it renders
  // nothing, `variant` the lines it painted (TranscriptList.tsx data-variant).
  const measure = (index, blank, size = 0, variant = '') => {
    const element = document.createElement('div');
    element.dataset.index = String(index);
    const content = document.createElement('div');
    if (blank) content.dataset.blank = 'true';
    if (variant) content.dataset.variant = variant;
    element.append(content);
    estimates.learnRowSizeAt(element, index, size);
    return size;
  };
  // A new snapshot of the rows (snapshots are immutable arrays).
  const setRows = (next) => {
    rowsRef.current = next;
  };
  return { estimates, measure, setRows, unmount: () => act(async () => root.unmount()) };
}

test('an agent chat learns a blank tool round as 0px; a coding list does not inherit it', async () => {
  const agent = await mountEstimates([tools(1), tools(2)], 'agent');
  assert.equal(agent.measure(0, true), 0);
  assert.equal(agent.estimates.estimateRow(1), 0, 'the next hidden round is estimated at 0px');
  await agent.unmount();
  const coding = await mountEstimates([tools(3)], 'coding');
  assert.equal(coding.estimates.estimateRow(0), TRANSCRIPT_COLLAPSED_TOOL_ROW_PX, 'coding estimates are unaffected');
  await coding.unmount();
});

test('an agent chat estimates a tool round it has never measured at 0px, at any width', async () => {
  const agent = await mountEstimates([tools(11), tools(12)], 'agent');
  assert.equal(agent.estimates.estimateRow(0), 0, 'before any round of this shape was measured');
  agent.estimates.timelineWidth.current = 512;
  assert.equal(agent.estimates.estimateRow(1), 0, 'and at a width no row was measured at');
  await agent.unmount();
});

test('an agent chat estimates a tool round measured with a card under it at that height, not 0px', async () => {
  const first = await mountEstimates([tools(21)], 'agent');
  assert.equal(first.estimates.estimateRow(0), 0);
  assert.equal(first.measure(0, false, 132), 132);
  await first.unmount();
  const reopened = await mountEstimates([tools(21)], 'agent');
  assert.equal(reopened.estimates.estimateRow(0), 132);
  await reopened.unmount();
});

test('an agent chat estimates a round that ran a command in the side terminal at a line, not 0px', async () => {
  const round = {
    ...tools(31),
    items: [
      {
        id: 'est-31',
        kind: 'tool',
        name: 'terminal',
        args: { action: 'run', command: 'npm test' },
        result: 'Terminal run: tab 1 · 1 pwsh running C:/work · cursor=4\nCommand sent to the side terminal.',
      },
    ],
  };
  const agent = await mountEstimates([round], 'agent');
  assert.ok(agent.estimates.estimateRow(0) > 0);
  await agent.unmount();
});

test('a room’s live band starts empty; a bot chat’s starts as its typing bubble', async () => {
  const thinking = { _tag: 'Thinking', key: 'est:think', turnKey: 't', active: true };
  // Nobody types in a room until its supervisor picks a member: estimated at
  // a bubble, the band shrank to 0px and grew back as the typing came (60px
  // down and up right after sending).
  const room = await mountEstimates([thinking], 'room');
  assert.equal(room.estimates.estimateRow(0), 0);
  await room.unmount();
  const chat = await mountEstimates([{ ...thinking, key: 'est:think2' }], 'agent');
  assert.equal(chat.estimates.estimateRow(0), TRANSCRIPT_ROW_ESTIMATE);
  await chat.unmount();
});

// A tool round that handed work to a session, in a turn with no reply, paints
// its hand-off line (agent-chat-place.ts handoffLinesAt) until that session's
// report comes; the same round shape otherwise paints nothing.
const handoffRound = (id) => ({
  _tag: 'ToolActivity',
  key: `est:handoff:${id}`,
  turnKey: `h${id}`,
  items: [
    {
      id: `est-handoff-${id}`,
      kind: 'tool',
      name: 'session',
      args: { action: 'send', session_id: `sess_est_${id}`, prompt: 'go' },
      result: JSON.stringify({ accepted: true, sendId: `atask_${id}`, reportsBack: true }),
      status: 'done',
    },
  ],
});
const endReport = (id) => ({
  _tag: 'AssistantPart',
  key: `est:end:${id}`,
  turnKey: `e${id}`,
  item: {
    id: `est-end-${id}`,
    kind: 'notice',
    text: 'x',
    routine: { kind: 'task', status: 'completed', summary: 'ok', sessionId: `sess_est_${id}`, sendId: `atask_${id}` },
  },
});

test('a tool round painting a hand-off line is not estimated from hidden rounds’ 0px', async () => {
  const agent = await mountEstimates([tools(10), handoffRound(1)], 'agent');
  assert.equal(agent.measure(0, true), 0);
  assert.equal(agent.estimates.estimateRow(1) > 0, true, 'a round with a working line is not 0px');
  await agent.unmount();
});

test('after its report, the round keeps its line estimate instead of collapsing to 0px', async () => {
  const rows = [tools(11), handoffRound(2), handoffRound(3)];
  const agent = await mountEstimates(rows, 'agent');
  agent.measure(0, true);
  const withLine = agent.estimates.estimateRow(1);
  assert.notEqual(withLine, 0);
  assert.equal(agent.measure(1, false, 30, 'lines:1'), 30);
  // Rounds with one line learn their own shape.
  assert.equal(agent.estimates.estimateRow(2), 30);
  // The session reported: the line stays in place and updates its state, keeping its held estimate.
  agent.setRows([...rows, endReport(2)]);
  assert.equal(agent.estimates.estimateRow(1), withLine, 'the ended hand-off line keeps its held estimate');
  agent.setRows([...rows, endReport(2), endReport(3)]);
  assert.equal(agent.estimates.estimateRow(2), 30, 'a learned ended hand-off line keeps its 30px estimate');
  await agent.unmount();
});

test('a line round measured after its report landed keeps the line variant and height', async () => {
  const rows = [tools(12), handoffRound(4)];
  const agent = await mountEstimates(rows, 'agent');
  agent.measure(0, true);
  // The report reaches the rows before the observer delivers the painted
  // line's 30px box.
  agent.setRows([...rows, endReport(4)]);
  assert.equal(agent.measure(1, false, 30, 'lines:1'), 30);
  assert.equal(agent.estimates.estimateRow(1), 30, 'the ended round still estimates at the line height');
  assert.equal(transcriptRowHeightStore().estimate(rows[1], WIDTH, 'agent', 'lines:1'), 30);
  await agent.unmount();
});

test('the rounds’ lines are worked out once per rows snapshot, not per round', async () => {
  // Many hand-offs, each answered: counting reads of the rows array shows a
  // per-round scan of the rows after it (quadratic) against one pass.
  const plain = [];
  for (let id = 100; id < 400; id += 1) plain.push(handoffRound(id), endReport(id));
  let reads = 0;
  const counted = new Proxy(plain, {
    get(target, property, receiver) {
      if (typeof property === 'string' && /^\d+$/.test(property)) reads += 1;
      return Reflect.get(target, property, receiver);
    },
  });
  const agent = await mountEstimates(counted, 'agent');
  for (let index = 0; index < plain.length; index += 1) agent.estimates.estimateRow(index);
  assert.ok(reads <= plain.length * 6, `${reads} reads of ${plain.length} rows`);
  await agent.unmount();
});

test('the row carrying a turn’s hand-off lines has their variant: the live band while it runs, then the reply', async () => {
  const round = { ...handoffRound(5), turnKey: 'turn5' };
  const answer = { ...reply('est-r5'), turnKey: 'turn5' };
  const band = { _tag: 'Thinking', key: 'est:think5', turnKey: 'turn5', active: true };
  for (const surface of ['agent', 'coding']) {
    const running = [round, answer, band];
    assert.deepEqual(
      running.map((_, index) => transcriptRowVariant(running, index, NONE)),
      ['', '', 'lines:1'],
      surface
    );
    // A live reply part of the turn carries it, from streaming on (the same
    // row key as the settled reply).
    const live = { ...answer, live: true, active: true, item: { ...answer.item, streaming: true } };
    const streamingRows = [round, live, band];
    assert.deepEqual(
      streamingRows.map((_, index) => transcriptRowVariant(streamingRows, index, NONE)),
      ['', 'lines:1', '']
    );
    const done = [round, answer];
    assert.deepEqual(
      done.map((_, index) => transcriptRowVariant(done, index, NONE)),
      ['', 'lines:1']
    );
    // The reply learned with its line: once the report ends the line, the line
    // stays in place and updates its state, so the reply keeps its variant and estimate.
    const chat = await mountEstimates(done, surface);
    chat.estimates.estimateRow(1);
    assert.equal(chat.measure(1, false, 140, 'lines:1'), 140);
    assert.equal(transcriptRowHeightStore().estimate(answer, WIDTH, surface, 'lines:1'), 140);
    chat.setRows([...done, endReport(5)]);
    assert.equal(transcriptRowVariant([...done, endReport(5)], 1, NONE), 'lines:1');
    assert.equal(
      transcriptRowHeightStore().estimate(answer, WIDTH, surface, 'lines:1'),
      140,
      `${surface}: keeps the height learned with its line`
    );
    await chat.unmount();
  }
});

test('an older wait report superseded in its episode is hidden: estimated at 0px under its own variant', async () => {
  const round = handoffRound(6);
  const olderWait = {
    ...endReport(6),
    key: 'est:wait:6a',
    item: { ...endReport(6).item, id: 'est-wait-6a', routine: { ...endReport(6).item.routine, status: 'blocked' } },
  };
  const latestWait = {
    ...endReport(6),
    key: 'est:wait:6b',
    item: { ...endReport(6).item, id: 'est-wait-6b', routine: { ...endReport(6).item.routine, status: 'blocked' } },
  };
  const rows = [round, olderWait, latestWait];
  assert.equal(transcriptRowVariant(rows, 1, NONE), 'hidden');
  assert.equal(transcriptRowVariant(rows, 2, NONE), '');
  const chat = await mountEstimates(rows, 'agent');
  assert.equal(chat.estimates.estimateRow(1), 0);
  assert.notEqual(chat.estimates.estimateRow(2), 0, 'latest wait in episode stays visible');
  await chat.unmount();
  // A standalone wait report stays visible even when the session stops waiting
  // (updating in place instead of vanishing).
  assert.equal(transcriptRowVariant([latestWait], 0, new Set([latestWait.item.routine.sessionId])), '');
  assert.equal(transcriptRowVariant([latestWait], 0, NONE), '');
  const alone = await mountEstimates([latestWait], 'agent');
  assert.notEqual(alone.estimates.estimateRow(0), 0, 'standalone wait stays visible');
  await alone.unmount();
});

test('a row that paints content is never learned at 0px', async () => {
  const agent = await mountEstimates([reply('r1'), reply('r2')], 'agent');
  agent.measure(0, false);
  assert.equal(agent.estimates.estimateRow(1), TRANSCRIPT_ROW_ESTIMATE);
  await agent.unmount();
});

test('coding live rows use deterministic priors without enqueueing fallbackEstimates', async () => {
  const user = { _tag: 'UserMessage', key: 'est:u', turnKey: 't', item: { id: 'u', kind: 'user', text: 'q' } };
  const livePart = {
    _tag: 'AssistantPart',
    key: 'est:live-part',
    turnKey: 't',
    live: true,
    item: { id: 'lp', kind: 'assistant', text: 'hi', streaming: true },
  };
  const tool = tools(99);
  const thinking = { _tag: 'Thinking', key: 'est:live-think', turnKey: 't', active: true };
  const coding = await mountEstimates([user, livePart, tool, thinking], 'coding');
  assert.equal(coding.estimates.estimateRow(1), TRANSCRIPT_LIVE_ASSISTANT_ROW_PX);
  assert.equal(coding.estimates.estimateRow(2), TRANSCRIPT_COLLAPSED_TOOL_ROW_PX + TRANSCRIPT_PART_STEP_PX);
  assert.equal(coding.estimates.estimateRow(3), TRANSCRIPT_THINKING_ROW_PX + TRANSCRIPT_BAND_LEAD_PX);
  assert.equal(
    coding.estimates.fallbackEstimates.current.size,
    0,
    'deterministic priors do not enqueue fallback relearn'
  );
  await coding.unmount();
});

test('the estimates name what moves an estimate already given: the width, estimates let go', async () => {
  const coding = await mountEstimates([reply('e1'), reply('e2')], 'coding');
  const { estimateRow, timelineWidth, clearHeldEstimates } = coding.estimates;
  const first = estimateRow.epoch();
  estimateRow(0);
  assert.equal(estimateRow.epoch(), first, 'an estimate taken moves nothing');
  timelineWidth.current = WIDTH + 40;
  const widened = estimateRow.epoch();
  assert.notEqual(widened, first, 'a new width');
  clearHeldEstimates();
  assert.notEqual(estimateRow.epoch(), widened, 'estimates let go');
  const rows = [reply('e1'), reply('e2')];
  assert.equal(
    estimateRow.changedBefore(rows, rows.slice(0, 1), 1),
    1,
    'no hand-off moved: no variant before the rows kept'
  );
  await coding.unmount();
});

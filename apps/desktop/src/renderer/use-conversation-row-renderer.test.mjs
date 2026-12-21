import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { createTranscriptRowNodes } from './transcript-list-row-nodes.ts';

test('renderTranscriptRow keeps a stable identity across unrelated Conversation state updates', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');

  const settledItems = [
    { id: 'u1', kind: 'user', text: 'hello' },
    { id: 'a1', kind: 'assistant', text: 'world' },
    { id: 'u2', kind: 'user', text: 'unanswered prompt' },
  ];
  const settledTurnKeys = ['turn:u1', 'turn:u1', 'turn:u2'];
  const rows = [
    { _tag: 'UserMessage', key: 'u1', turnKey: 'turn:u1', item: settledItems[0] },
    { _tag: 'AssistantPart', key: 'a1', turnKey: 'turn:u1', item: settledItems[1] },
  ];

  const renderAssistantRow = (props) => React.createElement('div', null, props.item.text);
  const seenRenderers = [];
  const openedSettings = [];
  const submitted = [];
  let updateProps;

  function Harness() {
    const [state, setState] = React.useState({
      snapshot: {
        sessionId: 's1',
        busy: false,
        contextPercent: 10,
        stats: { inputTokens: 100 },
        model: 'gpt-5',
        queued: [],
        activeTools: {},
      },
      disclosureScope: 's1',
      readOnly: false,
      transitioning: false,
      settingsTag: 'first',
      agentMode: false,
      questionCard: null,
    });
    updateProps = (patch) => setState((prev) => ({ ...prev, ...patch }));
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: state.snapshot,
      disclosureScope: state.disclosureScope,
      readOnly: state.readOnly,
      transitioning: state.transitioning,
      renderAssistantRow,
      onOpenSettings: (section) => openedSettings.push([state.settingsTag, section]),
      settledItems,
      settledTurnKeys,
      optimisticActivityStartedAt: 0,
      submit: async (prompt, options) => {
        submitted.push([state.settingsTag, prompt, options]);
        return true;
      },
      questionCard: state.questionCard,
      agentMode: state.agentMode,
    });
    seenRenderers.push(renderTranscriptRow);
    return null;
  }

  await act(async () => root.render(React.createElement(Harness)));
  assert.equal(seenRenderers.length, 1);
  const initialRenderer = seenRenderers[0];

  // Unrelated snapshot fields and fresh callback closures must not invalidate renderTranscriptRow.
  await act(async () => {
    updateProps({
      snapshot: {
        sessionId: 's1',
        busy: false,
        contextPercent: 42,
        stats: { inputTokens: 999 },
        model: 'gpt-5-mini',
        queued: [{ id: 'q1' }],
        activeTools: { shell: { count: 2, startedAt: 100 } },
        shellJobs: { count: 0, jobs: [] },
      },
      settingsTag: 'second',
    });
  });
  assert.equal(seenRenderers.length, 2);
  assert.equal(
    seenRenderers[1],
    initialRenderer,
    'unrelated Conversation state updates preserve renderTranscriptRow identity'
  );

  // TranscriptList memoization keyed by [rows, renderRow] keeps the same node cache.
  const cachedNodes = createTranscriptRowNodes(rows, seenRenderers[1]);
  assert.equal(cachedNodes.nodeAt(0), cachedNodes.nodeAt(0));

  // Latest onOpenSettings and submit refs are still called even though renderTranscriptRow identity did not change.
  const errorRow = {
    _tag: 'Error',
    key: 'err-1',
    turnKey: 'turn:u2',
    failures: [{ turnKey: 'turn:u2', item: { kind: 'error', errorKind: { kind: 'auth' }, text: '401 Unauthorized' } }],
  };
  // A failed turn with no end cards to seat is its notice alone.
  const errorNode = seenRenderers[1](errorRow, 0, [errorRow]);
  assert.ok(errorNode?.props?.action?.props?.onClick);
  errorNode.props.action.props.onClick();
  assert.deepEqual(openedSettings, [['second', 'providers']]);
  assert.ok(typeof errorNode?.props?.onRetry === 'function');
  errorNode.props.onRetry();
  await Promise.resolve();
  assert.deepEqual(submitted, [['second', 'unanswered prompt', { retryFailedTurn: true }]]);

  // Row-relevant state changes (e.g. busy, readOnly, disclosureScope, agentMode) must refresh identity.
  await act(async () => {
    updateProps({ readOnly: true });
  });
  assert.notEqual(seenRenderers[2], initialRenderer, 'readOnly change invalidates renderTranscriptRow');
  const readOnlyRenderer = seenRenderers[2];

  await act(async () => {
    updateProps({
      snapshot: {
        sessionId: 's1',
        busy: true,
        spinner: { active: true, mode: 'thinking', startedAt: 1 },
      },
    });
  });
  assert.notEqual(seenRenderers[3], readOnlyRenderer, 'busy/live spinner change invalidates renderTranscriptRow');
});

test('a round holding only a question still waiting for its card paints nothing', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
  const ask = {
    kind: 'tool',
    id: 'item-q',
    callId: 'q',
    name: 'ask_user',
    args: { questions: [{ question: 'Which?' }] },
  };
  const settledItems = [{ id: 'u1', kind: 'user', text: 'hello' }, ask];
  const row = { _tag: 'ToolActivity', key: 'tools-q', turnKey: 'turn:u1', items: [ask] };
  let renderRow;
  function Harness() {
    renderRow = useConversationRowRenderer({
      snapshot: { sessionId: 's1', busy: true, queued: [], activeTools: {} },
      disclosureScope: 's1',
      readOnly: false,
      transitioning: false,
      renderAssistantRow: () => null,
      onOpenSettings() {},
      settledItems,
      settledTurnKeys: ['turn:u1', 'turn:u1'],
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
      agentMode: false,
    }).renderTranscriptRow;
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  assert.equal(createTranscriptRowNodes([row], renderRow).paints(0), false);
});

test('a streaming spinner sample reaches the working band without drawing the transcript rows again', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
  const { defaultSessionLaneStore: store } = await import('./session-lane-store.ts');
  const sessionId = 'row-renderer-live-spinner';
  store.setShownSessionIds([sessionId]);
  t.after(() => store.setShownSessionIds([]));
  // Past the 2 s before the row names its output.
  const startedAt = Date.now() - 3_000;
  const publish = (outputTokens) =>
    act(async () => {
      store.apply({
        sessionId,
        frameSource: 'live',
        snapshot: {
          sessionId,
          busy: true,
          items: [],
          spinner: { active: true, mode: 'responding', startedAt, outputTokens },
        },
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
  await publish(10);
  const snapshot = store.get(sessionId);
  const thinkingRow = { _tag: 'Thinking', key: 'thinking', turnKey: 'turn:u1' };
  const renderers = [];
  function Harness() {
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot,
      disclosureScope: sessionId,
      readOnly: false,
      transitioning: false,
      renderAssistantRow: () => null,
      onOpenSettings() {},
      settledItems: [],
      settledTurnKeys: [],
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
    });
    renderers.push(renderTranscriptRow);
    return renderTranscriptRow(thinkingRow, 0, [thinkingRow]);
  }
  await act(async () => root.render(React.createElement(Harness)));
  const tokens = () => document.querySelector('.live-activity-tokens')?.textContent ?? '';
  assert.match(tokens(), /10 tokens/);
  await publish(42);
  // A higher count is reached in four 100 ms steps.
  await act(async () => new Promise((resolve) => setTimeout(resolve, 500)));
  assert.match(tokens(), /42 tokens/, 'the band follows the sample');
  assert.equal(renderers.length, 1, 'the rows are not drawn again');
});

test('a line the running command prints is drawn by its open row alone, and heard by no row while it is closed', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'Element', 'Node'] });
  const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
  const { desktopConversationShellSnapshotsEqual, paneConversationView } = await import('./desktop-snapshot-store.ts');
  const { defaultSessionLaneStore: store, useSessionLane } = await import('./session-lane-store.ts');
  const user = { id: 'u1', kind: 'user', text: 'Build it' };
  const reply = { id: 'a1', kind: 'assistant', text: 'Building.' };
  const command = (id, extra) => ({ id, kind: 'tool', name: 'shell', args: { command: `run ${id}` }, ...extra });
  const settled = command('settled', { result: 'done', completedAt: 2 });
  const running = command('running', { at: Date.now() - 1_000 });
  const items = [user, settled, reply, running];
  const row = (tag, item, extra) => ({ _tag: tag, key: item.id, turnKey: 'turn:u1', ...extra });
  const rows = [
    row('UserMessage', user, { item: user }),
    row('ToolActivity', settled, { items: [settled] }),
    row('AssistantPart', reply, { item: reply }),
    row('ToolActivity', running, { items: [running], open: true }),
  ];
  const sessions = { lane: 'row-renderer-shell-output', none: 'row-renderer-no-lane' };
  store.setShownSessionIds([sessions.lane]);
  t.after(() => store.setShownSessionIds([]));
  const snapshotOf = (sessionId, outputTail) => ({ sessionId, busy: true, items, progressHint: { outputTail } });

  const renderAssistantRow = ({ item }) => React.createElement('p', null, item.text);
  let drawn = 0;
  const Rows = ({ snapshot }) => {
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot,
      disclosureScope: snapshot.sessionId,
      readOnly: false,
      transitioning: false,
      renderAssistantRow,
      onOpenSettings() {},
      settledItems: items,
      settledTurnKeys: items.map(() => 'turn:u1'),
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
    });
    return React.useMemo(() => {
      drawn += 1;
      return rows.map((each, index) =>
        React.createElement('section', { key: each.key }, renderTranscriptRow(each, index, rows))
      );
    }, [renderTranscriptRow]);
  };
  const LaneRows = () => {
    const lane = useSessionLane(sessions.lane, store, desktopConversationShellSnapshotsEqual);
    return lane ? React.createElement(Rows, { snapshot: paneConversationView(lane) }) : null;
  };
  const cases = {
    lane: async (tail) => {
      store.apply({ sessionId: sessions.lane, frameSource: 'live', snapshot: snapshotOf(sessions.lane, tail) });
      await new Promise((resolve) => setTimeout(resolve, 40));
    },
    none: async (tail) =>
      root.render(React.createElement(Rows, { key: 'none', snapshot: snapshotOf(sessions.none, tail) })),
  };
  const shown = () => document.querySelector('[data-live-tail="true"]')?.textContent;
  for (const [name, print] of Object.entries(cases)) {
    await act(async () => root.render(name === 'lane' ? React.createElement(LaneRows, { key: 'lane' }) : null));
    await act(async () => print('compiling'));
    const group = () => [...document.querySelectorAll('section')].at(-1);
    await act(async () => group().querySelector('.tool-activity-header').click());
    const before = drawn;
    resetRenderCount();
    await act(async () => print('compiling 1 of 9'));
    assert.equal(renderCount().names.ToolActivityItemRow, undefined, `${name}: a closed row draws nothing`);

    await act(async () => group().querySelector('.tool-activity-item-header').click());
    assert.equal(shown(), 'compiling 1 of 9', `${name}: opened, it shows what was printed by then`);
    resetRenderCount();
    await act(async () => print('compiling 1 of 9\ncompiling 2 of 9'));
    assert.equal(shown(), 'compiling 1 of 9\ncompiling 2 of 9', `${name}: and each line after`);
    const { names } = renderCount();
    assert.equal(names.ToolActivityItemRow, 1, `${name}: its row`);
    assert.equal(names.ToolActivityGroup, undefined, `${name}: no group`);
    assert.equal(names.ToolActivityDetails, undefined, `${name}: no list of calls`);
    assert.equal(drawn, before, `${name}: and no other row`);
  }
});

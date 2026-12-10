import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { mountTranscriptPane } from './test-support/transcript-pane.mjs';
import { resetVisualizeCardMemory } from './visualize-card-model.ts';
import { applyVisualizeEvent, releaseVisualizeSession, resetVisualizePanelMemory } from './visualize-store.ts';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { createSettledProjector, projectSettledTranscriptRows } from './transcript-rows.ts';
import { transcriptRowNode } from './conversation-support.tsx';

/** Turn keys follow the prompt that opened each turn, like transcriptTurnKeys. */
function project(items, failed = []) {
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  return projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set(failed) }).rows;
}
const cards = (rows) =>
  rows.flatMap((row) => (row.turnChanges ? [{ tag: row._tag, key: row.key, ...row.turnChanges }] : []));

test('one card per checkpoint, on the row holding its last turndone', () => {
  const rows = project([
    { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
    { kind: 'assistant', id: 'a1', text: 'done' },
    { kind: 'turndone', id: 'd1', status: 'complete' },
    { kind: 'user', id: 'u2', text: 'two' },
    { kind: 'assistant', id: 'a2', text: 'done' },
    { kind: 'turndone', id: 'd2', status: 'complete' },
  ]);
  assert.deepEqual(cards(rows), [
    { tag: 'AssistantPart', key: 's:a1', checkpointId: 'cp-1', boundary: 'd1', trailing: false },
    // Without a checkpointId the prompt's own id names the checkpoint.
    { tag: 'AssistantPart', key: 's:a2', checkpointId: 'u2', boundary: 'd2', trailing: true },
  ]);
});

test('a completion wake closing the same checkpoint moves the card to its later turndone', () => {
  const rows = project([
    { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
    { kind: 'assistant', id: 'a1', text: 'first' },
    { kind: 'turndone', id: 'd1', status: 'complete', checkpointId: 'cp-1' },
    { kind: 'user', id: 'wake', text: 'wake', internal: true },
    { kind: 'assistant', id: 'a2', text: 'after the wake' },
    { kind: 'turndone', id: 'd2', status: 'complete', checkpointId: 'cp-1' },
  ]);
  const placed = cards(rows);
  assert.equal(placed.length, 1);
  assert.deepEqual(placed[0], {
    tag: 'AssistantPart',
    key: 's:a2',
    checkpointId: 'cp-1',
    boundary: 'd2',
    trailing: true,
    // It stood on the earlier end: the wake's end does not hide it.
    reclosed: true,
  });
});

test('a cancelled turn gets its card on the cancelled completion row', () => {
  const rows = project([
    { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
    { kind: 'tool', id: 't1', name: 'apply_patch', args: {}, result: 'ok' },
    { kind: 'turndone', id: 'd1', status: 'cancelled' },
    { kind: 'user', id: 'u2', text: 'next' },
  ]);
  assert.deepEqual(cards(rows), [
    { tag: 'AssistantPart', key: 's:d1', checkpointId: 'cp-1', boundary: 'd1', trailing: false },
  ]);
});

test('a running turn (no turndone yet) has no card; a failed turn keeps its card on the error row', () => {
  assert.deepEqual(
    cards(
      project([
        { kind: 'user', id: 'u1', text: 'one' },
        { kind: 'assistant', id: 'a1', text: 'working' },
      ])
    ),
    []
  );
  const failed = project(
    [
      { kind: 'user', id: 'u1', text: 'one' },
      { kind: 'turndone', id: 'd1', status: 'failed' },
    ],
    ['turn:u1']
  );
  assert.deepEqual(cards(failed), [
    { tag: 'Error', key: 's:failed:turn:u1', checkpointId: 'u1', boundary: 'd1', trailing: true },
  ]);
});

test('hidden continuation failures keep one card per distinct checkpoint', () => {
  const rows = project(
    [
      { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
      { kind: 'turndone', id: 'd1', status: 'failed' },
      { kind: 'user', id: 'h2', text: 'continue', internal: true, checkpointId: 'cp-2' },
      { kind: 'turndone', id: 'd2', status: 'failed' },
    ],
    ['turn:u1', 'turn:h2']
  );
  assert.deepEqual(
    cards(rows).map(({ tag, checkpointId, boundary }) => ({ tag, checkpointId, boundary })),
    [
      { tag: 'Error', checkpointId: 'cp-1', boundary: 'd1' },
      { tag: 'Error', checkpointId: 'cp-2', boundary: 'd2' },
    ]
  );
});

test('hidden continuation failures on the same checkpoint still coalesce into one card', () => {
  const rows = project(
    [
      { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
      { kind: 'turndone', id: 'd1', status: 'failed' },
      { kind: 'user', id: 'h2', text: 'continue', internal: true },
      { kind: 'turndone', id: 'd2', status: 'failed', checkpointId: 'cp-1' },
    ],
    ['turn:u1', 'turn:h2']
  );
  const placed = cards(rows);
  assert.equal(placed.length, 1);
  assert.equal(placed[0].checkpointId, 'cp-1');
  assert.equal(placed[0].boundary, 'd2');
});

/** A finished turn in a session pane whose visualize panel shows site/a.html, the turn's record naming src/a.ts and
 *  site/a.html: what the row holding the changes card paints, top to bottom. */
async function paintedTurnEnd(t, items, failedTurnKeys = []) {
  const view = await mountTranscriptPane(t);
  resetVisualizeCardMemory();
  resetVisualizePanelMemory();
  t.after(() =>
    act(() => {
      releaseVisualizeSession('s1');
      resetVisualizeCardMemory();
      resetVisualizePanelMemory();
    })
  );
  const changed = (path) => ({ path, status: 'M', additions: 2, deletions: 1, state: 'applied', revertable: true });
  view.files = [changed('src/a.ts'), changed('site/a.html')];
  const panes = [{ kind: 'html', target: 'site/a.html', url: '' }];
  const state = { sessionId: 's1', tabs: [{ id: 'v1', label: 'v1', revision: 1, panes }], active: 'v1' };
  await act(async () => applyVisualizeEvent({ sessionId: 's1', state }));
  await view.render({ items, busy: false, failedTurnKeys });
  const row = view.document.querySelector('.turn-changes-card')?.closest('[data-row-key]');
  assert.ok(row, 'a row holds the changes card');
  const parts = [
    ['preview', '.transcript-visualize-turn'],
    ['changes', '.turn-changes-card'],
    ['end line', '.response-footer-trailing'],
  ];
  // First the row's own part: its reply, or the notice of the failure that ended the turn.
  const lead = row.firstElementChild;
  const leads = [
    ['reply', '.message.assistant'],
    ['notice', '.transcript-error-notice'],
  ];
  const order = leads
    .filter(([, selector]) => lead.matches(selector) || lead.querySelector(selector))
    .map(([name]) => name);
  for (const element of row.querySelectorAll('*')) {
    const part = parts.find(([, selector]) => element.matches(selector));
    if (part && !order.includes(part[0])) order.push(part[0]);
  }
  return { order, changes: row.querySelector('.turn-changes-card') };
}

const visualized = {
  kind: 'tool',
  id: 'vis1',
  name: 'visualize',
  args: { action: 'open', input: { targets: ['site/a.html'], label: 'Page' } },
  result: 'Showing site/a.html (html) in the side panel as tab v1.',
  status: 'done',
};
const wrote = (id, path) => ({
  kind: 'tool',
  id,
  name: 'write',
  args: { path, content: 'one\ntwo\n' },
  result: 'ok',
  status: 'done',
});

test('coding order: the reply, then the preview card, then the changes card, then the turn’s end line', async (t) => {
  const { order, changes } = await paintedTurnEnd(t, [
    { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
    visualized,
    wrote('w1', 'src/a.ts'),
    wrote('w2', 'site/a.html'),
    { kind: 'assistant', id: 'a1', text: 'done' },
    { kind: 'turndone', id: 'd1', status: 'complete', checkpointId: 'cp-1', finalAssistantId: 'a1' },
  ]);
  assert.deepEqual(order, ['reply', 'preview', 'changes', 'end line']);
  assert.equal(changes.dataset.fileCount, '1', 'the file the preview card shows is not listed again');
});

test('coding order on an error row: the notice, then the preview card, then the changes card', async (t) => {
  const { order, changes } = await paintedTurnEnd(
    t,
    [
      { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
      visualized,
      wrote('w1', 'src/a.ts'),
      wrote('w2', 'site/a.html'),
      { kind: 'error', id: 'e1', text: 'boom' },
      { kind: 'turndone', id: 'd1', status: 'failed', checkpointId: 'cp-1' },
    ],
    ['checkpoint:cp-1']
  );
  assert.deepEqual(order, ['notice', 'preview', 'changes']);
  assert.equal(changes.dataset.fileCount, '1', 'the file the preview card shows is not listed again');
});

test('a sign-in-expired failure offers Sign in again and a retry for after signing in', () => {
  const items = [
    { kind: 'user', id: 'u1', text: 'one' },
    { kind: 'turndone', id: 'd1', status: 'failed', message: 'Sign-in expired.', errorKind: 'reauth' },
  ];
  const row = project(items, ['turn:u1']).find((candidate) => candidate._tag === 'Error');
  const retried = [];
  const node = transcriptRowNode(row, {
    disclosureScope: 's',
    optimisticActivityStartedAt: 0,
    readOnly: false,
    renderAssistantRow: () => 'assistant',
    retryDisabled: false,
    settledItems: items,
    settledTurnKeys: items.map(() => 'turn:u1'),
    snapshot: { sessionId: 's' },
    onRetryTurn(key) {
      retried.push(key);
    },
    onOpenSettings() {},
  });
  const notice = row.turnChanges ? node.props.children[0] : node;
  assert.ok(notice.props.action, 'Sign in again stays');
  assert.equal(typeof notice.props.onRetry, 'function');
  notice.props.onRetry();
  assert.deepEqual(retried, ['turn:u1']);
});

test("Sign in again opens Providers, for an agent route's card as for a provider's", () => {
  const opened = [];
  const press = (provider) => {
    const items = [
      { kind: 'user', id: 'u1', text: 'one' },
      {
        kind: 'turndone',
        id: 'd1',
        status: 'failed',
        message: 'Sign-in expired.',
        errorKind: { kind: 'auth', code: '', status: 0, retryAfterMs: null, resetAt: null },
        provider,
      },
    ];
    const row = project(items, ['turn:u1']).find((candidate) => candidate._tag === 'Error');
    const node = transcriptRowNode(row, {
      disclosureScope: 's',
      optimisticActivityStartedAt: 0,
      readOnly: false,
      renderAssistantRow: () => 'assistant',
      retryDisabled: false,
      settledItems: items,
      settledTurnKeys: items.map(() => 'turn:u1'),
      snapshot: { sessionId: 's' },
      onRetryTurn() {},
      onOpenSettings: (section) => opened.push(section),
    });
    (row.turnChanges ? node.props.children[0] : node).props.action.props.onClick();
  };
  const previous = globalThis.window;
  globalThis.window = { Event, dispatchEvent() {} };
  try {
    press('anthropic-oauth');
    assert.deepEqual(opened, ['providers']);
    press('acp-antigravity');
    assert.deepEqual(opened, ['providers', 'providers']);
  } finally {
    globalThis.window = previous;
  }
});

test('a tool round names its recorded turn and the files that turn’s card leaves out', async () => {
  const { ToolTurnProvider } = await import('./TurnChangesCard.tsx');
  const items = [
    { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
    { kind: 'tool', id: 't1', name: 'apply_patch', args: {}, result: 'ok' },
    { kind: 'assistant', id: 'a1', text: 'done' },
    { kind: 'turndone', id: 'd1', status: 'complete' },
  ];
  const row = project(items).find((candidate) => candidate._tag === 'ToolActivity');
  const visualized = ['C:/repo/docs/chart.html'];
  const node = transcriptRowNode(row, {
    disclosureScope: 's',
    optimisticActivityStartedAt: 0,
    readOnly: false,
    renderAssistantRow: () => 'assistant',
    retryDisabled: false,
    settledItems: items,
    settledTurnKeys: items.map(() => 'turn:u1'),
    snapshot: { sessionId: 's' },
    onRetryTurn() {},
    onOpenSettings() {},
    turnCards: { cards: null, placed: false, visualized },
  });
  assert.equal(node.type, ToolTurnProvider);
  assert.equal(node.props.checkpointId, 'cp-1');
  assert.equal(node.props.boundary, 'd1', 'the end its card stands on');
  assert.equal(node.props.visualized, visualized);
});

test('a turn ending on a tool round after an assistant preamble places its changes card after the tools, not on the preamble', () => {
  const rows = project([
    { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
    { kind: 'assistant', id: 'a1', text: 'checking now' },
    { kind: 'tool', id: 't1', name: 'edit', args: {}, result: 'ok' },
    { kind: 'turndone', id: 'd1', status: 'complete' },
  ]);
  assert.deepEqual(
    rows.map((row) => row._tag),
    ['UserMessage', 'AssistantPart', 'ToolActivity', 'AssistantPart']
  );
  assert.deepEqual(cards(rows), [
    { tag: 'AssistantPart', key: 's:d1', checkpointId: 'cp-1', boundary: 'd1', trailing: true },
  ]);
});

test('a new prompt after multiple completions in one attempt keeps earlier completions folded when the final completion follows a tool', () => {
  const beforeNextPrompt = [
    { kind: 'user', id: 'u1', text: 'one', attemptId: 'att-1', checkpointId: 'cp-1' },
    { kind: 'assistant', id: 'a1', text: 'step 1', attemptId: 'att-1' },
    { kind: 'turndone', id: 'd1', status: 'complete', attemptId: 'att-1' },
    { kind: 'assistant', id: 'a2', text: 'step 2', attemptId: 'att-1' },
    { kind: 'turndone', id: 'd2', status: 'complete', attemptId: 'att-1' },
    { kind: 'tool', id: 't1', name: 'edit', args: {}, result: 'ok', attemptId: 'att-1' },
    { kind: 'turndone', id: 'd3', status: 'complete', attemptId: 'att-1' },
  ];
  const afterNextPrompt = [...beforeNextPrompt, { kind: 'user', id: 'u2', text: 'two', attemptId: 'att-2' }];
  const projector = createSettledProjector();
  const projectWithAttemptKeys = (items) =>
    projector.project({
      sessionKey: 's',
      items,
      turnKeys: transcriptTurnKeys(items),
      failedTurns: new Set(),
    });

  const before = projectWithAttemptKeys(beforeNextPrompt);
  assert.equal(before.endsWithCompletion, true);
  assert.deepEqual(
    before.rows.map((row) => [row._tag, row.key]),
    [
      ['UserMessage', 's:u1'],
      ['AssistantPart', 's:a1'],
      ['AssistantPart', 's:a2'],
      ['ToolActivity', 's:t1:tool-activity'],
      ['AssistantPart', 's:d3'],
    ]
  );

  const after = projectWithAttemptKeys(afterNextPrompt);
  assert.equal(after.endsWithCompletion, false);
  assert.deepEqual(
    after.rows.map((row) => [row._tag, row.key]),
    [
      ['UserMessage', 's:u1'],
      ['AssistantPart', 's:a1'],
      ['AssistantPart', 's:a2'],
      ['ToolActivity', 's:t1:tool-activity'],
      ['AssistantPart', 's:d3'],
      ['TurnGap', 's:gap:u2'],
      ['UserMessage', 's:u2'],
    ]
  );
  assert.deepEqual(cards(after.rows), [
    { tag: 'AssistantPart', key: 's:d3', checkpointId: 'cp-1', boundary: 'd3', trailing: false },
  ]);
});

test('a cancelled attempt with an earlier successful end does not attach Completed to its reply after the next prompt', () => {
  const beforeNextPrompt = [
    { kind: 'user', id: 'u1', text: 'one', attemptId: 'att-1', checkpointId: 'cp-1' },
    { kind: 'assistant', id: 'a1', text: 'step 1', attemptId: 'att-1' },
    { kind: 'turndone', id: 'd1', status: 'complete', attemptId: 'att-1' },
    { kind: 'assistant', id: 'a2', text: 'step 2', attemptId: 'att-1' },
    { kind: 'turndone', id: 'd2', status: 'cancelled', attemptId: 'att-1' },
  ];
  const afterNextPrompt = [...beforeNextPrompt, { kind: 'user', id: 'u2', text: 'two', attemptId: 'att-2' }];
  const projector = createSettledProjector();
  const projectWithAttemptKeys = (items) =>
    projector.project({
      sessionKey: 's',
      items,
      turnKeys: transcriptTurnKeys(items),
      failedTurns: new Set(),
    });

  for (const [label, items, expectedTail] of [
    ['before next prompt', beforeNextPrompt, []],
    [
      'after next prompt',
      afterNextPrompt,
      [
        ['TurnGap', 's:gap:u2'],
        ['UserMessage', 's:u2'],
      ],
    ],
  ]) {
    const projected = projectWithAttemptKeys(items);
    assert.deepEqual(
      projected.rows.map((row) => [row._tag, row.key]),
      [
        ['UserMessage', 's:u1'],
        ['AssistantPart', 's:a1'],
        ['AssistantPart', 's:a2'],
        ['AssistantPart', 's:d2'],
        ...expectedTail,
      ],
      label
    );
    const a1Row = projected.rows.find((row) => row.key === 's:a1');
    const a2Row = projected.rows.find((row) => row.key === 's:a2');
    const d2Row = projected.rows.find((row) => row.key === 's:d2');
    assert.equal(a1Row?.completion, undefined, `${label}: a1 has no completion`);
    assert.equal(a2Row?.completion, undefined, `${label}: cancelled attempt does not attach earlier Completed to a2`);
    assert.equal(d2Row?.item?.status, 'cancelled', `${label}: cancelled end remains shown`);
    const trailing = label === 'before next prompt';
    assert.deepEqual(cards(projected.rows), [
      {
        tag: 'AssistantPart',
        key: 's:d2',
        checkpointId: 'cp-1',
        boundary: 'd2',
        trailing,
        ...(trailing ? { reclosed: true } : {}),
      },
    ]);
  }
});

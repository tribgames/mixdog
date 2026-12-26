import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

// Undo as the reader meets it: the row's action, the preview dialog, the band above the composer while an undo runs or
// when it did not happen, the line where it cut the conversation, and the prompt it hands back.
const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true, url: 'http://localhost/' },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'Event', 'CustomEvent'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
test.after(() => restore());
window.HTMLElement.prototype.scrollIntoView = () => {};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { TranscriptRow } = await import('./transcript-row.tsx');
const { MessageUndoProvider, reapplyForcedFiles, releaseSessionUndo, undoCutText, undoFailureOf, updateSessionUndo } =
  await import('./message-undo.tsx');
const { useComposerUserMessages } = await import('./conversation-pane-user-messages.ts');
const { MessageUndoBand, MessageUndoMarker } = await import('./MessageUndoBand.tsx');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
const { coreErrorForWindow } = await import('../shared/core-lanes/core-error.ts');
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
const { undoParams } = await import('../shared/contract-session.ts');

/** A refused undo request as the page receives it: the client library's failure, shaped for the window. */
const refused = (type, reason, message) =>
  coreErrorForWindow(
    Object.assign(new Error('-32600 domainError domainError'), {
      detail: {
        kind: 'rpc',
        code: -32600,
        reason: 'domainError',
        data: { reason: 'domainError', domain: 'session', code: reason, message, detail: { type, reason } },
      },
    })
  );
const undoError = (reason, message = `core says ${reason}`) => refused('undoError', reason, message);

const pointer = (coarse) => {
  window.matchMedia = (query) => ({
    matches: coarse && (query === '(pointer: coarse)' || query === '(hover: none)'),
    addEventListener() {},
    removeEventListener() {},
  });
};

const prompt = (id, extra = {}) =>
  setHistoryPositions({ kind: 'user', id, text: 'Fix the chart colours', ...extra }, `pos-${id}`, `pos-${id}`);

/** A recorded turn as the core sends it: no label, and with no turn-wide refusal the first refused file's reason is
 *  copied onto the turn. */
const turn = (turnId, ordinal, files, wide) => {
  const refused = files.find((file) => file.state === 'notRevertable');
  const state =
    wide || refused
      ? 'notRevertable'
      : files.some((file) => file.state === 'revertable')
        ? 'revertable'
        : files.length
          ? 'alreadyReverted'
          : undefined;
  const reason = wide ?? refused?.reason;
  return { turnId, ordinal, ...(state ? { state } : {}), ...(reason ? { reason } : {}), files };
};
const LIMITATIONS = ['shellSideEffects', 'externalSideEffects', 'gitHistory', 'outOfWorkspaceChanges'];

const preview = (over = {}) => ({
  position: 'pos-m1',
  previewToken: 'token-1',
  removedTurns: 2,
  removedMessages: 4,
  turns: [
    turn('t1', 1, [
      { path: 'src/theme.ts', state: 'revertable' },
      { path: 'src/settings.tsx', state: 'notRevertable', reason: 'changedByUser' },
    ]),
    turn('t2', 2, [{ path: 'src/theme.ts', state: 'revertable' }]),
  ],
  files: [
    { path: 'src/theme.ts', state: 'revertable' },
    { path: 'src/settings.tsx', state: 'notRevertable', reason: 'changedByUser' },
  ],
  discardedQueuedMessages: { count: 0, texts: [] },
  stoppedWork: { agentTasks: [], shellJobs: [] },
  fixedLimitations: LIMITATIONS,
  choices: [
    { mode: 'conversationOnly', available: true, reasons: [] },
    { mode: 'conversationAndFiles', available: true, reasons: [] },
  ],
  ...over,
});

/** A composer as the steering context lends it: `draft` is what it holds. */
function composer(draft = '') {
  const restores = [];
  let focused = 0;
  const steer = {
    draft: {
      current: {
        scope: () => '',
        recoveryScope: () => '',
        restore(value, options = {}) {
          restores.push({ text: value.text, ifEmpty: options.ifEmpty === true });
          if (options.ifEmpty && draft) return false;
          draft = [value.text, draft].filter(Boolean).join('\n');
          return true;
        },
        focus() {
          focused += 1;
        },
      },
    },
    canSendNow: false,
  };
  return { steer, restores, draft: () => draft, focused: () => focused };
}

function host({ previewUndo, undoToPoint, abandonUndo = () => ({}) }) {
  const calls = { previews: [], undos: [], abandons: [] };
  window.mixdogDesktop = {
    previewUndo: async (sessionId, position) => {
      calls.previews.push([sessionId, position]);
      return previewUndo(calls.previews.length);
    },
    undoToPoint: async (sessionId, request) => {
      calls.undos.push([sessionId, request]);
      return undoToPoint(request);
    },
    abandonUndo: async (sessionId, opId) => {
      calls.abandons.push([sessionId, opId]);
      return abandonUndo(opId);
    },
  };
  return calls;
}

async function mount(t, props) {
  const element = document.createElement('div');
  document.body.append(element);
  const root = createRoot(element);
  const render = (next) =>
    act(async () =>
      root.render(
        React.createElement(
          MessageUndoProvider,
          { enabled: true, steer: null, ...next },
          React.createElement(TranscriptRow, { item: next.item }),
          React.createElement(MessageUndoMarker),
          React.createElement(MessageUndoBand)
        )
      )
    );
  await render(props);
  t.after(async () => {
    await act(async () => root.unmount());
    element.remove();
  });
  return { element, render };
}

const button = (label) =>
  [...document.querySelectorAll('button')].find(
    (entry) => entry.textContent === label || entry.getAttribute('aria-label') === label
  );
const dialog = () => document.querySelector('[role="alertdialog"]');
const bandText = (element) =>
  [...element.querySelectorAll('.message-undo-band')].map((band) => band.textContent).join(' | ');
const markerText = (element) => element.querySelector('.message-undo-marker')?.textContent ?? '';
const details = () => [...dialog().querySelectorAll('.message-undo-details li')].map((entry) => entry.textContent);
/** The preview's label/value rows. */
const facts = () =>
  [...dialog().querySelectorAll('.message-undo-facts > div')].map((row) => [
    row.querySelector('dt').textContent,
    row.querySelector('dd').textContent,
  ]);
const fact = (label) => facts().find(([name]) => name === label)?.[1];
const moreDetails = (element) =>
  click(
    [...element.querySelectorAll('.message-undo-band button')].find((entry) => entry.textContent === 'More details')
  );
const click = (target) =>
  act(async () => {
    target.click();
  });
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

test('the preview reads as label/value facts, keeps the files behind a tagged list, and opens on Cancel', async (t) => {
  pointer(false);
  const calls = host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  await mount(t, { sessionId: 's-preview', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.deepEqual(calls.previews, [['s-preview', 'pos-m1']]);
  assert.equal(dialog().querySelector('h2').textContent, 'Undo');
  assert.deepEqual(
    facts(),
    [
      ['Conversation', '2 turns removed'],
      ['Files', '1 reverted, 1 kept'],
    ],
    'nothing queued and nothing excluded: no row for them'
  );
  assert.equal(dialog().querySelector('details').open, false, 'the files wait behind details');
  assert.equal(dialog().querySelector('summary').textContent, '2 files');
  assert.deepEqual(details(), ['src/theme.ts', 'src/settings.tsx Changed by hand']);
  assert.equal(
    dialog().querySelector('.message-undo-limit').textContent,
    'Not reverted: Shell commands · External effects · Git history · Outside the workspace'
  );
  assert.equal(document.activeElement?.textContent, 'Cancel');
  assert.equal(button('Conversation + files').disabled, false);
  await act(async () => {
    dialog().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  assert.equal(dialog(), null, 'Esc cancels');
  assert.deepEqual(calls.undos, []);
});

test('no revertable file closes the files choice and says so in its row; conversation only still undoes', async (t) => {
  pointer(false);
  const settings = { path: 'src/settings.tsx', state: 'notRevertable', reason: 'changedByUser' };
  const calls = host({
    previewUndo: () =>
      preview({
        turns: [turn('t1', 1, [settings])],
        files: [settings],
        choices: [
          { mode: 'conversationOnly', available: true, reasons: [] },
          { mode: 'conversationAndFiles', available: false, reasons: ['someFilesNotRevertable'] },
        ],
      }),
    undoToPoint: () => ({ outcome: { kind: 'committed' }, removedTurns: 2, removedMessages: 4 }),
  });
  await mount(t, { sessionId: 's-refused', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.equal(button('Conversation + files').disabled, true);
  assert.equal(fact('Files'), 'Cannot be reverted');
  await click(button('Conversation only'));
  await settle();
  assert.equal(calls.undos.length, 1);
  const [sessionId, request] = calls.undos[0];
  assert.equal(sessionId, 's-refused');
  assert.equal(request.mode, 'conversationOnly');
  assert.equal(request.previewToken, 'token-1');
  assert.ok(request.opId, 'the undo carries an operation id');
  assert.equal(dialog(), null);
});

const SETTINGS = { path: 'src/settings.tsx', state: 'notRevertable', reason: 'changedByUser', forceRestorable: true };
const CHART = { path: 'src/chart.ts', state: 'notRevertable', reason: 'changedByUser', forceRestorable: true };
/** The core's common shape: one file the agent changed is revertable, so the files choice is open; two were changed
 *  by hand after it and may be restored anyway, one may not be. */
const handEdited = (over = {}) => {
  const files = [
    { path: 'src/theme.ts', state: 'revertable' },
    SETTINGS,
    CHART,
    { path: 'assets/logo.png', state: 'notRevertable', reason: 'binaryOrOversized' },
  ];
  return preview({ turns: [turn('t1', 1, files)], files, ...over });
};
/** No file is revertable and the only refusal is the hand edits': the core closes the files choice and copies the
 *  files' reason onto their turn. */
const onlyHandEdited = (over = {}) =>
  preview({
    turns: [turn('t1', 1, [SETTINGS, CHART])],
    files: [SETTINGS, CHART],
    choices: [
      { mode: 'conversationOnly', available: true, reasons: [] },
      { mode: 'conversationAndFiles', available: false, reasons: ['someFilesNotRevertable'] },
    ],
    ...over,
  });
const checkboxes = () =>
  [...dialog().querySelectorAll('input[type="checkbox"]')].map((input) => [
    input.closest('label').textContent,
    input.checked,
  ]);
const checkedBoxes = () => checkboxes().map(([, checked]) => checked);
const checkbox = (label) =>
  [...dialog().querySelectorAll('label')]
    .find((entry) => entry.textContent === label)
    ?.querySelector('input[type="checkbox"]');
const reapplyNote = () => dialog().querySelector('.message-undo-force-note')?.textContent ?? '';
const committedUndo = () => ({ outcome: { kind: 'committed' }, removedTurns: 2, removedMessages: 4, revertedFiles: 1 });

test('files changed by hand stay as they are by default, and no undo sends a force', async (t) => {
  pointer(false);
  const calls = host({ previewUndo: () => handEdited(), undoToPoint: committedUndo });
  await mount(t, { sessionId: 's-hand-default', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.deepEqual(
    checkboxes(),
    [
      ['All', false],
      ['src/settings.tsx', false],
      ['src/chart.ts', false],
    ],
    'the files choice is open and still offers them; only the files that may be restored anyway can be picked'
  );
  assert.equal(button('Conversation + files').disabled, false);
  assert.equal(dialog().querySelector('legend').textContent, 'Files changed by hand');
  assert.equal(fact('Files'), '1 reverted, 3 kept');
  assert.equal(reapplyNote(), '');
  await click(button('Conversation + files'));
  await settle();
  const [, request] = calls.undos[0];
  assert.equal(request.mode, 'conversationAndFiles');
  assert.deepEqual(Object.keys(request).sort(), ['mode', 'opId', 'position', 'previewToken']);
});

test('picking one file changed by hand names Reapply, leaves the others, and sends that path', async (t) => {
  pointer(false);
  const calls = host({ previewUndo: () => handEdited(), undoToPoint: committedUndo });
  await mount(t, { sessionId: 's-hand-one', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(checkbox('src/chart.ts'));
  assert.equal(checkbox('All').indeterminate, true, 'some, not all, are picked');
  assert.equal(reapplyNote(), 'Reapply brings your edits back');
  assert.equal(fact('Files'), '2 reverted, 2 kept', 'the picked file moves from kept to reverted');
  await click(button('Conversation + files'));
  await settle();
  const [, request] = calls.undos[0];
  assert.equal(request.mode, 'conversationAndFiles');
  assert.deepEqual(request.forcePaths, ['src/chart.ts']);
  assert.equal(request.forceAllModified, undefined);
});

test('picking every file changed by hand, at once or one by one, still names each path, never all modified', async (t) => {
  pointer(false);
  const calls = host({ previewUndo: () => handEdited(), undoToPoint: committedUndo });
  await mount(t, { sessionId: 's-hand-all', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(checkbox('All'));
  assert.deepEqual(checkedBoxes(), [true, true, true]);
  await click(checkbox('src/settings.tsx'));
  assert.deepEqual(checkedBoxes(), [false, false, true]);
  await click(checkbox('src/settings.tsx'));
  assert.equal(checkbox('All').checked, true);
  await click(button('Conversation + files'));
  await settle();
  const [, request] = calls.undos[0];
  assert.deepEqual(request.forcePaths, ['src/settings.tsx', 'src/chart.ts']);
  assert.equal('forceAllModified' in request, false);
});

test('a files choice closed only by hand edits opens once one is picked', async (t) => {
  pointer(false);
  const calls = host({ previewUndo: () => onlyHandEdited(), undoToPoint: committedUndo });
  await mount(t, { sessionId: 's-hand-closed', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.equal(button('Conversation + files').disabled, true);
  assert.equal(fact('Files'), 'Cannot be reverted');
  await click(checkbox('src/settings.tsx'));
  assert.equal(button('Conversation + files').disabled, false);
  assert.equal(fact('Files'), '1 reverted, 1 kept');
  await click(button('Conversation + files'));
  await settle();
  assert.deepEqual(calls.undos[0][1].forcePaths, ['src/settings.tsx']);
});

test('a hard refusal stays blocking: nothing can be picked and the files choice stays closed', async (t) => {
  pointer(false);
  const closed = (reasons, turnReason) =>
    onlyHandEdited({
      turns: [turn('t1', 1, [SETTINGS, CHART], turnReason)],
      choices: [
        { mode: 'conversationOnly', available: true, reasons: [] },
        { mode: 'conversationAndFiles', available: false, reasons },
      ],
    });
  // The second shape: a turn-wide refusal the core reports under the files' own reason.
  const shapes = [closed(['reviewUnsealed'], 'reviewUnsealed'), closed(['someFilesNotRevertable'], 'recordMissing')];
  host({ previewUndo: () => shapes[0], undoToPoint: committedUndo });
  await mount(t, { sessionId: 's-hand-refused', item: prompt('m1') });
  const rows = ['Cannot be reverted · Record still being written', 'Cannot be reverted · No record'];
  for (const [index, shape] of shapes.entries()) {
    host({ previewUndo: () => shape, undoToPoint: committedUndo });
    await click(button('Undo'));
    await settle();
    assert.deepEqual(checkboxes(), []);
    assert.equal(button('Conversation + files').disabled, true);
    assert.equal(fact('Files'), rows[index]);
    await click(button('Cancel'));
  }
});

const filesRow = async (t, sessionId, shape) => {
  host({ previewUndo: () => preview(shape), undoToPoint: committedUndo });
  await mount(t, { sessionId, item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  return fact('Files');
};

test('turns whose changes went unrecorded say the files cannot be reverted, not that nothing changed', async (t) => {
  pointer(false);
  const row = await filesRow(t, 's-unrecorded', {
    turns: [turn('t1', 1, [], 'recordMissing'), turn('t2', 2, [], 'inherited')],
    files: [],
    choices: [
      { mode: 'conversationOnly', available: true, reasons: [] },
      { mode: 'conversationAndFiles', available: false, reasons: ['someFilesNotRevertable'] },
    ],
  });
  assert.equal(row, 'Cannot be reverted · No record · Earlier session');
});

test('files that are all reverted already say so', async (t) => {
  pointer(false);
  const reverted = { path: 'src/theme.ts', state: 'alreadyReverted' };
  const row = await filesRow(t, 's-all-reverted', {
    turns: [turn('t1', 1, [reverted])],
    files: [reverted],
    choices: [
      { mode: 'conversationOnly', available: true, reasons: [] },
      { mode: 'conversationAndFiles', available: false, reasons: ['noRevertableFiles'] },
    ],
  });
  assert.equal(row, 'Already reverted');
});

test('a running turn with no files yet says its files are reverted once it stops', async (t) => {
  pointer(false);
  const row = await filesRow(t, 's-running-files', {
    removedTurns: 1,
    turns: [turn('turn-1', 1, [], 'reviewUnsealed')],
    files: [],
    stoppedWork: { runningTurn: { id: 'turn-1', label: 'Running turn' }, agentTasks: [], shellJobs: [] },
  });
  assert.equal(button('Conversation + files').disabled, false);
  assert.equal(row, 'Reverted once stopped');
});

test('a count of one reads in the singular where the language inflects it', async (t) => {
  pointer(false);
  const { default: i18n } = await import('./i18n.ts');
  const { readFileSync } = await import('node:fs');
  const fr = JSON.parse(readFileSync(new URL('./locales/fr.json', import.meta.url), 'utf8'));
  i18n.addResourceBundle('fr', 'translation', fr);
  await i18n.changeLanguage('fr');
  t.after(() => i18n.changeLanguage('en'));
  const handEdit = { path: 'src/settings.tsx', state: 'notRevertable', reason: 'changedByUser' };
  const files = [{ path: 'src/theme.ts', state: 'revertable' }, handEdit];
  host({
    previewUndo: () =>
      preview({
        removedTurns: 1,
        turns: [turn('t1', 1, files)],
        files,
        discardedQueuedMessages: { count: 1, texts: ['also fix the legend'] },
      }),
    undoToPoint: committedUndo,
  });
  const { element } = await mount(t, { sessionId: 's-singular', item: prompt('m1') });
  await click(element.querySelector('button[data-undo-position]'));
  await settle();
  assert.deepEqual(
    facts().map(([, value]) => value),
    ['1 tour supprimé', '1 supprimé', '1 rétabli, 1 conservé']
  );
});

test('a new preview token clears the files picked on the last one', async (t) => {
  pointer(false);
  let scope = 'scope-1';
  host({ previewUndo: () => handEdited({ previewToken: `token-${scope}` }), undoToPoint: committedUndo });
  t.after(() => defaultSessionLaneStore.clear());
  const land = (undoScope) =>
    act(async () => {
      scope = undoScope;
      defaultSessionLaneStore.apply({
        sessionId: 's-hand-token',
        frameSource: 'live',
        snapshot: { sessionId: 's-hand-token', busy: false, items: [prompt('m1')], undoScope },
      });
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
  await land('scope-1');
  await mount(t, { sessionId: 's-hand-token', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(checkbox('src/chart.ts'));
  assert.notEqual(reapplyNote(), '');
  await land('scope-2');
  await settle();
  assert.deepEqual(checkedBoxes(), [false, false, false]);
  assert.equal(reapplyNote(), '');
});

test('thread/undo params carry a force only when one is asked, and a retry never does', () => {
  const fresh = { position: 'pos-m1', previewToken: 'token-1', mode: 'conversationAndFiles', opId: 'op-1' };
  assert.deepEqual(undoParams('th', fresh), { threadId: 'th', ...fresh });
  assert.deepEqual(undoParams('th', { ...fresh, forcePaths: [] }), { threadId: 'th', ...fresh });
  assert.deepEqual(undoParams('th', { ...fresh, forcePaths: ['src/chart.ts'] }), {
    threadId: 'th',
    ...fresh,
    forcePaths: ['src/chart.ts'],
  });
  assert.deepEqual(undoParams('th', { opId: 'op-1' }), { threadId: 'th', opId: 'op-1' });
});

const SHARED_FOLDER = [{ scope: 'commandChanges', reason: 'sharedFolder' }];
const SHARED_FOLDER_LINE =
  'Command changes in a folder shared with another session were not tracked and are not undone.';

test('the preview lists command changes in a shared folder as excluded', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview({ notCoveredScopes: SHARED_FOLDER }), undoToPoint: committedUndo });
  await mount(t, { sessionId: 's-shared-preview', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.equal(fact('Excluded'), 'Shared-folder command changes');
});

/** A forced undo of two turns that both changed src/chart.ts, committed, with its receipt on the thread. The core's
 *  turn records answer `getTurnChanges` / `reapplyTurnChanges`; `leftOnReapply` names a path the reapply leaves. */
async function forcedReceipt(t, sessionId, leftOnReapply = '') {
  pointer(false);
  const calls = host({ previewUndo: () => handEdited(), undoToPoint: committedUndo });
  const records = {
    'cp-1': { revision: 3, files: [{ path: 'src/chart.ts', state: 'reverted' }] },
    'cp-2': {
      revision: 5,
      files: [
        { path: 'src/theme.ts', state: 'reverted' },
        { path: 'src/chart.ts', state: 'reverted' },
      ],
    },
  };
  const capabilities = [];
  window.mixdogDesktop.invokeCapability = async ({ capability, args }) => {
    capabilities.push([capability, args]);
    const checkpointId = capability === 'getTurnChanges' ? args[0].checkpointId : args[0];
    const record = records[checkpointId];
    let undoResult;
    if (capability === 'reapplyTurnChanges') {
      record.revision += 1;
      const left = args[1] === leftOnReapply;
      if (!left)
        record.files = record.files.map((file) => (file.path === args[1] ? { ...file, state: 'applied' } : file));
      undoResult = {
        status: left ? 'partial' : 'complete',
        outcomes: [{ path: args[1], status: left ? 'left_untouched_conflict' : 'restored_in_place' }],
        notCoveredScopes: [],
      };
    }
    const files = record.files.map((file) => ({ ...file, status: 'M', revertable: true }));
    return {
      value: {
        status: 'ready',
        checkpointId,
        revision: record.revision,
        root: '',
        files,
        canUndo: true,
        canReapply: true,
        undoResult,
      },
    };
  };
  t.after(() => defaultSessionLaneStore.clear());
  const items = [
    prompt('m1'),
    { kind: 'turndone', id: 'd1', checkpointId: 'cp-1' },
    prompt('m2'),
    { kind: 'turndone', id: 'd2', checkpointId: 'cp-2' },
  ];
  await act(async () => {
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: { sessionId, busy: false, items, undoScope: 'scope-forced' },
    });
    await new Promise((resolve) => window.requestAnimationFrame(resolve));
  });
  const view = await mount(t, { sessionId, item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(checkbox('src/chart.ts'));
  await click(button('Conversation + files'));
  await settle();
  const { opId } = calls.undos[0][1];
  await view.render({
    sessionId,
    item: prompt('m1'),
    pendingUndo: {
      opId,
      position: 'pos-m1',
      mode: 'conversationAndFiles',
      phase: 'installing',
      receipt: {
        ...committedUndo(),
        notCoveredScopes: SHARED_FOLDER,
        forcedFiles: [{ path: 'src/chart.ts', checkpoints: ['cp-1', 'cp-2'] }],
      },
    },
  });
  await settle();
  return { element: view.element, capabilities, view, opId, records };
}

const bandLine = (element) => element.querySelector('.message-undo-band-text')?.textContent ?? '';

test('a forced undo’s receipt names the files restored over hand edits; Reapply puts the edits back', async (t) => {
  const { element, capabilities } = await forcedReceipt(t, 's-forced-receipt');
  assert.equal(bandLine(element), 'Conversation undone · files changed by hand were restored');
  assert.equal(element.querySelector('.message-undo-band-note').textContent, SHARED_FOLDER_LINE);
  await moreDetails(element);
  assert.deepEqual(
    [...element.querySelectorAll('.message-undo-band-details li')].map((entry) => entry.textContent),
    ['src/chart.ts · restored over your edits']
  );
  await click(button('Reapply'));
  await settle();
  assert.deepEqual(
    capabilities.filter(([capability]) => capability === 'reapplyTurnChanges').map(([, args]) => args),
    [
      ['cp-1', 'src/chart.ts', 3],
      ['cp-2', 'src/chart.ts', 5],
    ],
    'oldest turn first, only the forced file, each at its record’s revision'
  );
  assert.equal(bandLine(element), 'Conversation undone · your edits were reapplied');
  assert.equal(button('Reapply'), undefined);
});

test('a Reapply the core leaves partly undone says so and stays offered', async (t) => {
  const { element } = await forcedReceipt(t, 's-forced-left', 'src/chart.ts');
  await click(button('Reapply'));
  await settle();
  assert.equal(bandLine(element), 'Couldn’t reapply · some files were left as they are');
  assert.ok(button('Reapply'));
});

test('a superseded operation’s forced files retire, and a deleted session’s go', async (t) => {
  const sessionId = 's-forced-superseded';
  const { capabilities, view, opId } = await forcedReceipt(t, sessionId);
  await view.render({
    sessionId,
    item: prompt('m1'),
    pendingUndo: {
      opId: 'op-next',
      position: 'pos-m1',
      mode: 'conversationAndFiles',
      phase: 'installing',
      receipt: { ...committedUndo(), forcedFiles: [{ path: 'src/chart.ts', checkpoints: ['cp-2'] }] },
    },
  });
  await settle();
  const reapplies = () => capabilities.filter(([capability]) => capability === 'reapplyTurnChanges');
  await act(async () => reapplyForcedFiles(sessionId, opId));
  assert.equal(reapplies().length, 0, 'the superseded operation keeps no forced files');
  await act(async () => releaseSessionUndo(sessionId));
  await act(async () => reapplyForcedFiles(sessionId, 'op-next'));
  assert.equal(reapplies().length, 0, 'the deleted session keeps no forced files');
});

test('a Reapply reply for a session deleted meanwhile asks nothing more and publishes nothing', async (t) => {
  const sessionId = 's-forced-released';
  const { element, opId, capabilities } = await forcedReceipt(t, sessionId, 'src/chart.ts');
  const { subscribeReviewInvalidation } = await import('./review-invalidation.ts');
  const published = [];
  const stopReview = subscribeReviewInvalidation(sessionId, () => published.push('review'));
  const onGit = () => published.push('git');
  window.addEventListener('mixdog:git-changed', onGit);
  t.after(() => {
    stopReview();
    window.removeEventListener('mixdog:git-changed', onGit);
  });
  const before = capabilities.length;
  await act(async () => {
    const reapplying = reapplyForcedFiles(sessionId, opId);
    releaseSessionUndo(sessionId);
    await reapplying;
  });
  await settle();
  assert.deepEqual(
    capabilities.slice(before).map(([capability, args]) => [capability, args[0]?.checkpointId ?? args[0]]),
    [['getTurnChanges', 'cp-1']],
    'only the read already out when the session went; no Reapply follows its reply'
  );
  assert.deepEqual(published, [], 'no invalidation for a released session');
  assert.doesNotMatch(bandText(element), /Couldn’t reapply/, 'and no line behind');
});

test('Reapply uses checkpoints from the core receipt even when a running turn had no turndone at confirm time', async (t) => {
  pointer(false);
  const calls = host({ previewUndo: () => handEdited(), undoToPoint: committedUndo });
  const records = {
    'cp-1': { revision: 2, files: [{ path: 'src/chart.ts', state: 'reverted' }] },
    'cp-running': { revision: 4, files: [{ path: 'src/chart.ts', state: 'reverted' }] },
  };
  const capabilities = [];
  window.mixdogDesktop.invokeCapability = async ({ capability, args }) => {
    capabilities.push([capability, args]);
    const checkpointId = capability === 'getTurnChanges' ? args[0].checkpointId : args[0];
    const record = records[checkpointId];
    let undoResult;
    if (capability === 'reapplyTurnChanges') {
      record.revision += 1;
      record.files = record.files.map((file) => (file.path === args[1] ? { ...file, state: 'applied' } : file));
      undoResult = {
        status: 'complete',
        outcomes: [{ path: args[1], status: 'restored_in_place' }],
        notCoveredScopes: [],
      };
    }
    return {
      value: {
        status: 'ready',
        checkpointId,
        revision: record.revision,
        root: '',
        files: record.files.map((file) => ({ ...file, status: 'M', revertable: true })),
        canUndo: true,
        canReapply: true,
        undoResult,
      },
    };
  };
  t.after(() => defaultSessionLaneStore.clear());
  // At confirm time, turn 2 is still running and has no turndone item yet.
  const items = [prompt('m1'), { kind: 'turndone', id: 'd1', checkpointId: 'cp-1' }, prompt('m2')];
  await act(async () => {
    defaultSessionLaneStore.apply({
      sessionId: 's-forced-running',
      frameSource: 'live',
      snapshot: { sessionId: 's-forced-running', busy: true, items, undoScope: 'scope-running' },
    });
    await new Promise((resolve) => window.requestAnimationFrame(resolve));
  });
  const view = await mount(t, { sessionId: 's-forced-running', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(checkbox('src/chart.ts'));
  await click(button('Conversation + files'));
  await settle();
  const { opId } = calls.undos[0][1];
  await view.render({
    sessionId: 's-forced-running',
    item: prompt('m1'),
    pendingUndo: {
      opId,
      position: 'pos-m1',
      mode: 'conversationAndFiles',
      phase: 'installing',
      receipt: {
        ...committedUndo(),
        forcedFiles: [{ path: 'src/chart.ts', checkpoints: ['cp-1', 'cp-running'] }],
      },
    },
  });
  await settle();
  await click(button('Reapply'));
  await settle();
  assert.deepEqual(
    capabilities.filter(([capability]) => capability === 'reapplyTurnChanges').map(([, args]) => args),
    [
      ['cp-1', 'src/chart.ts', 2],
      ['cp-running', 'src/chart.ts', 4],
    ],
    'must reapply the stopped running turn checkpoint from the core receipt, not only confirm-time turndones'
  );
  assert.equal(bandLine(view.element), 'Conversation undone · your edits were reapplied');
  assert.equal(button('Reapply'), undefined);
});

test('forced-file Reapply survives dismissing the receipt line, works on another device with empty localStorage, and clears when evicted', async (t) => {
  pointer(false);
  window.localStorage.clear();
  host({ previewUndo: () => handEdited(), undoToPoint: committedUndo });
  let evicted = false;
  const records = {
    'cp-a': { revision: 1, files: [{ path: 'src/chart.ts', state: 'reverted' }] },
    'cp-b': { revision: 2, files: [{ path: 'src/chart.ts', state: 'reverted' }] },
  };
  const reapplied = [];
  window.mixdogDesktop.invokeCapability = async ({ capability, args }) => {
    const checkpointId = capability === 'getTurnChanges' ? args[0].checkpointId : args[0];
    if (evicted) {
      return {
        value: { status: 'missing', checkpointId, revision: 0, root: '', files: [], canUndo: false, canReapply: false },
      };
    }
    const record = records[checkpointId];
    let undoResult;
    if (capability === 'reapplyTurnChanges') {
      reapplied.push([checkpointId, args[1], args[2]]);
      record.revision += 1;
      record.files = record.files.map((file) => (file.path === args[1] ? { ...file, state: 'applied' } : file));
      undoResult = {
        status: 'complete',
        outcomes: [{ path: args[1], status: 'restored_in_place' }],
        notCoveredScopes: [],
      };
    }
    return {
      value: {
        status: 'ready',
        checkpointId,
        revision: record.revision,
        root: '',
        files: record.files.map((file) => ({ ...file, status: 'M', revertable: true })),
        canUndo: true,
        canReapply: true,
        undoResult,
      },
    };
  };
  const { publishReviewInvalidation } = await import('./review-invalidation.ts');
  // Another device (empty localStorage) sees the durable receipt even after cutPosition was cleared by a new turn.
  const pendingUndo = {
    opId: 'op-other-device',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'installing',
    receipt: {
      outcome: { kind: 'committed' },
      removedTurns: 2,
      removedMessages: 4,
      revertedFiles: 1,
      notCoveredScopes: SHARED_FOLDER,
      forcedFiles: [{ path: 'src/chart.ts', checkpoints: ['cp-a', 'cp-b'] }],
    },
  };
  const view = await mount(t, { sessionId: 's-other-device', item: prompt('m1'), pendingUndo });
  await settle();
  assert.equal(bandLine(view.element), 'Conversation undone · files changed by hand were restored');
  assert.ok(button('Reapply'), 'another device with empty localStorage must see Reapply from the core receipt');

  // Dismissing the receipt line hides the non-recovery note, keeps Reapply available while the core keeps the edits,
  // and removes the close control so it does not look like it hides Reapply.
  await click(view.element.querySelector('.message-undo-band-close'));
  await settle();
  assert.equal(view.element.querySelector('.message-undo-band-note'), null);
  assert.equal(bandLine(view.element), 'Files changed by hand were restored');
  assert.ok(button('Reapply'), 'dismissing the receipt line must not discard the way back to forced edits');
  assert.equal(
    view.element.querySelector('.message-undo-band-close'),
    null,
    'once only the recoverable Reapply line remains, no close button should suggest hiding it'
  );

  // Reapply works even after dismissing and with no localStorage forced metadata.
  await click(button('Reapply'));
  await settle();
  assert.deepEqual(reapplied, [
    ['cp-a', 'src/chart.ts', 1],
    ['cp-b', 'src/chart.ts', 2],
  ]);
  assert.equal(bandLine(view.element), 'Conversation undone · your edits were reapplied');
  assert.equal(button('Reapply'), undefined);
  assert.ok(
    view.element.querySelector('.message-undo-band-close'),
    'after edits are reapplied, the confirmation line can be closed'
  );
  await click(view.element.querySelector('.message-undo-band-close'));
  await settle();
  assert.equal(view.element.querySelector('.message-undo-band'), null);

  // On a third device whose checkpoints have been evicted by the core, the recovery line disappears.
  evicted = true;
  await mount(t, {
    sessionId: 's-evicted-device',
    item: prompt('m1'),
    pendingUndo: { ...pendingUndo, opId: 'op-evicted-device' },
  });
  await settle();
  publishReviewInvalidation('s-evicted-device');
  await settle();
  assert.equal(button('Reapply'), undefined, 'evicted forced checkpoints must stop offering Reapply');
});

test('Reapply with several forced files keeps each file in its own oldest-first checkpoint order', async (t) => {
  pointer(false);
  const state = {
    'cp-1': { 'b.txt': 'reverted' },
    'cp-2': { 'a.txt': 'reverted', 'b.txt': 'reverted' },
  };
  let rev = 1;
  const calls = [];
  const snapshot = (checkpointId, undoResult) => ({
    ok: true,
    value: {
      status: 'ready',
      checkpointId,
      revision: rev,
      root: '',
      files: Object.entries(state[checkpointId]).map(([path, fileState]) => ({
        path,
        oldPath: '',
        status: 'modified',
        state: fileState,
        added: 1,
        removed: 0,
        patch: '',
        binary: false,
        truncated: false,
      })),
      canUndo: false,
      canReapply: true,
      ...(undoResult ? { undoResult } : {}),
    },
  });
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  window.mixdogDesktop.invokeCapability = async ({ capability, args }) => {
    if (capability === 'getTurnChanges') return snapshot(args[0].checkpointId);
    if (capability === 'reapplyTurnChanges') {
      const [checkpointId, filePath] = args;
      calls.push([checkpointId, filePath]);
      // Reapplying b.txt at cp-2 before cp-1 must fail as left_untouched, just like the real core.
      if (checkpointId === 'cp-2' && filePath === 'b.txt' && state['cp-1']['b.txt'] !== 'applied') {
        return snapshot(checkpointId, {
          outcomes: [{ path: filePath, status: 'left_untouched_mismatch' }],
          revertedCount: 0,
          leftUntouchedCount: 1,
        });
      }
      state[checkpointId][filePath] = 'applied';
      rev += 1;
      return snapshot(checkpointId, {
        outcomes: [{ path: filePath, status: 'reapplied' }],
        revertedCount: 1,
        leftUntouchedCount: 0,
      });
    }
    return { value: {} };
  };
  const pendingUndo = {
    opId: 'op-multi-file-order',
    position: 'm1',
    mode: 'conversationAndFiles',
    phase: 'installing',
    receipt: {
      outcome: { kind: 'committed' },
      removedTurns: 2,
      removedMessages: 4,
      revertedFiles: 2,
      forcedFiles: [
        { path: 'a.txt', checkpoints: ['cp-2'] },
        { path: 'b.txt', checkpoints: ['cp-1', 'cp-2'] },
      ],
    },
  };
  const view = await mount(t, { sessionId: 's-multi-order', item: prompt('m1'), pendingUndo });
  await settle();
  assert.equal(
    view.element.querySelector('.message-undo-band-close'),
    null,
    'a Reapply-only forced band must not show a close button that cannot hide Reapply'
  );
  await click(button('Reapply'));
  await settle();
  const bCalls = calls.filter(([, p]) => p === 'b.txt').map(([cp]) => cp);
  assert.deepEqual(bCalls, ['cp-1', 'cp-2'], 'b.txt must reapply oldest-first (cp-1 then cp-2)');
  assert.equal(state['cp-2']['a.txt'], 'applied');
  assert.equal(state['cp-1']['b.txt'], 'applied');
  assert.equal(state['cp-2']['b.txt'], 'applied');
  assert.equal(bandLine(view.element), 'Conversation undone · your edits were reapplied');
  assert.equal(button('Reapply'), undefined);
});

test('Reapply reaches hand edits behind a rename listed under its new path', async (t) => {
  pointer(false);
  const rows = {
    'cp-1': { path: 'b.txt', oldPath: 'a.txt', status: 'renamed', state: 'reverted' },
    'cp-2': { path: 'a.txt', oldPath: '', status: 'added', state: 'reverted' },
  };
  let rev = 1;
  const calls = [];
  const snapshot = (checkpointId, undoResult) => ({
    ok: true,
    value: {
      status: 'ready',
      checkpointId,
      revision: rev,
      root: '',
      files: [{ ...rows[checkpointId], added: 1, removed: 0, patch: '', binary: false, truncated: false }],
      canUndo: false,
      canReapply: true,
      ...(undoResult ? { undoResult } : {}),
    },
  });
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  window.mixdogDesktop.invokeCapability = async ({ capability, args }) => {
    if (capability === 'getTurnChanges') return snapshot(args[0].checkpointId);
    if (capability === 'reapplyTurnChanges') {
      const [checkpointId, filePath] = args;
      calls.push([checkpointId, filePath]);
      rows[checkpointId].state = 'applied';
      rev += 1;
      return snapshot(checkpointId, {
        outcomes: [{ path: filePath, status: 'reapplied' }],
        revertedCount: 1,
        leftUntouchedCount: 0,
      });
    }
    return { value: {} };
  };
  const pendingUndo = {
    opId: 'op-rename-source',
    position: 'm1',
    mode: 'conversationAndFiles',
    phase: 'installing',
    receipt: {
      outcome: { kind: 'committed' },
      removedTurns: 1,
      removedMessages: 2,
      revertedFiles: 2,
      forcedFiles: [{ path: 'a.txt', checkpoints: ['cp-1', 'cp-2'] }],
    },
  };
  const view = await mount(t, { sessionId: 's-rename-source', item: prompt('m1'), pendingUndo });
  await settle();
  await click(button('Reapply'));
  await settle();
  assert.deepEqual(calls, [
    ['cp-1', 'b.txt'],
    ['cp-2', 'a.txt'],
  ]);
  assert.equal(bandLine(view.element), 'Conversation undone · your edits were reapplied');
});

test('running work the undo stops is listed behind details', async (t) => {
  pointer(false);
  host({
    previewUndo: () =>
      preview({
        stoppedWork: {
          runningTurn: { id: 'turn-3', label: 'Fixing the chart colours' },
          agentTasks: [{ id: 'a1', label: 'Contrast check' }],
          shellJobs: [{ id: 'j1', label: 'npm run test -- --watch' }],
        },
      }),
    undoToPoint: () => ({}),
  });
  await mount(t, { sessionId: 's-work', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.deepEqual(details().slice(2), [
    'Running turn Will be stopped',
    'Contrast check Will be stopped',
    'npm run test -- --watch Will be stopped',
  ]);
});

test('while an undo is pending the band names its phase; needing attention retries with only the operation id', async (t) => {
  pointer(false);
  const calls = host({
    previewUndo: () => preview(),
    undoToPoint: () => ({ outcome: { kind: 'committed' }, removedTurns: 1, removedMessages: 2 }),
  });
  const pending = (phase, receipt) => ({
    opId: 'op-retry',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase,
    ...(receipt ? { receipt } : {}),
  });
  const band = () => document.querySelector('.message-undo-band')?.textContent ?? '';
  const { element, render } = await mount(t, {
    sessionId: 's-pending',
    item: prompt('m1'),
    pendingUndo: pending('stopping'),
  });
  assert.equal(band(), 'Stopping work… · Read-onlyCancel undo');
  assert.equal(button('Undo'), undefined, 'no second undo while one runs');
  await render({ sessionId: 's-pending', item: prompt('m1'), pendingUndo: pending('installing') });
  assert.equal(band(), 'Undoing… · Read-only', 'past stopping it can no longer be cancelled from here');
  await render({ sessionId: 's-pending', item: prompt('m1'), pendingUndo: pending('abandoning') });
  assert.equal(band(), 'Restoring files… · Read-only');
  await render({
    sessionId: 's-pending',
    item: prompt('m1'),
    pendingUndo: pending('needsAttention', {
      outcome: {
        kind: 'needsAttention',
        reason: 'backgroundWorkNotStopped',
        paths: ['src/theme.ts'],
        jobIds: ['job-7'],
        jobs: [{ id: 'job-7', label: 'npm run dev', kind: 'shellJob' }],
      },
      removedTurns: 0,
      removedMessages: 0,
      revertedFiles: 0,
    }),
  });
  assert.equal(band(), 'Couldn’t finish the undo · background work didn’t stopMore detailsRetryCancel undo');
  await moreDetails(element);
  assert.deepEqual(
    [...element.querySelectorAll('.message-undo-band-details li')].map((entry) => entry.textContent),
    ['File src/theme.ts', 'Job npm run dev'],
    'work is named by its label, never its id'
  );
  await click(button('Retry'));
  await settle();
  assert.deepEqual(calls.undos, [['s-pending', { opId: 'op-retry' }]]);
  await render({ sessionId: 's-pending', item: prompt('m1'), pendingUndo: null });
  assert.equal(band(), '');
  assert.ok(button('Undo'), 'the action comes back once the undo is done');
});

test('Cancel undo abandons the pending operation; files the reader changed are named behind details', async (t) => {
  pointer(false);
  const calls = host({
    previewUndo: () => preview(),
    undoToPoint: () => ({}),
    abandonUndo: () => ({
      outcome: { kind: 'abandoned', reason: 'userAbandoned', paths: ['src/theme.ts'] },
      removedTurns: 0,
      removedMessages: 0,
      revertedFiles: 0,
    }),
  });
  const stopping = { opId: 'op-9', position: 'pos-m1', mode: 'conversationAndFiles', phase: 'stopping' };
  const { element, render } = await mount(t, { sessionId: 's-abandon', item: prompt('m1'), pendingUndo: stopping });
  await click(button('Cancel undo'));
  await settle();
  assert.deepEqual(calls.abandons, [['s-abandon', 'op-9']]);
  await render({
    sessionId: 's-abandon',
    item: prompt('m1'),
    pendingUndo: {
      ...stopping,
      phase: 'abandoning',
      receipt: {
        outcome: { kind: 'abandoned', reason: 'userAbandoned', paths: ['src/theme.ts'] },
        removedTurns: 0,
        removedMessages: 0,
        revertedFiles: 0,
      },
    },
  });
  assert.equal(bandText(element), 'Undo cancelled · some files were left as they areMore details');
  assert.equal(element.querySelector('.message-undo-band').dataset.tone, undefined, 'the reader asked for it');
  await moreDetails(element);
  assert.equal(element.querySelector('.message-undo-band-details').textContent, 'src/theme.ts');
  assert.equal(markerText(element), '', 'nothing was cut');
});

/** An abandoned receipt: why, and the files it names. */
const abandoned = (reason, paths = [], detail) => ({
  outcome: { kind: 'abandoned', reason, paths, ...(detail ? { detail } : {}) },
  removedTurns: 0,
  removedMessages: 0,
  revertedFiles: 0,
});

test('Cancel undo works while this device’s own undo is stopping work; its reply ends as cancelled, not failed', async (t) => {
  pointer(false);
  let reject;
  const calls = host({
    previewUndo: () => preview(),
    undoToPoint: () =>
      new Promise((_resolve, fail) => {
        reject = fail;
      }),
    abandonUndo: () => abandoned('userAbandoned'),
  });
  const { element, render } = await mount(t, { sessionId: 's-own-stop', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(button('Conversation + files'));
  await settle();
  const { opId } = calls.undos[0][1];
  const pending = { opId, position: 'pos-m1', mode: 'conversationAndFiles', phase: 'stopping' };
  await render({ sessionId: 's-own-stop', item: prompt('m1'), pendingUndo: pending });
  assert.equal(button('Cancel undo').disabled, false, 'the call in flight does not hold the cancel');
  await click(button('Cancel undo'));
  await settle();
  assert.deepEqual(calls.abandons, [['s-own-stop', opId]]);
  await act(async () => reject(undoError('undoCancelled')));
  await settle();
  await render({
    sessionId: 's-own-stop',
    item: prompt('m1'),
    pendingUndo: { ...pending, phase: 'abandoning', receipt: abandoned('userAbandoned') },
  });
  assert.equal(bandText(element), 'Undo cancelled');
});

test('cancelling an undo that needs attention tells the cancel, and no stale attention returns once the receipt goes', async (t) => {
  pointer(false);
  const attention = {
    outcome: { kind: 'needsAttention', reason: 'fileConflict', paths: ['src/theme.ts'], jobIds: [], jobs: [] },
    removedTurns: 0,
    removedMessages: 0,
    revertedFiles: 0,
  };
  const calls = host({
    previewUndo: () => preview(),
    undoToPoint: () => attention,
    abandonUndo: () => abandoned('userAbandoned'),
  });
  const { element, render } = await mount(t, { sessionId: 's-attend', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(button('Conversation + files'));
  await settle();
  const { opId } = calls.undos[0][1];
  const pending = {
    opId,
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'needsAttention',
    receipt: attention,
  };
  const props = { sessionId: 's-attend', item: prompt('m1') };
  await render({ ...props, pendingUndo: pending });
  assert.match(bandText(element), /^Couldn’t finish the undo · a file conflicts/);
  await click(button('Cancel undo'));
  await settle();
  await render({ ...props, pendingUndo: { ...pending, phase: 'abandoning', receipt: abandoned('userAbandoned') } });
  assert.equal(bandText(element), 'Undo cancelled');
  await render({ ...props, pendingUndo: null });
  assert.equal(bandText(element), '', 'no Retry or Cancel on the finished operation');
  assert.equal(button('Retry'), undefined);
});

test('an abandoned undo reads from the receipt on every device and after a reload, until the reader closes it', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const pendingUndo = {
    opId: 'op-elsewhere',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'abandoning',
    receipt: abandoned('fileChanged', ['src/theme.ts']),
  };
  const props = { sessionId: 's-other-abandoned', item: prompt('m1'), pendingUndo };
  const first = await mount(t, props);
  await settle();
  assert.equal(bandText(first.element), 'Couldn’t undo · a file changed in the meantimeMore details');
  const reloaded = await mount(t, props);
  await settle();
  assert.equal(bandText(reloaded.element), 'Couldn’t undo · a file changed in the meantimeMore details');
  await click(reloaded.element.querySelector('.message-undo-band-close'));
  const again = await mount(t, props);
  await settle();
  assert.equal(bandText(again.element), '', 'closed once, it stays closed');
});

test('a cancel refused after the cut says to retry instead', async (t) => {
  pointer(false);
  host({
    previewUndo: () => preview(),
    undoToPoint: () => ({}),
    abandonUndo: () => Promise.reject(undoError('undoAlreadyCut')),
  });
  const attention = {
    opId: 'op-10',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'needsAttention',
    receipt: {
      outcome: { kind: 'needsAttention', reason: 'operationalError', paths: [], jobIds: [], jobs: [] },
      removedTurns: 0,
      removedMessages: 0,
      revertedFiles: 0,
    },
  };
  const { element } = await mount(t, { sessionId: 's-cut', item: prompt('m1'), pendingUndo: attention });
  await click(button('Cancel undo'));
  await settle();
  assert.equal(bandText(element), 'It can’t be cancelled now. Retry to finish it.RetryCancel undo');
});

test('a retry that is refused says why instead of leaving the band as it was', async (t) => {
  pointer(false);
  host({
    previewUndo: () => preview(),
    undoToPoint: () => Promise.reject(undoError('undoPending')),
  });
  const attention = {
    opId: 'op-13',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'needsAttention',
    receipt: {
      outcome: { kind: 'needsAttention', reason: 'operationalError', paths: [], jobIds: [], jobs: [] },
      removedTurns: 0,
      removedMessages: 0,
      revertedFiles: 0,
    },
  };
  const { element } = await mount(t, { sessionId: 's-retry-refused', item: prompt('m1'), pendingUndo: attention });
  const before = bandText(element);
  await click(button('Retry'));
  await settle();
  assert.notEqual(bandText(element), before, 'the refusal is told');
  assert.match(bandText(element), /RetryCancel undo$/);
});

test('a cancel refused because the undo already ended says so in one line', async (t) => {
  pointer(false);
  host({
    previewUndo: () => preview(),
    undoToPoint: () => ({}),
    abandonUndo: () => Promise.reject(undoError('undoNotPending')),
  });
  const stopping = { opId: 'op-11', position: 'pos-m1', mode: 'conversationAndFiles', phase: 'stopping' };
  const { element } = await mount(t, { sessionId: 's-ended', item: prompt('m1'), pendingUndo: stopping });
  await click(button('Cancel undo'));
  await settle();
  assert.equal(bandText(element), 'Couldn’t cancel the undo · it already ended · Read-onlyCancel undo');
});

test('a cancel refused while a retry finishes the undo says it cannot be cancelled now', async (t) => {
  pointer(false);
  host({
    previewUndo: () => preview(),
    undoToPoint: () => ({}),
    abandonUndo: () => Promise.reject(undoError('undoPending')),
  });
  const attention = {
    opId: 'op-12',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'needsAttention',
    receipt: {
      outcome: { kind: 'needsAttention', reason: 'operationalError', paths: [], jobIds: [], jobs: [] },
      removedTurns: 0,
      removedMessages: 0,
      revertedFiles: 0,
    },
  };
  const { element } = await mount(t, { sessionId: 's-retrying', item: prompt('m1'), pendingUndo: attention });
  await click(button('Cancel undo'));
  await settle();
  assert.equal(bandText(element), 'It can’t be cancelled now.RetryCancel undo');
});

test('a cancel whose workspace the core could not verify says the listed files were left as they are', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const detail = 'workspace could not be verified restored; recovery data preserved';
  const pendingUndo = {
    opId: 'op-unverified',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'abandoning',
    receipt: abandoned('userAbandoned', ['src/theme.ts'], detail),
  };
  const { element } = await mount(t, { sessionId: 's-unverified', item: prompt('m1'), pendingUndo });
  await settle();
  assert.equal(bandText(element), 'Undo cancelled · some files were left as they areMore details');
  assert.equal(element.querySelector('.message-undo-band').dataset.tone, undefined, 'not a failure');
  await moreDetails(element);
  assert.deepEqual(
    [...element.querySelectorAll('.message-undo-band-details li')].map((entry) => entry.textContent),
    ['src/theme.ts', detail]
  );
});

test('every refusal of a needs-attention undo is named behind details, each file with why', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const pendingUndo = {
    opId: 'op-refusals',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'needsAttention',
    receipt: {
      outcome: {
        kind: 'needsAttention',
        reason: 'unsafeReplacement',
        paths: ['src/theme.ts', 'src/app.ts', 'src/extra.ts'],
        refusals: [
          { reason: 'unsafeReplacement', paths: ['src/theme.ts'], detail: 'target is a directory' },
          { reason: 'patchMismatch', paths: ['src/app.ts'] },
          { reason: 'rootUnavailable', paths: [] },
        ],
        jobIds: [],
        jobs: [],
      },
      removedTurns: 0,
      removedMessages: 0,
      revertedFiles: 0,
    },
  };
  const { element } = await mount(t, { sessionId: 's-refusals', item: prompt('m1'), pendingUndo });
  await settle();
  assert.equal(
    bandText(element),
    'Couldn’t finish the undo · a file would overwrite other contentMore detailsRetryCancel undo'
  );
  await moreDetails(element);
  assert.deepEqual(
    [...element.querySelectorAll('.message-undo-band-details li')].map((entry) => entry.textContent),
    [
      'src/theme.ts · Restoring it would overwrite other content',
      'target is a directory',
      'src/app.ts · Its contents no longer match the change',
      'The workspace folder is not available',
      'File src/extra.ts',
    ]
  );
});

test('an abandoned undo names every refusal behind its one line', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const pendingUndo = {
    opId: 'op-abandoned-refusals',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'abandoning',
    receipt: {
      outcome: {
        kind: 'abandoned',
        reason: 'filesNotRevertable',
        paths: ['src/theme.ts', 'src/old.ts'],
        refusals: [
          { reason: 'changedByUser', paths: ['src/theme.ts'] },
          { reason: 'renameDestinationExists', paths: ['src/old.ts'] },
        ],
      },
      removedTurns: 0,
      removedMessages: 0,
      revertedFiles: 0,
    },
  };
  const { element } = await mount(t, { sessionId: 's-abandoned-refusals', item: prompt('m1'), pendingUndo });
  await settle();
  assert.equal(bandText(element), 'Couldn’t undo · some files can’t be revertedMore details');
  await moreDetails(element);
  assert.deepEqual(
    [...element.querySelectorAll('.message-undo-band-details li')].map((entry) => entry.textContent),
    ['src/theme.ts · Changed after the agent edited it', 'src/old.ts · A file already has its earlier name']
  );
});

test('a scope that changed reopens the dialog on a fresh preview and says the conversation changed', async (t) => {
  pointer(false);
  const calls = host({
    previewUndo: (count) => preview({ previewToken: `token-${count}` }),
    undoToPoint: () => ({ outcome: { kind: 'scopeChanged' }, removedTurns: 0, removedMessages: 0 }),
  });
  await mount(t, { sessionId: 's-scope', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.doesNotMatch(dialog().textContent, /Conversation changed/);
  await click(button('Conversation + files'));
  await settle();
  assert.equal(calls.previews.length, 2, 'a fresh preview is asked for');
  assert.equal(dialog().querySelector('.message-undo-changed').textContent, 'Conversation changed');
  await click(button('Conversation + files'));
  await settle();
  assert.equal(calls.undos[1][1].previewToken, 'token-2', 'the retry confirms the fresh preview');
  await settle();
  assert.equal(calls.previews.length, 3);
  await click(button('Cancel'));
  assert.equal(
    document.activeElement?.getAttribute('aria-label'),
    'Undo',
    'the reopened dialog gives focus back to the row it was asked from'
  );
});

test('an open dialog follows the thread’s undo scope, so one confirm after the turn settles goes through', async (t) => {
  pointer(false);
  // The core's side: a preview's token is the undo scope it was taken under, and a confirm under another is refused.
  let scope = 'scope-running';
  const calls = host({
    previewUndo: () => preview({ previewToken: `token-${scope}`, removedTurns: scope === 'scope-running' ? 2 : 3 }),
    undoToPoint: (request) =>
      request.previewToken === `token-${scope}`
        ? { outcome: { kind: 'committed' }, removedTurns: 3, removedMessages: 6 }
        : { outcome: { kind: 'scopeChanged' }, removedTurns: 0, removedMessages: 0 },
  });
  t.after(() => defaultSessionLaneStore.clear());
  const land = (snapshot) =>
    act(async () => {
      scope = snapshot.undoScope;
      defaultSessionLaneStore.apply({ sessionId: 's-follow', frameSource: 'live', snapshot });
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
  const running = [prompt('m1'), { kind: 'assistant', id: 'a1', text: 'Working' }];
  const ended = [...running, { kind: 'assistant', id: 'a2', text: 'Done' }];
  await land({ sessionId: 's-follow', busy: true, items: running, undoScope: 'scope-running' });
  await mount(t, { sessionId: 's-follow', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.equal(fact('Conversation'), '2 turns removed');
  await land({ sessionId: 's-follow', busy: true, items: [...running], undoScope: 'scope-running' });
  await settle();
  assert.equal(calls.previews.length, 1, 'rows alone, with the scope unmoved, ask no new preview');
  await land({ sessionId: 's-follow', busy: false, items: ended, undoScope: 'scope-ended' });
  await settle();
  assert.equal(fact('Conversation'), '3 turns removed', 'the dialog shows the conversation as it is');
  // The turn's settlement ends later: nothing the pane shows changes but the scope.
  await land({ sessionId: 's-follow', busy: false, items: ended, undoScope: 'scope-settled' });
  await settle();
  assert.equal(calls.previews.length, 3, 'the turn’s end and its settlement each ask a fresh preview');
  await click(button('Conversation + files'));
  await settle();
  assert.deepEqual(
    calls.undos.map(([, request]) => request.previewToken),
    ['token-scope-settled']
  );
  assert.equal(dialog(), null, 'one confirm does it');
});

test('typed errors show their own reason, never the old rewind message', async (t) => {
  pointer(false);
  host({
    previewUndo: () => Promise.reject(Object.assign(new Error('not implemented'), { code: 'notImplemented' })),
    undoToPoint: () => ({}),
  });
  await mount(t, { sessionId: 's-error', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.match(dialog().textContent, /Undo is not available yet\./);
  assert.doesNotMatch(dialog().textContent, /Could not restore that message/);
  assert.equal(button('Conversation only').disabled, true);
});

test('a dialog error keeps the core’s message behind details, and Tab reaches that disclosure', async (t) => {
  pointer(false);
  host({
    previewUndo: () => Promise.reject(undoError('undoPending', 'undo op-4 holds the session')),
    undoToPoint: () => ({}),
  });
  await mount(t, { sessionId: 's-error-detail', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.equal(dialog().querySelector('.message-undo-error').textContent, 'Couldn’t undo · another undo is running');
  assert.deepEqual(details(), ['undo op-4 holds the session']);
  const summary = dialog().querySelector('summary');
  const last = button('Conversation + files');
  assert.equal(last.disabled, true);
  // The enabled control the dialog ends on is Cancel; Shift+Tab from the disclosure wraps to it, not past it.
  summary.focus();
  const event = new window.KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true });
  await act(async () => summary.dispatchEvent(event));
  assert.equal(event.defaultPrevented, true, 'the disclosure is the first stop of the dialog’s Tab cycle');
  assert.equal(document.activeElement?.textContent, 'Cancel');
});

test('a path several removed turns changed shows the core’s final classification, not one turn’s', async (t) => {
  pointer(false);
  host({
    previewUndo: () =>
      preview({
        turns: [
          turn('t1', 1, [{ path: 'src/theme.ts', state: 'alreadyReverted' }]),
          turn('t2', 2, [{ path: 'src/theme.ts', state: 'revertable' }]),
        ],
        files: [{ path: 'src/theme.ts', state: 'revertable' }],
      }),
    undoToPoint: () => ({}),
  });
  await mount(t, { sessionId: 's-merged-path', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.deepEqual(details(), ['src/theme.ts']);
});

test('queued messages the undo discards are said in one line, their texts behind details', async (t) => {
  pointer(false);
  host({
    previewUndo: () =>
      preview({ discardedQueuedMessages: { count: 2, texts: ['also fix the legend', 'and the axis labels'] } }),
    undoToPoint: () => ({}),
  });
  await mount(t, { sessionId: 's-queued', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.equal(fact('Queued messages'), '2 removed');
  assert.deepEqual(details(), [
    'src/theme.ts',
    'src/settings.tsx Changed by hand',
    'also fix the legend Queued',
    'and the axis labels Queued',
  ]);
});

test('a turn’s own reason shows even when it lists files, unless one of its files already says it', async (t) => {
  pointer(false);
  host({
    previewUndo: () =>
      preview({
        turns: [
          turn('t1', 3, [{ path: 'src/theme.ts', state: 'revertable' }], 'inherited'),
          turn('t2', 4, [{ path: 'src/settings.tsx', state: 'notRevertable', reason: 'changedByUser' }]),
        ],
      }),
    undoToPoint: () => ({}),
  });
  await mount(t, { sessionId: 's-turn-reason', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.deepEqual(details(), ['src/theme.ts', 'src/settings.tsx Changed by hand', 'Turn 3 Earlier session']);
});

let offers = 0;
/** A committed receipt: what it removed and reverted, and where it cut the conversation. */
const committed = (removedTurns, revertedFiles, extra = {}) => ({
  outcome: { kind: 'committed' },
  removedTurns,
  removedMessages: removedTurns * 2,
  revertedFiles,
  cutPosition: { afterItemId: 'a0', afterTurnId: 't0' },
  ...extra,
});
const offer = (text, opId = `op-${++offers}`) =>
  committed(1, 0, {
    restoredPrompt: { opId, device: 'this-pc', text, pastedTexts: {}, pastedImages: {}, attachments: [] },
  });
/** The settled undo as the thread's state carries it, with its receipt. */
const settled = (receipt) => ({
  opId: receipt.restoredPrompt.opId,
  position: 'pos-m1',
  mode: 'conversationOnly',
  phase: 'installing',
  receipt,
});

test('the handed-back prompt fills an empty composer, and never replaces a draft: the band loads it above on request', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => offer('Fix the chart colours') });
  const empty = composer('');
  const first = await mount(t, { sessionId: 's-empty', item: prompt('m1'), steer: empty.steer });
  await click(button('Undo'));
  await settle();
  await click(button('Conversation only'));
  await settle();
  assert.equal(empty.draft(), 'Fix the chart colours');
  assert.doesNotMatch(bandText(first.element), /Draft kept/);

  const drafted = composer('a draft in progress');
  const second = await mount(t, { sessionId: 's-draft', item: prompt('m2'), steer: drafted.steer });
  await act(async () => second.element.querySelector('button[aria-label="Undo"]').click());
  await settle();
  await click(button('Conversation only'));
  await settle();
  assert.equal(drafted.draft(), 'a draft in progress', 'the draft stays as it was');
  assert.match(bandText(second.element), /Draft kept/);
  await click(
    [...second.element.querySelectorAll('.message-undo-band button')].find(
      (entry) => entry.textContent === 'Load restored prompt'
    )
  );
  assert.equal(drafted.draft(), 'Fix the chart colours\na draft in progress', 'the prompt goes above the draft');
  assert.doesNotMatch(bandText(second.element), /Draft kept/);
});

test('a prompt sent with a skill goes back without its header, the skill picked again, by an undo and by a fork', async (t) => {
  pointer(false);
  const { SteerContext } = await import('./steer-actions.ts');
  const { useComposerSteerHandoff } = await import('./use-composer-steer-handoff.ts');
  const { restoreAttachmentsFromRecord } = await import('./composer-attachment-restore.ts');
  const { composerSkillOf, withSelectedSkill } = await import('./composer-skill.ts');
  const { stashedComposerDraft, takeStashedComposerAttachments } = await import('./composer-draft.ts');
  const written = 'look\nat [Pasted text #2] Skill: "mine"\n\nplease';
  const sent = {
    text: withSelectedSkill(written, 'team-review'),
    pastedTexts: { 2: { id: 2, text: 'red, green' } },
    pastedImages: { 1: { id: 1, type: 'image', mediaType: 'image/png', content: 'AAAA', order: 0 } },
  };
  const steer = { draft: { current: null }, canSendNow: false };
  const draftRef = { current: '' };
  const attachmentsRef = { current: [] };
  const ids = { reservedIds: new Set(), sequence: { current: 1 } };
  function Editor() {
    useComposerSteerHandoff({
      held: false,
      activeIdentityScope: { current: 's-skill' },
      recoveryScopeRef: { current: '' },
      draftRef,
      attachmentsRef,
      replaceAttachments() {},
      restoredAttachments: (value, text) => restoreAttachmentsFromRecord(value, text, ids),
      mergeRestoredAttachments(attachments, text) {
        attachmentsRef.current = attachments;
        return text;
      },
      setDraft() {},
      historyNavigation: { current: { index: -1, seed: '' } },
      textarea: { current: null },
      showNotice() {},
      keepSubmissionId() {},
    });
    return null;
  }
  const kinds = (attachments) => attachments.map(({ kind, data }) => [kind, data]);
  const both = [
    ['image', 'AAAA'],
    ['text', 'red, green'],
  ];
  const receipt = offer(sent.text);
  Object.assign(receipt.restoredPrompt, sent);
  host({ previewUndo: () => preview(), undoToPoint: () => receipt });
  window.mixdogDesktop.inheritSession = async () => ({ sessionId: 's-heir', snapshot: null, restoredPrompt: sent });
  const editor = await mount(t, { sessionId: 's-skill', item: prompt('m1'), steer });
  const lent = createRoot(document.createElement('div'));
  t.after(() => act(async () => lent.unmount()));
  await act(async () =>
    lent.render(React.createElement(SteerContext.Provider, { value: steer }, React.createElement(Editor)))
  );

  await click(button('Undo'));
  await settle();
  await click(button('Conversation only'));
  await settle();
  assert.equal(draftRef.current, written);
  assert.deepEqual(kinds(attachmentsRef.current), both);
  assert.equal(composerSkillOf('s-skill'), 'team-review');

  await click(editor.element.querySelector('button[aria-label="More actions"]'));
  await click(document.querySelector('[data-action-id="fork"]'));
  await settle();
  assert.equal(stashedComposerDraft('s-heir'), 'look\nat Skill: "mine"\n\nplease');
  assert.deepEqual(kinds(takeStashedComposerAttachments('s-heir')), both);
  assert.equal(composerSkillOf('s-heir'), 'team-review');
});

test('a session switch while the undo runs keeps its offer for when the session is shown again', async (t) => {
  pointer(false);
  let finish;
  host({
    previewUndo: () => preview(),
    undoToPoint: () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  });
  const pane = composer('');
  const { element, render } = await mount(t, { sessionId: 's-away', item: prompt('m1'), steer: pane.steer });
  await click(button('Undo'));
  await settle();
  await click(button('Conversation only'));
  await render({ sessionId: 's-elsewhere', item: prompt('m9'), steer: pane.steer });
  await act(async () => finish(offer('Fix the chart colours')));
  await settle();
  assert.equal(pane.draft(), '', 'another session’s composer is not filled');
  await render({ sessionId: 's-away', item: prompt('m1'), steer: pane.steer });
  assert.match(bandText(element), /Load restored prompt/);
});

test('undo and cancel replies for a session deleted meanwhile write nothing', async (t) => {
  pointer(false);
  const pending = [];
  host({
    previewUndo: () => preview(),
    undoToPoint: () => new Promise((resolve, reject) => pending.push({ resolve, reject })),
  });
  const pane = composer('a draft in progress');
  const { element } = await mount(t, { sessionId: 's-released-reply', item: prompt('m1'), steer: pane.steer });
  await click(button('Undo'));
  await settle();
  await click(button('Conversation only'));
  await settle();
  assert.match(bandText(element), /Undoing|Read-only/);
  await act(async () => releaseSessionUndo('s-released-reply'));
  await act(async () => pending[0].resolve(offer('Fix the chart colours')));
  await settle();
  assert.equal(bandText(element), '', 'a late success hands nothing back');

  await click(button('Undo'));
  await settle();
  await click(button('Conversation only'));
  await settle();
  await act(async () => releaseSessionUndo('s-released-reply'));
  await act(async () => pending[1].reject(undoError('undoPending')));
  await settle();
  assert.equal(bandText(element), '', 'a late failure says nothing');
});

test('a tab switch keeps a handed-back prompt on the band; deleting the session for good drops it', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => offer('Fix the chart colours') });
  const pane = composer('a draft in progress');
  const { element, render } = await mount(t, { sessionId: 's-deleted', item: prompt('m1'), steer: pane.steer });
  await click(button('Undo'));
  await settle();
  await click(button('Conversation only'));
  await settle();
  assert.match(bandText(element), /Load restored prompt/);
  await render({ sessionId: 's-other-tab', item: prompt('m9'), steer: pane.steer });
  await render({ sessionId: 's-deleted', item: prompt('m1'), steer: pane.steer });
  assert.match(bandText(element), /Load restored prompt/, 'switching tabs keeps the offer');
  await act(async () => releaseSessionUndo('s-deleted'));
  assert.doesNotMatch(bandText(element), /Load restored prompt/, 'the deleted session keeps no offer');
});

test('a reply lost to a restart still hands the prompt back from the receipt: an empty composer takes it, a draft gets the band', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const empty = composer('');
  await mount(t, {
    sessionId: 's-receipt-empty',
    item: prompt('m1'),
    steer: empty.steer,
    pendingUndo: settled(offer('Fix the chart colours')),
  });
  await settle();
  assert.equal(empty.draft(), 'Fix the chart colours');
  assert.equal(
    document.querySelector('.message-undo-marker')?.textContent,
    'Undone to here · 1 conversation turn, files unchanged'
  );

  const drafted = composer('a draft in progress');
  const { element } = await mount(t, {
    sessionId: 's-receipt-draft',
    item: prompt('m2'),
    steer: drafted.steer,
    pendingUndo: settled(offer('Fix the chart colours')),
  });
  await settle();
  assert.equal(drafted.draft(), 'a draft in progress');
  assert.match(bandText(element), /Load restored prompt/);

  // Another device's undo: the core keeps its prompt to that device; the line at the cut is everyone's.
  const elsewhere = composer('');
  const other = await mount(t, {
    sessionId: 's-receipt-other',
    item: prompt('m3'),
    steer: elsewhere.steer,
    pendingUndo: {
      opId: 'op-phone',
      position: 'pos-m3',
      mode: 'conversationAndFiles',
      phase: 'installing',
      receipt: committed(2, 3),
    },
  });
  await settle();
  assert.equal(elsewhere.draft(), '', 'its prompt is not handed back here');
  assert.equal(markerText(other.element), 'Undone to here · 2 conversation turns, 3 files');
  assert.equal(bandText(other.element), '');
});

test('the reply and the receipt of one undo hand its prompt back once', async (t) => {
  pointer(false);
  const reply = offer('Fix the chart colours');
  host({ previewUndo: () => preview(), undoToPoint: () => reply });
  const pane = composer('');
  const { element, render } = await mount(t, { sessionId: 's-once', item: prompt('m1'), steer: pane.steer });
  await click(element.querySelector('button[aria-label="Undo"]'));
  await settle();
  await click(button('Conversation only'));
  await settle();
  assert.equal(pane.draft(), 'Fix the chart colours');
  await render({ sessionId: 's-once', item: prompt('m1'), steer: pane.steer, pendingUndo: settled(reply) });
  await settle();
  assert.equal(pane.draft(), 'Fix the chart colours', 'the receipt does not add it a second time');
  assert.doesNotMatch(bandText(element), /Draft kept/, 'nor offer it again');
});

test('a committed undo says what it removed at the cut, counting the files the core reverted, not the preview', async (t) => {
  pointer(false);
  const calls = host({ previewUndo: () => preview(), undoToPoint: () => committed(2, 3) });
  const pane = composer('');
  const props = { sessionId: 's-told', item: prompt('m1'), steer: pane.steer };
  const { element, render } = await mount(t, props);
  await click(button('Undo'));
  await settle();
  await click(button('Conversation + files'));
  await settle();
  assert.equal(pane.focused(), 1, 'focus goes to the composer when the dialog closes');
  assert.equal(bandText(element), '', 'no band: the line in the transcript says it');
  const state = {
    opId: calls.undos[0][1].opId,
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'installing',
    receipt: committed(2, 3),
  };
  await render({ ...props, pendingUndo: state });
  assert.equal(markerText(element), 'Undone to here · 2 conversation turns, 3 files');
  // The next turn starts: the core takes the cut off the receipt, and the line goes with it.
  await render({ ...props, pendingUndo: { ...state, receipt: committed(2, 3, { cutPosition: undefined }) } });
  assert.equal(markerText(element), '');
});

test('a reply lost after the undo committed gives way to its receipt: the failure goes and the result is told', async (t) => {
  pointer(false);
  const calls = host({
    previewUndo: () => preview(),
    undoToPoint: () => Promise.reject(new Error('connection interrupted')),
  });
  const { element, render } = await mount(t, { sessionId: 's-lost', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(button('Conversation only'));
  await settle();
  assert.equal(bandText(element), 'Couldn’t undoMore details');
  await moreDetails(element);
  assert.equal(element.querySelector('.message-undo-band-details').textContent, 'connection interrupted');
  const { opId } = calls.undos[0][1];
  await render({
    sessionId: 's-lost',
    item: prompt('m1'),
    pendingUndo: {
      opId,
      position: 'pos-m1',
      mode: 'conversationOnly',
      phase: 'installing',
      receipt: committed(2, 0),
    },
  });
  await settle();
  assert.equal(bandText(element), '');
  assert.equal(markerText(element), 'Undone to here · 2 conversation turns, files unchanged');
});

test('an undo the core abandoned on recovery shows its receipt like any abandoned undo, in the reader’s words', async (t) => {
  pointer(false);
  const calls = host({
    previewUndo: () => preview(),
    undoToPoint: () => Promise.reject(new Error('connection interrupted')),
  });
  const { element, render } = await mount(t, { sessionId: 's-abandoned', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  await click(button('Conversation + files'));
  await settle();
  await render({
    sessionId: 's-abandoned',
    item: prompt('m1'),
    pendingUndo: {
      opId: calls.undos[0][1].opId,
      position: 'pos-m1',
      mode: 'conversationAndFiles',
      phase: 'abandoning',
      receipt: {
        outcome: { kind: 'abandoned', reason: 'interruptedBeforeApply', detail: 'install step was not reached' },
        removedTurns: 0,
        removedMessages: 0,
        revertedFiles: 0,
      },
    },
  });
  await settle();
  assert.equal(bandText(element), 'Couldn’t undo · interrupted before it was appliedMore details');
  await moreDetails(element);
  assert.equal(element.querySelector('.message-undo-band-details').textContent, 'install step was not reached');
});

test('a prompt waiting on the band is offered again after a reload, until the composer takes it', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const pane = composer('a draft in progress');
  const receipt = offer('Fix the chart colours');
  const props = { sessionId: 's-reload', item: prompt('m1'), steer: pane.steer };
  const { element, render } = await mount(t, { ...props, pendingUndo: settled(receipt) });
  await settle();
  assert.match(bandText(element), /Draft kept/);
  // A reload: the band's offer was only in memory; the thread's receipt is read again.
  const reload = async () => {
    await act(async () => updateSessionUndo('s-reload', { offer: undefined }));
    await render({ ...props, pendingUndo: settled(receipt) });
    await settle();
  };
  await reload();
  assert.match(bandText(element), /Draft kept/, 'the offer comes back');
  await click(button('Load restored prompt'));
  assert.equal(pane.draft(), 'Fix the chart colours\na draft in progress');
  await reload();
  assert.equal(bandText(element), '', 'once taken it is not offered again');
  assert.equal(pane.draft(), 'Fix the chart colours\na draft in progress');
});

test('details name a turn whose changes cannot be read by the core’s ordinal, else its place', async (t) => {
  pointer(false);
  host({
    previewUndo: () =>
      preview({
        turns: [
          turn('t1', undefined, []),
          turn('t2', undefined, [], 'recordMissing'),
          turn('t3', 7, [], 'missingFingerprint'),
          turn('t4', 8, [{ path: 'src/theme.ts', state: 'revertable' }]),
        ],
        files: [{ path: 'src/theme.ts', state: 'revertable' }],
        stoppedWork: { runningTurn: { id: 'turn-4', label: 'Running turn' }, agentTasks: [], shellJobs: [] },
      }),
    undoToPoint: () => ({}),
  });
  await mount(t, { sessionId: 's-turns', item: prompt('m1') });
  await click(button('Undo'));
  await settle();
  assert.deepEqual(details(), [
    'src/theme.ts',
    'Turn 2 No record',
    'Turn 7 No earlier state',
    'Running turn Will be stopped',
  ]);
});

test('the core’s typed undo refusals read as one short line, the core’s message and any unknown cause behind details', () => {
  assert.deepEqual(undoFailureOf(undoError('undoPending', 'pending')), {
    line: 'Couldn’t undo · another undo is running',
    details: ['pending'],
  });
  assert.deepEqual(undoFailureOf(undoError('undoNotPending', 'none')), {
    line: 'Couldn’t undo · it already ended',
    details: ['none'],
  });
  assert.deepEqual(undoFailureOf(undoError('undoAlreadyCut', 'cut')), {
    line: 'Couldn’t undo · the conversation was already cut',
    details: ['cut'],
  });
  assert.deepEqual(
    undoFailureOf(refused('undoIneligible', 'midTurnSteer', 'Cannot undo to a mid-turn steer message.')),
    {
      line: 'Can’t undo to this message · it was sent during a turn',
      details: ['Cannot undo to a mid-turn steer message.'],
    }
  );
  const ineligible = (reason) => undoFailureOf(refused('undoIneligible', reason, '')).line;
  assert.equal(ineligible('pendingQueue'), 'Can’t undo to this message · it is still queued');
  assert.equal(ineligible('agentAuthored'), 'Can’t undo to this message · an agent wrote it');
  for (const reason of [
    'notUserPrompt',
    'noLiveOccurrence',
    'notTurnStart',
    'syntheticGitRequest',
    'roomRow',
    'wake',
  ]) {
    assert.equal(ineligible(reason), 'Can’t undo to this message', reason);
  }
  assert.deepEqual(
    undoFailureOf(Object.assign(new Error('pending'), { code: 'undoPending' })),
    { line: 'Couldn’t undo', details: ['pending'] },
    'a code without the typed cause is not read as one'
  );
  assert.deepEqual(undoFailureOf({ code: 'storeBusy', message: 'store is busy' }), {
    line: 'Couldn’t undo',
    details: ['store is busy'],
  });
});

test('picker rows from the held transcript carry the history position the preview takes, and only prompts it reaches', async (t) => {
  let rows;
  function Probe({ items }) {
    rows = useComposerUserMessages(items);
    return null;
  }
  const element = document.createElement('div');
  const root = createRoot(element);
  t.after(() => act(async () => root.unmount()));
  await act(async () =>
    root.render(
      React.createElement(Probe, {
        items: [
          prompt('p1', { text: 'first prompt' }),
          { kind: 'user', id: 'p2', text: 'not stored yet' },
          prompt('p3', { text: 'a steer', steered: true }),
          prompt('p4', { text: 'archived prompt', archived: true }),
        ],
      })
    )
  );
  assert.deepEqual(rows, [
    { id: 'pos-p1', text: 'first prompt' },
    { id: 'pos-p4', text: 'archived prompt' },
  ]);
});

test('without hover the row shows copy and undo each as its own button', async (t) => {
  pointer(true);
  const calls = host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const { element } = await mount(t, { sessionId: 's-touch', item: prompt('m1') });
  assert.equal(element.querySelector('.row-overflow-trigger'), null, 'no ⋯ stands in for them');
  assert.deepEqual(
    [...element.querySelectorAll('.message-user-actions button')].map((button) => button.getAttribute('aria-label')),
    ['Copy message', 'Undo']
  );
  await click(element.querySelector('button[aria-label="Undo"]'));
  await settle();
  assert.deepEqual(calls.previews, [['s-touch', 'pos-m1']]);
  assert.ok(dialog());
  pointer(false);
});

test('only a committed, human, turn-starting prompt offers the undo', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const offered = async (sessionId, item) => {
    const { element } = await mount(t, { sessionId, item });
    return Boolean(element.querySelector('button[aria-label="Undo"]'));
  };
  assert.equal(await offered('s-plain', prompt('p1')), true);
  assert.equal(await offered('s-steer', prompt('p2', { steered: true })), false);
  assert.equal(await offered('s-queued', prompt('p3', { pending: true })), false);
  assert.equal(await offered('s-bot', prompt('p4', { fromAgent: 'bot-1' })), false);
  assert.equal(await offered('s-wake', prompt('p5', { routineTrigger: { kind: 'schedule', name: 'nightly' } })), false);
  assert.equal(await offered('s-unstored', { kind: 'user', id: 'p6', text: 'not stored yet' }), false);
  assert.equal(await offered('s-lead', prompt('p7', { sender: 'lead' })), false);
});

test('a prompt compaction archived offers the undo; its preview decides whether it can go', async (t) => {
  pointer(false);
  const calls = host({ previewUndo: () => preview({ position: 'pos-a1' }), undoToPoint: () => ({}) });
  const { element } = await mount(t, { sessionId: 's-archived', item: prompt('a1', { archived: true }) });
  await click(element.querySelector('button[aria-label="Undo"]'));
  await settle();
  assert.deepEqual(calls.previews, [['s-archived', 'pos-a1']]);
  assert.equal(fact('Conversation'), '2 turns removed');
});

test('unsupportedFilesystem renders its own text in preview, abandoned, and attention bands', async (t) => {
  pointer(false);
  host({
    previewUndo: () =>
      preview({
        turns: [turn('t1', 1, [{ path: 'a.txt', state: 'notRevertable', reason: 'unsupportedFilesystem' }])],
        files: [{ path: 'a.txt', state: 'notRevertable', reason: 'unsupportedFilesystem' }],
        choices: [
          { mode: 'conversationOnly', available: true, reasons: [] },
          { mode: 'conversationAndFiles', available: false, reasons: ['unsupportedFilesystem'] },
        ],
      }),
    undoToPoint: () => ({}),
  });
  const { element } = await mount(t, { sessionId: 's-fs', item: prompt('m-fs') });
  await click(element.querySelector('button[aria-label="Undo"]'));
  await settle();
  const details = dialog().querySelector('.message-undo-details')?.textContent ?? '';
  assert.match(details, /Unsupported filesystem/);
  assert.doesNotMatch(details, /overwrite other content/);
  assert.equal(fact('Files'), 'Cannot be reverted · Unsupported filesystem');

  const attnPending = {
    opId: 'op-fs-attn',
    position: 'pos-m-fs',
    mode: 'conversationAndFiles',
    phase: 'needsAttention',
    receipt: {
      outcome: {
        kind: 'needsAttention',
        reason: 'unsupportedFilesystem',
        paths: [],
        refusals: [{ reason: 'unsupportedFilesystem', paths: [], detail: 'overlayfs' }],
        jobIds: [],
        jobs: [],
      },
      removedTurns: 0,
      removedMessages: 0,
      revertedFiles: 0,
    },
  };
  const mounted = await mount(t, { sessionId: 's-fs-band', item: prompt('m-fs-band'), pendingUndo: attnPending });
  assert.match(mounted.element.textContent, /this filesystem doesn’t support safe file restore/);
});

test('post-cut committed receipt with unrevertedPaths shows unreverted files in info band', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const pending = {
    opId: 'op-post-cut-unlock',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'installing',
    receipt: {
      outcome: { kind: 'committed' },
      removedTurns: 1,
      removedMessages: 2,
      revertedFiles: 1,
      cutPosition: { afterItemId: 'item-0', afterTurnId: 't0' },
      unrevertedPaths: ['b.txt'],
    },
  };
  const { element } = await mount(t, { sessionId: 's-post-cut', item: prompt('m1'), pendingUndo: pending });
  assert.match(element.textContent, /Conversation undone · some files were left as they are/);
  await click(element.querySelector('.message-undo-band-more'));
  assert.match(element.querySelector('.message-undo-band-details')?.textContent ?? '', /b\.txt/);
});

test('committed receipt with unrevertedRefusals shows why each file was left, plain path without one', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const pending = {
    opId: 'op-commit-refusals',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'installing',
    receipt: {
      outcome: { kind: 'committed' },
      removedTurns: 1,
      removedMessages: 2,
      revertedFiles: 1,
      cutPosition: { afterItemId: 'item-0', afterTurnId: 't0' },
      unrevertedPaths: ['hand.txt', 'big.bin', 'old.txt'],
      unrevertedRefusals: [
        { reason: 'changedByUser', paths: ['hand.txt'] },
        { reason: 'binaryOrOversized', paths: ['big.bin'] },
      ],
    },
  };
  const { element } = await mount(t, { sessionId: 's-commit-refusals', item: prompt('m1'), pendingUndo: pending });
  assert.match(element.textContent, /Conversation undone · some files were left as they are/);
  await click(element.querySelector('.message-undo-band-more'));
  const lines = [...element.querySelectorAll('.message-undo-band-details > *')].map((node) => node.textContent);
  assert.deepEqual(lines, [
    'hand.txt · Changed after the agent edited it',
    'big.bin · Binary or too large to restore',
    'old.txt',
  ]);
});

test('post-cut committed receipt with filesStateUnknown says state unknown and lists covered files', async (t) => {
  pointer(false);
  host({ previewUndo: () => preview(), undoToPoint: () => ({}) });
  const receipt = {
    outcome: { kind: 'committed' },
    removedTurns: 1,
    removedMessages: 2,
    revertedFiles: 0,
    cutPosition: { afterItemId: 'item-0', afterTurnId: 't0' },
    unrevertedPaths: ['a.txt', 'b.txt'],
    filesStateUnknown: true,
  };
  assert.match(undoCutText(receipt), /file state unknown/);
  assert.doesNotMatch(undoCutText(receipt), /files unchanged/);
  const pending = {
    opId: 'op-post-cut-unknown',
    position: 'pos-m1',
    mode: 'conversationAndFiles',
    phase: 'installing',
    receipt,
  };
  const { element } = await mount(t, { sessionId: 's-post-cut-unknown', item: prompt('m1'), pendingUndo: pending });
  assert.match(element.textContent, /Conversation undone · file state could not be verified/);
  await click(element.querySelector('.message-undo-band-more'));
  const details = element.querySelector('.message-undo-band-details')?.textContent ?? '';
  assert.match(details, /a\.txt/);
  assert.match(details, /b\.txt/);
});

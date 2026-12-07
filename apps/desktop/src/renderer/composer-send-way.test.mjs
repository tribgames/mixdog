import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import React, { act, useState } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const [
  { composerEnterAction, sendWayOffered, sendWayOptions },
  { steerPromptItems },
  { SteerContext, useSteerActions },
  { ComposerQueueTray },
  { useConversationComposerActions },
  { useConversationPendingPrompts },
  { SendWayPill },
] = await Promise.all([
  import('./composer-send-way.ts'),
  import('./conversation-prompt-items.ts'),
  import('./steer-actions.ts'),
  import('./composer-queue-tray.tsx'),
  import('./conversation-support.tsx'),
  import('./use-conversation-pending-prompts.ts'),
  import('./composer-send-way-menu.tsx'),
]);

function mount(t) {
  return installTestDom(t, { expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event'], rootId: 'root' });
}

const plain = { shiftKey: false, ctrlKey: false, metaKey: false, altKey: false };
const ctrl = { ...plain, ctrlKey: true };

test('while a turn runs, Enter sends the picked way and Ctrl+Enter the other one', () => {
  assert.equal(composerEnterAction(plain, 'now', true), 'now');
  assert.equal(composerEnterAction(ctrl, 'now', true), 'later');
  assert.equal(composerEnterAction(plain, 'later', true), 'later');
  assert.equal(
    composerEnterAction(ctrl, 'later', true),
    'now',
    'with "Run after" picked, a message can still go in now'
  );
  // The other chords still break the line.
  assert.equal(composerEnterAction({ ...plain, shiftKey: true }, 'now', true), 'newline');
  assert.equal(composerEnterAction({ ...ctrl, shiftKey: true }, 'now', true), 'newline');
  assert.equal(composerEnterAction({ ...plain, altKey: true }, 'later', true), 'newline');
});

test('the chevron menu names the key of each way: Enter for the picked one, Ctrl+Enter for the other', async (t) => {
  const { document, root } = mount(t);
  const render = (way) =>
    act(async () =>
      root.render(
        React.createElement(
          SendWayPill,
          { way, onChoose() {}, textarea: { current: null } },
          React.createElement('button', { type: 'submit' })
        )
      )
    );
  const keys = () =>
    [...document.querySelectorAll('.send-way-menu [role="menuitemradio"]')].map((row) => [
      row.dataset.sendWay,
      row.querySelector('kbd')?.textContent,
    ]);
  await render('now');
  await act(async () => document.querySelector('.send-way-more').click());
  assert.deepEqual(keys(), [
    ['now', 'Enter'],
    ['later', 'Ctrl+Enter'],
  ]);
  await render('later');
  assert.deepEqual(keys(), [
    ['now', 'Ctrl+Enter'],
    ['later', 'Enter'],
  ]);
});

test('a press on the chevron half opens the ways menu and holds that half pressed, not the disc', async (t) => {
  const { document, root } = mount(t);
  const window = document.defaultView;
  await act(async () =>
    root.render(
      React.createElement(
        SendWayPill,
        { way: 'now', onChoose() {}, textarea: { current: null } },
        React.createElement('button', { type: 'submit', className: 'send-button' })
      )
    )
  );
  const chevron = document.querySelector('.send-way-more');
  await act(async () => {
    chevron.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    chevron.dispatchEvent(new window.MouseEvent('click', { bubbles: true, detail: 1 }));
  });
  assert.deepEqual(
    [...document.querySelectorAll('.send-way-menu [role="menuitemradio"]')].map((row) => row.dataset.sendWay),
    ['now', 'later'],
    'one press opens the menu; its click does not close it again'
  );
  assert.equal(chevron.getAttribute('aria-expanded'), 'true');
  assert.equal(document.querySelector('.send-button').hasAttribute('aria-expanded'), false);
});

test('with no way offered (idle, or nothing to send) Enter sends as today and Ctrl+Enter breaks the line', () => {
  assert.equal(composerEnterAction(plain, 'now', false), 'now');
  assert.equal(composerEnterAction(plain, 'later', false), 'now');
  assert.equal(composerEnterAction(ctrl, 'now', false), 'newline');
});

test('the two ways are offered only while a named turn runs and the draft has something to send', () => {
  const running = { turnBusy: true, turnRunning: true, sendable: true, stopOnly: false, voiceSend: false, room: false };
  assert.equal(sendWayOffered(running), true);
  assert.equal(sendWayOffered({ ...running, turnBusy: false, turnRunning: false }), false, 'idle');
  assert.equal(sendWayOffered({ ...running, sendable: false, stopOnly: true }), false, 'an empty draft stops');
  assert.equal(sendWayOffered({ ...running, turnRunning: false }), false, 'no turn named to wait for');
  assert.equal(sendWayOffered({ ...running, voiceSend: true }), false, 'a live take owns the disc');
  assert.equal(sendWayOffered({ ...running, room: true }), false, 'a room message goes to its members');
});

test('a message run after this task is submitted at `later` priority; one inserted now and any idle send name none', () => {
  assert.deepEqual(sendWayOptions('later', true), { priority: 'later' });
  assert.deepEqual(sendWayOptions('now', true), {});
  assert.deepEqual(sendWayOptions('later', false), {});
});

test('a prompt the session queues at `later` priority is held for the turn end; one at `next` steers the turn', () => {
  const items = steerPromptItems(
    [
      { id: 'q1', text: 'steer this', priority: 'next' },
      { id: 'q2', text: 'after the task', priority: 'later', mode: 'prompt' },
      { id: 'q3', text: '/compact', priority: 'next' },
    ],
    []
  );
  assert.deepEqual(
    items.map((item) => [item.id, item.steer]),
    [
      ['q1', 'pending'],
      ['q2', 'held'],
      ['q3', 'held'],
    ]
  );
});

const SETTLED = [{ kind: 'user', id: 'p1', text: 'run the tests' }];
const NO_QUEUE = [];

test('a message sent to run after the task is held from the submit on, before the session publishes it', async (t) => {
  const { root } = mount(t);
  const view = {};
  const sent = [];
  function Pane() {
    const [optimisticPrompts, setOptimisticPrompts] = useState([]);
    const pending = useConversationPendingPrompts({
      optimisticPrompts,
      setOptimisticPrompts,
      settledItems: SETTLED,
      queued: NO_QUEUE,
      transcriptSessionKey: 's',
      promotedOwnDraft: { current: false },
      busy: true,
    });
    view.actions = useConversationComposerActions({
      armFollowOnSubmitRef: { current: () => {} },
      composerActions: {
        current: {
          invokeResult: (action) => action(),
          submit: async (content, options) => {
            sent.push([content, options.priority]);
            return true;
          },
        },
      },
      draftModeRef: { current: false },
      goalSubmission: pending.goalSubmission,
      goalSubmitScopeRef: pending.goalSubmitScopeRef,
      queuedBehindTurnAtSubmit: { current: true },
      routeSessionIdRef: { current: 's' },
      setOptimisticPrompts,
      suppressDraftSubmitPaintHandoff: { current: false },
    });
    view.steerItems = pending.steerItems;
    return null;
  }
  await act(async () => root.render(React.createElement(Pane)));
  await act(async () => view.actions.composerSubmit('write the commit message', { id: 'sub-1', priority: 'later' }));
  await act(async () => view.actions.composerSubmit('also check lint', { id: 'sub-2' }));
  assert.deepEqual(sent, [
    ['write the commit message', 'later'],
    ['also check lint', undefined],
  ]);
  assert.deepEqual(
    view.steerItems.map((item) => [item.id, item.steer]),
    [
      ['sub-1', 'held'],
      ['sub-2', 'pending'],
    ]
  );
});

const queued = (id, extra = {}) => ({
  id,
  kind: 'user',
  text: `message ${id}`,
  pending: true,
  accepted: true,
  submittedAt: 1,
  queuedBehindTurn: true,
  steer: 'pending',
  queueEntry: { id, text: `message ${id}`, priority: 'next' },
  ...extra,
});
const held = (id) => queued(id, { steer: 'held', queueEntry: { id, text: `message ${id}`, priority: 'later' } });

async function mountSteer(t, { steerItems, turnId = 'turn-a', capability = () => null }) {
  const { root } = mount(t);
  const view = { steer: null, taken: [], restored: [], takeovers: [], calls: [] };
  window.mixdogDesktop = {
    invokeCapability: async (request) => {
      view.calls.push([request.capability, ...request.args]);
      return { value: capability(request.capability, request.args) };
    },
    takeOverTurn: async (sessionId, sent) => {
      view.takeovers.push([sessionId, sent.queuedId]);
      return {
        kind: 'accepted',
        turnId: sent.turnId,
        queuedId: sent.queuedId,
        submissionId: sent.queuedId,
        message: 'successor',
      };
    },
  };
  const draft = {
    scope: () => 's1',
    recoveryScope: () => 'rec:s1',
    restore: (value, options) => {
      view.restored.push([value.text, options ?? {}]);
      return true;
    },
  };
  function Harness({ items, turn }) {
    view.steer = useSteerActions({
      steerItems: items,
      turnId: turn,
      sessionId: 's1',
      invokeResult: (action) => Promise.resolve().then(action),
      applySnapshot() {},
      submit: async () => true,
      answerQuestion: { current: null },
      onTaken: (ids) => view.taken.push(...ids),
    });
    view.steer.context.draft.current = draft;
    return null;
  }
  const render = (items, turn) => act(async () => root.render(React.createElement(Harness, { items, turn })));
  await render(steerItems, turnId);
  const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  return { view, render, flush };
}

test('"Run after this task" is what Enter does until the turn it was picked in ends, then Insert now again', async (t) => {
  const { view, render } = await mountSteer(t, { steerItems: [] });
  assert.equal(view.steer.context.way, 'now');
  await act(async () => view.steer.context.chooseWay('later'));
  assert.equal(view.steer.context.way, 'later');
  await render([], 'turn-a');
  assert.equal(view.steer.context.way, 'later', 'the same turn still runs');
  await render([], '');
  assert.equal(view.steer.context.way, 'now', 'the turn ended');
  await render([], 'turn-b');
  assert.equal(view.steer.context.way, 'now', 'the next turn starts on Insert now');
  await act(async () => view.steer.context.chooseWay('later'));
  await act(async () => view.steer.context.chooseWay('now'));
  assert.equal(view.steer.context.way, 'now', 'picked back');
});

test('held messages leave the transcript for the tray, in their order; an unread inserted one keeps its bubble', async (t) => {
  const { view } = await mountSteer(t, {
    steerItems: [held('h1'), queued('q1'), queued('c1', { steer: 'held', text: '/compact' }), held('h2')],
  });
  assert.deepEqual(
    view.steer.visibleSteerItems.map((item) => item.id),
    ['q1']
  );
  assert.deepEqual(
    view.steer.heldItems.map((item) => item.id),
    ['h1', 'c1', 'h2']
  );
});

test('Send now on a held message inserts it into the running turn without a takeover; then its Send now takes over', async (t) => {
  const { view, render, flush } = await mountSteer(t, {
    steerItems: [held('h1'), held('h2')],
    capability: (name, [queuedId]) => (name === 'prioritizeQueued' ? { accepted: true, queuedId } : null),
  });
  await act(async () => view.steer.context.actions.sendNow('h2'));
  await flush();
  assert.deepEqual(view.calls, [['prioritizeQueued', 'h2', 'turn-a']], 'released into the turn the user saw');
  assert.deepEqual(view.takeovers, [], 'the running turn is not interrupted');
  // The core moves it to the front of the queue at `now`, to be taken at the turn's next step.
  const inserted = queued('h2', { queueEntry: { id: 'h2', text: 'message h2', priority: 'now' } });
  await render([inserted, held('h1')], 'turn-a');
  assert.deepEqual(
    view.steer.visibleSteerItems.map((item) => [item.id, item.steer]),
    [['h2', 'pending']],
    'an insert still waiting, not one sent'
  );
  assert.deepEqual(
    view.steer.heldItems.map((item) => item.id),
    ['h1']
  );
  await act(async () => view.steer.context.actions.sendNow('h2'));
  await flush();
  assert.deepEqual(view.takeovers, [['s1', 'h2']]);
  assert.deepEqual(
    view.steer.visibleSteerItems.map((item) => [item.id, item.steer]),
    [['h2', 'sending']]
  );
});

test('Send now on a held message with no turn running (after a Stop) starts it as the next turn', async (t) => {
  const { view, flush } = await mountSteer(t, {
    steerItems: [held('h1')],
    turnId: '',
    capability: (name, [queuedId]) => (name === 'prioritizeQueued' ? { accepted: true, queuedId } : null),
  });
  await act(async () => view.steer.context.actions.sendNow('h1'));
  await flush();
  assert.deepEqual(view.calls, [['prioritizeQueued', 'h1']], 'promoted, no turn named');
  assert.deepEqual(view.takeovers, []);
});

test('a held slash command cannot be sent now: the session runs it only after the turn', async (t) => {
  const { view, flush } = await mountSteer(t, {
    steerItems: [
      queued('c1', { steer: 'held', text: '/compact', queueEntry: { id: 'c1', text: '/compact', priority: 'next' } }),
    ],
  });
  await act(async () => view.steer.context.actions.sendNow('c1'));
  await flush();
  assert.deepEqual(view.takeovers, []);
});

test('Edit takes a held message back into the editor, before what it holds, and out of the tray', async (t) => {
  const { view, flush } = await mountSteer(t, {
    steerItems: [held('h1'), held('h2')],
    capability: () => ({ count: 1, ids: ['h2'], text: 'message h2' }),
  });
  await act(async () => view.steer.context.actions.edit('h2'));
  await flush();
  assert.deepEqual(view.calls, [['restoreQueued', '', 'h2']]);
  assert.deepEqual(view.taken, ['h2']);
  assert.deepEqual(view.restored, [['message h2', {}]], 'not only into an empty editor');
  assert.deepEqual(
    view.steer.heldItems.map((item) => item.id),
    ['h1']
  );
});

function mountTray(t, { coarse = false, canSendNow = true } = {}) {
  const { document, root } = mount(t);
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('./desktop/composer-queue.css', import.meta.url), 'utf8');
  document.head.append(style);
  const window = document.defaultView;
  window.matchMedia = (query) => ({ matches: query === '(pointer: coarse)' && coarse, media: query });
  const calls = [];
  const actions = {
    sendNow: (id) => calls.push(['sendNow', id]),
    cancel: (id) => calls.push(['cancel', id]),
    edit: (id) => calls.push(['edit', id]),
    retry: (id) => calls.push(['retry', id]),
  };
  const context = { actions, draft: { current: null }, canSendNow, way: 'now', chooseWay() {} };
  // As the composer lays it out: the tray, then the prompt card that covers its foot.
  const render = (items) =>
    act(async () =>
      root.render(
        React.createElement(
          SteerContext.Provider,
          { value: context },
          React.createElement(ComposerQueueTray, { items }),
          React.createElement('form', { className: 'composer' })
        )
      )
    );
  const rows = () =>
    [...document.querySelectorAll('.composer-queue-row')].map((row) => ({
      id: row.dataset.queueId,
      text: row.querySelector('.composer-queue-body').textContent,
      buttons: [...row.querySelectorAll('button')].map(
        (button) => button.getAttribute('aria-label') || button.textContent
      ),
    }));
  const press = (id, label) =>
    act(async () =>
      [...document.querySelector(`[data-queue-id="${id}"]`).querySelectorAll('button')]
        .find((button) => (button.getAttribute('aria-label') || button.textContent) === label)
        .click()
    );
  return { document, window, calls, render, rows, press };
}

test('the tray shows the next held message with how many follow; expanded, every one in order with its actions', async (t) => {
  const { calls, render, rows, press } = mountTray(t);
  await render([held('h1'), held('h2'), held('h3')]);
  assert.deepEqual(rows(), [{ id: 'h1', text: 'message h1', buttons: ['2 more', 'Send now', 'Cancel message'] }]);
  await press('h1', 'Send now');
  await press('h1', 'Cancel message');
  await press('h1', '2 more');
  assert.deepEqual(
    rows().map((row) => [row.id, row.buttons]),
    [
      ['h1', ['Show less', 'Edit', 'Send now', 'Cancel message']],
      ['h2', ['Edit', 'Send now', 'Cancel message']],
      ['h3', ['Edit', 'Send now', 'Cancel message']],
    ]
  );
  await press('h2', 'Edit');
  await press('h3', 'Send now');
  assert.deepEqual(calls, [
    ['sendNow', 'h1'],
    ['cancel', 'h1'],
    ['edit', 'h2'],
    ['sendNow', 'h3'],
  ]);
  // Down to one message there is nothing more to show, and its row is the whole list: it edits.
  await render([held('h3')]);
  assert.deepEqual(rows(), [{ id: 'h3', text: 'message h3', buttons: ['Edit', 'Send now', 'Cancel message'] }]);
});

test('a single held message offers Edit, Send now and cancel on its one row', async (t) => {
  const { calls, render, rows, press } = mountTray(t);
  await render([held('h1')]);
  assert.deepEqual(rows(), [{ id: 'h1', text: 'message h1', buttons: ['Edit', 'Send now', 'Cancel message'] }]);
  await press('h1', 'Edit');
  assert.deepEqual(calls, [['edit', 'h1']]);
});

test('with no turn running, a held message can still be sent now from the tray', async (t) => {
  const { document, calls, render, press } = mountTray(t, { canSendNow: false });
  await render([held('h1')]);
  const sendNow = [...document.querySelectorAll('[data-queue-id="h1"] button')].find(
    (button) => button.textContent === 'Send now'
  );
  assert.equal(sendNow.disabled, false);
  await press('h1', 'Send now');
  assert.deepEqual(calls, [['sendNow', 'h1']]);
});

test('an expanded tray closes with Show less while several messages wait, the focus staying on the toggle', async (t) => {
  const { document, render, rows } = mountTray(t);
  await render([held('h1'), held('h2'), held('h3')]);
  const toggle = () => document.querySelector('.composer-queue-more');
  toggle().focus();
  await act(async () => toggle().click());
  assert.equal(rows().length, 3);
  assert.equal(toggle().textContent, 'Show less');
  assert.equal(toggle().getAttribute('aria-expanded'), 'true');
  const shown = toggle();
  await act(async () => toggle().click());
  assert.deepEqual(rows(), [{ id: 'h1', text: 'message h1', buttons: ['2 more', 'Send now', 'Cancel message'] }]);
  assert.equal(toggle().getAttribute('aria-expanded'), 'false');
  assert.equal(document.activeElement, shown, 'the same control, in the same place, keeps the keyboard');
  assert.equal(toggle(), shown);
  // A new message keeps the tray collapsed.
  await render([held('h1'), held('h2'), held('h3'), held('h4')]);
  assert.deepEqual(rows(), [{ id: 'h1', text: 'message h1', buttons: ['3 more', 'Send now', 'Cancel message'] }]);
});

test('a held command or a message not yet in the session queue offers nothing it cannot do', async (t) => {
  const { document, render } = mountTray(t);
  await render([
    queued('c1', { steer: 'held', text: '/compact', steerLocal: true, queueEntry: undefined }),
    held('h1'),
  ]);
  const row = document.querySelector('[data-queue-id="c1"]');
  const send = [...row.querySelectorAll('button')].find((button) => button.textContent === 'Send now');
  assert.equal(send.disabled, true);
  assert.equal(row.querySelector('.composer-queue-cancel'), null);
});

test('on touch every tray action is a 44px target that the prompt card does not cover', async (t) => {
  const { document, window, render } = mountTray(t, { coarse: true });
  await render([held('h1'), held('h2')]);
  const tray = document.querySelector('.composer-queue');
  assert.equal(tray.hasAttribute('data-touch'), true);
  for (const button of tray.querySelectorAll('.composer-queue-action')) {
    assert.equal(window.getComputedStyle(button).minHeight, '44px');
  }
  const cancel = window.getComputedStyle(tray.querySelector('.composer-queue-cancel'));
  assert.equal(cancel.width, '44px');
  assert.equal(cancel.height, '44px');
  // The card overlaps the tray's last 22px: on touch that is padding alone.
  assert.equal(window.getComputedStyle(tray).marginBottom, '-22px');
  assert.equal(window.getComputedStyle(tray).paddingBottom, '22px');
});

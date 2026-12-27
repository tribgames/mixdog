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
  { SendButton },
  { TOUCH_LONG_PRESS_MS },
  { mountConversation },
  { installEdgeSwipe, installTouchGestures },
  { DRAWER_LIVE_ATTRIBUTE },
  { SurfaceActiveContext },
  { PaneHandOverContext },
] = await Promise.all([
  import('./composer-send-way.ts'),
  import('./conversation-prompt-items.ts'),
  import('./steer-actions.ts'),
  import('./composer-queue-tray.tsx'),
  import('./conversation-support.tsx'),
  import('./use-conversation-pending-prompts.ts'),
  import('./composer-surfaces.tsx'),
  import('./remote-touch-gestures.ts'),
  import('./test-support/conversation-mount.mjs'),
  import('./touch-gestures.ts'),
  import('./drawer-intent.ts'),
  import('./surface-activity.ts'),
  import('./session-rail-layout.ts'),
]);

function mount(t) {
  return installTestDom(t, { expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event'], rootId: 'root' });
}

const plain = { shiftKey: false, ctrlKey: false, metaKey: false, altKey: false };
const ctrl = { ...plain, ctrlKey: true };

test('while a turn runs, Enter sends into it and Ctrl+Enter sends that one message after it', () => {
  assert.equal(composerEnterAction(plain, true), 'now');
  assert.equal(composerEnterAction(ctrl, true), 'later');
  // The other chords still break the line.
  assert.equal(composerEnterAction({ ...plain, shiftKey: true }, true), 'newline');
  assert.equal(composerEnterAction({ ...ctrl, shiftKey: true }, true), 'newline');
  assert.equal(composerEnterAction({ ...plain, altKey: true }, true), 'newline');
});

test('with nothing to send after a turn (idle, or an empty draft) Enter sends as today and Ctrl+Enter breaks the line', () => {
  assert.equal(composerEnterAction(plain, false), 'now');
  assert.equal(composerEnterAction(ctrl, false), 'newline');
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
  const context = { actions, draft: { current: null }, canSendNow };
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

test('a held message whose delivery was not confirmed says so; one without the flag does not', async (t) => {
  const { document, render } = mountTray(t);
  const main = () => document.querySelector('.composer-queue-main');
  const uncertain = held('u1');
  await render([{ ...uncertain, queueEntry: { ...uncertain.queueEntry, deliveryUncertain: true } }]);
  assert.equal(main()?.textContent, 'message u1Delivery not confirmed. Not sent again.');
  await render([held('h1')]);
  const row = document.querySelector('.composer-queue-row').textContent;
  assert.match(row, /message h1/);
  assert.doesNotMatch(row, /Delivery not confirmed/);
});

test('on touch every tray action is a 44px target', async (t) => {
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
  // That the prompt card leaves them clear is laid out in Chrome (composer-send-way.slow.test.mjs).
});

const settleQueue = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
const ways = (submits) => submits.map((entry) => [entry.text, entry.options?.priority ?? 'now']);

/** A pane whose session runs a turn. */
async function runningPane(t, options) {
  const pane = await mountConversation(t, options);
  await pane.show({ shown: 'sess_l', selected: 'sess_l', lane: { busy: true, turnId: 'turn-1' } });
  return pane;
}

const ctrlEnter = (pane) =>
  act(async () => {
    pane
      .input()
      .dispatchEvent(
        new pane.window.KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true })
      );
  });

/** A pointer event as the browser sends it (jsdom has no PointerEvent). */
function pointerEvent(window, type, { pointerType, button = 0, relatedTarget = null }) {
  const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, button, detail: 1, relatedTarget });
  Object.defineProperty(event, 'pointerType', { value: pointerType });
  Object.defineProperty(event, 'pointerId', { value: 1 });
  Object.defineProperty(event, 'isPrimary', { value: true });
  return event;
}

/** The disc's menu of the two ways to send, as it is open now (null when closed). */
const wayMenu = (document) => {
  const menu = document.querySelector('[role="menu"]');
  return menu && [...menu.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent);
};
const chooseWay = (document, id) =>
  act(async () => document.querySelector(`[role="menu"] [data-action-id="${id}"]`).click());

/** The product's touch long press: `contextmenu` reaching the disc while that touch is down (touch-gestures.ts). */
const touchHold = (window, disc) =>
  act(async () => {
    disc.dispatchEvent(pointerEvent(window, 'pointerdown', { pointerType: 'touch' }));
    disc.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }));
  });
const touchRelease = (window, disc) =>
  act(async () => {
    disc.dispatchEvent(pointerEvent(window, 'pointerup', { pointerType: 'touch' }));
    disc.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
  });

test('while a turn runs a touch long press opens the menu of both ways; Run after this task holds that one message, and the next send goes in again', async (t) => {
  const pane = await runningPane(t);
  const { window, document, type, click, submits } = pane;
  const disc = () => document.querySelector('button.send-button');
  await type('write the commit message');
  await touchHold(window, disc());
  assert.deepEqual(wayMenu(document), ['Insert now', 'Run after this task']);
  await touchRelease(window, disc());
  await settleQueue();
  assert.deepEqual(ways(submits), [], 'the release after the hold sends nothing');
  await chooseWay(document, 'run-after');
  await settleQueue();
  assert.equal(wayMenu(document), null);
  await type('also check lint');
  await click(disc());
  await settleQueue();
  assert.deepEqual(ways(submits), [
    ['write the commit message', 'later'],
    ['also check lint', 'now'],
  ]);
});

test('from the menu Insert now sends the message into the running turn, once, as a tap does', async (t) => {
  const pane = await runningPane(t);
  const { window, document, type, submits } = pane;
  const disc = () => document.querySelector('button.send-button');
  await type('also check lint');
  await touchHold(window, disc());
  await touchRelease(window, disc());
  await chooseWay(document, 'insert-now');
  await settleQueue();
  assert.deepEqual(ways(submits), [['also check lint', 'now']]);
  assert.equal(wayMenu(document), null);
});

test('on the phone the hold opens the menu as the app bottom sheet, and Run after this task holds the message', async (t) => {
  const pane = await runningPane(t, { rows: true, mobile: true });
  const { window, document, type, submits } = pane;
  const disc = () => document.querySelector('button.send-button');
  await type('after this');
  await touchHold(window, disc());
  await touchRelease(window, disc());
  // menu-sheets.css stands a phone sheet on the keyboard's top edge (`--mx-keyboard-inset`), full width.
  assert.equal(document.querySelector('[role="menu"]')?.hasAttribute('data-phone-sheet'), true);
  await chooseWay(document, 'run-after');
  await settleQueue();
  assert.deepEqual(ways(submits), [['after this', 'later']]);
});

test('in the composer Run after this task from the menu lands the message in the tray, and the keyboard is back in the field', async (t) => {
  const pane = await runningPane(t);
  const { window, document, type, submits } = pane;
  const disc = () => document.querySelector('button.send-button');
  await type('write the commit message');
  await touchHold(window, disc());
  await touchRelease(window, disc());
  await chooseWay(document, 'run-after');
  await settleQueue();
  assert.deepEqual(ways(submits), [['write the commit message', 'later']]);
  assert.deepEqual(
    [...document.querySelectorAll('.composer-queue-row .composer-queue-body')].map((body) => body.textContent),
    ['write the commit message']
  );
  assert.equal(pane.input().value, '', 'the draft left the field');
  assert.equal(document.activeElement, pane.input());
});

test('a menu dismissed in the composer keeps the draft and its picture, sends nothing, and leaves the keyboard in the field', async (t) => {
  const pane = await runningPane(t);
  const { window, document, type, submits } = pane;
  const { picture } = pictures(t, window);
  const disc = () => document.querySelector('button.send-button');
  await type('look at this');
  await pastePictures(pane, [picture('photo.png')]);
  await settleQueue();
  await act(async () => {
    disc().focus();
    disc().dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true })
    );
  });
  assert.deepEqual(wayMenu(document), ['Insert now', 'Run after this task']);
  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  await settleQueue();
  assert.equal(wayMenu(document), null);
  assert.deepEqual(submits, []);
  assert.equal(pane.input().value, 'look at this');
  assert.equal(document.querySelectorAll('.composer-attachments > *').length, 1, 'the picture is still attached');
  assert.equal(document.activeElement, pane.input(), 'focus is in the message field, not on the disc');
});

test('in the composer a slash command typed while a turn runs gets no menu: the disc offers only its tap', async (t) => {
  const pane = await runningPane(t);
  const { window, document, type } = pane;
  const disc = () => document.querySelector('button.send-button');
  await type('/persistent');
  assert.equal(disc().getAttribute('aria-haspopup'), null);
  await act(async () => {
    disc().dispatchEvent(pointerEvent(window, 'pointerdown', { pointerType: 'touch' }));
    const kept = disc().dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    assert.equal(kept, true, 'the hold is left to the platform, as on any button');
  });
  assert.equal(wayMenu(document), null);
  await type('also /persistent is plain text here');
  assert.equal(disc().getAttribute('aria-haspopup'), 'menu', 'a message that only mentions a command can be held');
});

test('on the phone a hardware keyboard has the advertised Ctrl+Enter: that one message goes after the turn', async (t) => {
  const pane = await runningPane(t, { rows: true, mobile: true });
  await pane.type('after this');
  assert.equal(pane.document.querySelector('button.send-button').getAttribute('aria-keyshortcuts'), 'Control+Enter');
  await ctrlEnter(pane);
  await settleQueue();
  assert.deepEqual(ways(pane.submits), [['after this', 'later']]);
});

/** Pictures attached in the desktop app (its own window reads them whole); the reads go through Node (jsdom's Blob
 *  has no arrayBuffer). `held` makes a picture whose read waits. */
function pictures(t, window) {
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: 'Electron' });
  t.after(() => delete window.navigator.userAgent);
  const previous = { FileReader: globalThis.FileReader };
  globalThis.FileReader = class {
    readAsDataURL(blob) {
      void blob.arrayBuffer().then(
        (buffer) => {
          this.result = `data:${blob.type};base64,${Buffer.from(buffer).toString('base64')}`;
          this.onload?.();
        },
        () => this.onerror?.()
      );
    }
  };
  t.after(() => Object.assign(globalThis, previous));
  const picture = (name) => new File(['png'], name, { type: 'image/png' });
  return {
    picture,
    held(name) {
      const gate = Promise.withResolvers();
      const file = picture(name);
      const read = file.arrayBuffer.bind(file);
      file.arrayBuffer = () => gate.promise.then(read);
      return { file, land: () => gate.resolve() };
    },
  };
}

async function pastePictures(pane, files, { landed = true } = {}) {
  const event = new pane.window.Event('paste', { bubbles: true, cancelable: true });
  const items = files.map((file) => ({ kind: 'file', type: file.type, getAsFile: () => file }));
  Object.defineProperty(event, 'clipboardData', {
    value: { items, files, types: items.map((item) => item.type), getData: () => '' },
  });
  await act(async () => {
    pane.input().dispatchEvent(event);
  });
  await settleQueue();
  if (!landed) return;
  assert.equal(
    pane.document.querySelectorAll('.composer-attachments > *').length,
    files.length,
    `the pictures attach: ${JSON.stringify(pane.toasts)}`
  );
}

function nextSubmission(pane) {
  const sent = Promise.withResolvers();
  pane.host.submit = async () => {
    sent.resolve();
    return true;
  };
  return sent.promise;
}

test('a message sent after the turn while its picture still loads goes after the turn once the picture lands', async (t) => {
  const pane = await runningPane(t);
  const submitted = nextSubmission(pane);
  const { held } = pictures(t, pane.window);
  await pane.type('look at this');
  const picture = held('photo.png');
  await pastePictures(pane, [picture.file], { landed: false });
  await ctrlEnter(pane);
  await settleQueue();
  assert.deepEqual(pane.submits, [], 'nothing goes before the picture lands');
  await act(async () => picture.land());
  await act(async () => submitted);
  assert.deepEqual(
    pane.submits.map((entry) => entry.options?.priority ?? 'now'),
    ['later']
  );
});

test('a message sent after a turn that ends before it goes out is an ordinary message, never held for a turn that is gone', async (t) => {
  // The picture's digest is still being worked out when the send is pressed.
  const subtle = globalThis.crypto.subtle;
  const digest = subtle.digest;
  const gate = Promise.withResolvers();
  subtle.digest = (...args) => gate.promise.then(() => digest.apply(subtle, args));
  t.after(() => delete subtle.digest);
  const pane = await runningPane(t);
  const submitted = nextSubmission(pane);
  const { picture } = pictures(t, pane.window);
  await pane.type('look at this');
  await pastePictures(pane, [picture('photo.png')]);
  await ctrlEnter(pane);
  await settleQueue();
  assert.deepEqual(pane.submits, [], 'the send waits on the digest');
  await pane.show({ shown: 'sess_l', selected: 'sess_l', lane: { busy: false } });
  await act(async () => gate.resolve());
  await act(async () => submitted);
  assert.deepEqual(
    pane.submits.map((entry) => entry.options?.priority ?? 'now'),
    ['now']
  );
});

/** The disc as the footer renders it, beside its message field, in a form whose submits are counted, with a controlled
 *  clock for its press timer. `running` (a turn runs, the draft can go after it): either way sends the draft, the draft
 *  leaves, so the disc becomes Stop, as it does in the composer; `menuOffered: false` is a draft that cannot be held (a
 *  slash command). `idle` holds a draft with no turn running, `stop` is the Stop of a running turn with an empty draft,
 *  `empty` has nothing to send. */
async function mountDisc(t, state = 'running', { menuOffered = true } = {}) {
  const { document, root } = mount(t);
  const window = document.defaultView;
  const timers = [];
  window.setTimeout = (callback, ms) => timers.push({ callback, ms });
  window.clearTimeout = (handle) => {
    if (timers[handle - 1]) timers[handle - 1].callback = null;
  };
  const counts = { submits: 0, later: 0, stops: 0 };
  let queued = state === 'stop';
  // Whether the disc's conversation is the one shown, and its pane's handover ('outgoing' while the next conversation
  // loads); a retained or outgoing one is kept mounted, inert, as PaneWorkspace does.
  let shown = true;
  let handOver = null;
  const field = React.createRef();
  const draftLeft = () => {
    if (state !== 'running') return;
    queued = true;
    render();
  };
  const render = () =>
    root.render(
      React.createElement(
        SurfaceActiveContext.Provider,
        { value: shown },
        React.createElement(
          PaneHandOverContext.Provider,
          { value: handOver },
          React.createElement(
            'div',
            { inert: shown && !handOver ? undefined : true },
            React.createElement(
              'form',
              {
                onSubmit: (event) => {
                  event.preventDefault();
                  counts.submits += 1;
                  draftLeft();
                },
              },
              React.createElement('textarea', { ref: field, defaultValue: 'write the commit message' }),
              React.createElement(SendButton, {
                stopOnly: queued,
                voiceSend: false,
                submitting: false,
                transitioning: false,
                hasConversation: true,
                dictationState: 'idle',
                sendable: state !== 'empty' && !queued,
                laterOffered: state === 'running' && !queued,
                menuOffered,
                field,
                onSendLater: () => {
                  counts.later += 1;
                  draftLeft();
                },
                onStop: () => {
                  counts.stops += 1;
                },
                onStopDictationAndSend() {},
              })
            )
          )
        )
      )
    );
  await act(async () => render());
  const disc = document.querySelector('button.send-button');
  const send = (type, init, target = disc) => target.dispatchEvent(pointerEvent(window, type, init));
  /** The clock runs `ms` on: every press timer due by then fires. */
  const hold = (ms) => {
    for (const timer of timers) {
      if (timer.callback && timer.ms <= ms) {
        const callback = timer.callback;
        timer.callback = null;
        callback();
      }
    }
  };
  const click = () =>
    disc.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
  /** Presses and releases the disc, `heldMs` passing while it is down; what the press did renders before the
   *  release, as it does while a finger or button stays down. */
  const press = async (pointerType, heldMs) => {
    await act(async () => {
      send('pointerdown', { pointerType });
      hold(heldMs);
    });
    await act(async () => {
      send('pointerup', { pointerType });
      click();
    });
  };
  const key = (init, target = disc) =>
    act(async () => {
      target.dispatchEvent(new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }));
    });
  const pressEscape = () => key({ key: 'Escape' }, document);
  const reset = () =>
    act(async () => {
      queued = false;
      render();
    });
  /** Another conversation is shown (false) or this one again (true). */
  const show = (next) =>
    act(async () => {
      shown = next;
      render();
    });
  /** The pane hands over to another conversation ('outgoing'), or is done (null). */
  const handOverTo = (next) =>
    act(async () => {
      handOver = next;
      render();
    });
  return { window, document, disc, field, counts, press, send, hold, click, key, pressEscape, reset, show, handOverTo };
}

const NONE = { submits: 0, later: 0, stops: 0 };

for (const pointerType of ['mouse', 'pen']) {
  test(`a ${pointerType} press sends at once; a held one opens the menu, its release sends nothing, and each way does its one thing`, async (t) => {
    const { document, disc, field, counts, press, reset } = await mountDisc(t);
    await press(pointerType, TOUCH_LONG_PRESS_MS - 1);
    assert.deepEqual(counts, { submits: 1, later: 0, stops: 0 }, 'a short press sends into the turn');
    assert.equal(wayMenu(document), null, 'and opens nothing');
    await reset();
    await press(pointerType, TOUCH_LONG_PRESS_MS);
    assert.deepEqual(wayMenu(document), ['Insert now', 'Run after this task']);
    assert.equal(disc.getAttribute('aria-expanded'), 'true');
    assert.deepEqual(counts, { submits: 1, later: 0, stops: 0 }, 'the release after the hold sent nothing');
    await chooseWay(document, 'run-after');
    assert.deepEqual(counts, { submits: 1, later: 1, stops: 0 }, 'Run after this task queued it, once');
    assert.equal(wayMenu(document), null);
    assert.equal(document.activeElement, field.current, 'the keyboard is back in the message field');
    await reset();
    await press(pointerType, TOUCH_LONG_PRESS_MS);
    await chooseWay(document, 'insert-now');
    assert.deepEqual(counts, { submits: 2, later: 1, stops: 0 }, 'Insert now sent it into the turn, once');
    assert.equal(document.activeElement, field.current);
    await reset();
    await press(pointerType, 0);
    assert.deepEqual(counts, { submits: 3, later: 1, stops: 0 }, 'the next press is an ordinary one');
  });
}

test('a way chosen from the keyboard while the mouse still holds the disc: the release that ends the hold stops nothing', async (t) => {
  const { document, disc, counts, send, hold, click } = await mountDisc(t);
  await act(async () => {
    send('pointerdown', { pointerType: 'mouse' });
    hold(TOUCH_LONG_PRESS_MS);
  });
  await act(async () => {});
  assert.equal(document.activeElement?.dataset.actionId, 'insert-now');
  // Enter on the focused "Insert now" is its click: the draft goes and the disc becomes Stop under the held button.
  await chooseWay(document, 'insert-now');
  assert.equal(disc.classList.contains('stop'), true);
  await act(async () => {
    send('pointerup', { pointerType: 'mouse' });
    click();
  });
  assert.deepEqual(counts, { submits: 1, later: 0, stops: 0 }, 'the running turn is not stopped');
  await act(async () => {
    send('pointerdown', { pointerType: 'mouse' });
    send('pointerup', { pointerType: 'mouse' });
    click();
  });
  assert.deepEqual(counts, { submits: 1, later: 0, stops: 1 }, 'the next press on Stop is an ordinary one');
});

test('a hold whose menu is dismissed, by Escape or a press outside it, sends and queues nothing', async (t) => {
  const { document, disc, field, counts, press, send, pressEscape } = await mountDisc(t);
  await press('mouse', TOUCH_LONG_PRESS_MS);
  await pressEscape();
  assert.equal(wayMenu(document), null);
  assert.equal(document.activeElement, field.current, 'Escape hands the keyboard to the message field');
  await press('mouse', TOUCH_LONG_PRESS_MS);
  await act(async () => {
    send('pointerdown', { pointerType: 'mouse' }, document.body);
  });
  assert.equal(wayMenu(document), null);
  assert.equal(disc.getAttribute('aria-expanded'), 'false');
  assert.deepEqual(counts, NONE);
});

test('the menu lives only while its conversation is shown: switching away closes it, and no way in it can act on the conversation left', async (t) => {
  const { window, document, disc, field, counts, press, show } = await mountDisc(t);
  const elsewhere = document.body.appendChild(document.createElement('textarea'));
  await press('mouse', TOUCH_LONG_PRESS_MS);
  await act(async () => {});
  assert.equal(document.activeElement?.dataset.actionId, 'insert-now', 'the keyboard is in the menu');
  // Ctrl+2 (the menu is not modal): another conversation is shown, its field takes the keyboard; this one stays mounted.
  await act(async () => {
    elsewhere.focus();
  });
  await show(false);
  assert.equal(wayMenu(document), null, 'the menu left with its conversation');
  assert.equal(disc.getAttribute('aria-expanded'), 'false');
  assert.equal(document.activeElement, elsewhere, 'the keyboard stays with the conversation shown');
  assert.notEqual(document.activeElement, field.current);
  // Nothing reopens it while hidden: a stray context menu on the retained disc opens no menu.
  await act(async () => {
    disc.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
  assert.equal(wayMenu(document), null);
  await show(true);
  assert.equal(wayMenu(document), null, 'coming back does not bring back the menu');
  assert.deepEqual(counts, NONE, 'nothing was sent or queued');
  await press('mouse', TOUCH_LONG_PRESS_MS);
  await chooseWay(document, 'run-after');
  assert.deepEqual(counts, { submits: 0, later: 1, stops: 0 }, 'shown again, the menu works as before');
});

test('while its pane hands over to a conversation still loading, the menu is gone and nothing in it acts on the one going out', async (t) => {
  const { document, disc, counts, press, handOverTo } = await mountDisc(t);
  await press('mouse', TOUCH_LONG_PRESS_MS);
  const runAfter = document.querySelector('[role="menu"] [data-action-id="run-after"]');
  assert.ok(runAfter);
  // Ctrl+2 to a conversation whose lane is still on its way: this one is outgoing, painted and still active, but inert.
  await handOverTo('outgoing');
  assert.equal(wayMenu(document), null, 'the menu left with the handover');
  assert.equal(disc.getAttribute('aria-expanded'), 'false');
  // Nothing reopens it meanwhile.
  await act(async () => {
    disc.dispatchEvent(new document.defaultView.MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
  assert.equal(wayMenu(document), null);
  assert.deepEqual(counts, NONE, 'nothing was sent or queued to the conversation going out');
  await handOverTo(null);
  assert.equal(wayMenu(document), null, 'the handover ending does not bring the menu back');
});

test('a press dragged off the disc and let go outside opens, queues and sends nothing', async (t) => {
  const { document, counts, send, hold } = await mountDisc(t);
  await act(async () => {
    send('pointerdown', { pointerType: 'mouse' });
    send('pointerout', { pointerType: 'mouse', relatedTarget: document.body });
    hold(TOUCH_LONG_PRESS_MS);
    send('pointerup', { pointerType: 'mouse' }, document.body);
  });
  assert.equal(wayMenu(document), null);
  assert.deepEqual(counts, NONE);
});

/** A finger on the disc as the phone delivers it: pointer events for the app's long press, touch events for the
 *  drawer swipe. */
function finger(window, target, type, x, y = 600) {
  const pointerType = { touchstart: 'pointerdown', touchmove: 'pointermove', touchend: 'pointerup' }[type];
  const pointer = new window.MouseEvent(pointerType, { bubbles: true, cancelable: true, clientX: x, clientY: y });
  for (const [name, value] of Object.entries({ pointerType: 'touch', pointerId: 1, isPrimary: true })) {
    Object.defineProperty(pointer, name, { value });
  }
  target.dispatchEvent(pointer);
  const touch = new window.Event(type, { bubbles: true, cancelable: true });
  const list = [{ identifier: 1, clientX: x, clientY: y }];
  Object.defineProperty(touch, 'touches', { value: type === 'touchend' ? [] : list });
  Object.defineProperty(touch, 'changedTouches', { value: list });
  target.dispatchEvent(touch);
}

test('on the phone a long press on the disc that then slides sideways opens the menu and never drags a drawer', async (t) => {
  const { window, document, disc, counts, hold } = await mountDisc(t);
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const sheets = { left: document.createElement('div'), right: document.createElement('div') };
  const opened = [];
  const drawers = Object.entries(sheets).map(([side, element]) => {
    document.body.append(element);
    element.getBoundingClientRect = () => ({ width: 300 });
    return { side, isOpen: () => false, setOpen: (open) => opened.push(`${side}:${open}`), element: () => element };
  });
  let clock = 0;
  const stopSwipe = installEdgeSwipe(window, drawers, { now: () => clock });
  const stopGestures = installTouchGestures(window, TOUCH_LONG_PRESS_MS);
  t.after(() => {
    stopSwipe();
    stopGestures();
  });
  const x = 380;
  await act(async () => {
    finger(window, disc, 'touchstart', x);
    // The app's touch long press: touch-gestures.ts sends `contextmenu` to the disc.
    hold(TOUCH_LONG_PRESS_MS);
  });
  assert.deepEqual(wayMenu(document), ['Insert now', 'Run after this task']);
  await act(async () => {
    for (let step = 1; step <= 4; step += 1) {
      clock += 40;
      finger(window, disc, 'touchmove', x - step * 40);
    }
    finger(window, disc, 'touchend', x - 160);
    disc.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
  });
  for (const sheet of Object.values(sheets)) {
    assert.equal(sheet.hasAttribute(DRAWER_LIVE_ATTRIBUTE), false, 'no drawer is painted under the finger');
    assert.equal(sheet.style.transform, '');
  }
  assert.deepEqual(opened, [], 'no drawer opens');
  assert.deepEqual(counts, NONE, 'and nothing is sent or queued');
});

test('a right-click, the context key, Menu and Shift+F10 open the same menu, worked by arrows; Ctrl+Enter still queues at once', async (t) => {
  const { window, document, disc, field, counts, send, key, pressEscape, reset } = await mountDisc(t);
  assert.equal(disc.getAttribute('aria-keyshortcuts'), 'Control+Enter');
  assert.equal(disc.getAttribute('aria-haspopup'), 'menu');
  assert.equal(disc.getAttribute('aria-expanded'), 'false');
  assert.equal(
    disc.getAttribute('aria-description'),
    'Hold or press Shift+F10 for both ways to send · Ctrl+Enter runs after this task'
  );
  const contextMenu = (init = {}) =>
    disc.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, ...init }));
  let platformMenus = 0;
  await act(async () => {
    send('pointerdown', { pointerType: 'mouse', button: 2 });
    if (contextMenu({ button: 2 })) platformMenus += 1;
    send('pointerup', { pointerType: 'mouse', button: 2 });
  });
  assert.deepEqual(wayMenu(document), ['Insert now', 'Run after this task'], 'right-click');
  await pressEscape();
  // The context key: a contextmenu with no press.
  await act(async () => {
    if (contextMenu()) platformMenus += 1;
  });
  assert.deepEqual(wayMenu(document), ['Insert now', 'Run after this task'], 'the context key');
  assert.equal(platformMenus, 0, 'the platform menu gives way to the disc menu');
  await pressEscape();
  disc.focus();
  await key({ key: 'F10', shiftKey: true });
  await act(async () => {});
  assert.equal(document.activeElement?.dataset.actionId, 'insert-now', 'the keyboard lands on the first way');
  await pressEscape();
  assert.equal(wayMenu(document), null);
  assert.equal(document.activeElement, field.current, 'Escape hands the keyboard to the message field');
  assert.deepEqual(counts, NONE);
  disc.focus();
  await key({ key: 'ContextMenu' });
  await act(async () => {});
  await key({ key: 'ArrowDown' }, document.activeElement);
  assert.equal(document.activeElement?.dataset.actionId, 'run-after');
  // Enter on a focused menu item is its click.
  await act(async () => document.activeElement.click());
  assert.deepEqual(counts, { submits: 0, later: 1, stops: 0 });
  assert.equal(document.activeElement, field.current);
  await reset();
  await key({ key: 'Enter', ctrlKey: true });
  assert.equal(wayMenu(document), null);
  assert.deepEqual(counts, { submits: 0, later: 2, stops: 0 }, 'Ctrl+Enter queues with no menu');
});

for (const [state, after] of [
  ['idle', { submits: 2, later: 0, stops: 0 }],
  ['stop', { submits: 0, later: 0, stops: 2 }],
  ['empty', NONE],
]) {
  test(`a disc that is ${state} offers no menu: a long press, right-click or Shift+F10 is an ordinary press`, async (t) => {
    const { window, document, disc, counts, press, key } = await mountDisc(t, state);
    assert.equal(disc.disabled, state === 'empty');
    for (const name of ['aria-haspopup', 'aria-expanded', 'aria-keyshortcuts', 'aria-description']) {
      assert.equal(disc.getAttribute(name), null, name);
    }
    await press('mouse', TOUCH_LONG_PRESS_MS);
    await act(async () => {
      disc.dispatchEvent(pointerEvent(window, 'pointerdown', { pointerType: 'touch' }));
      const kept = disc.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
      assert.equal(kept, true, 'the contextmenu is left alone');
      disc.dispatchEvent(pointerEvent(window, 'pointerup', { pointerType: 'touch' }));
      disc.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
    });
    await key({ key: 'F10', shiftKey: true });
    await key({ key: 'Enter', ctrlKey: true });
    assert.equal(wayMenu(document), null);
    assert.deepEqual(counts, after, 'each press did what a tap does, and nothing else');
  });
}

test('a draft that cannot be held (a slash command) has no menu while a turn runs: a long press is an ordinary press', async (t) => {
  const { window, document, disc, counts, press, key, reset } = await mountDisc(t, 'running', { menuOffered: false });
  assert.equal(disc.getAttribute('aria-haspopup'), null);
  assert.equal(disc.getAttribute('aria-expanded'), null);
  assert.equal(disc.getAttribute('aria-description'), null);
  assert.equal(disc.getAttribute('aria-keyshortcuts'), 'Control+Enter', 'the shortcut is unchanged');
  await key({ key: 'F10', shiftKey: true });
  await act(async () => {
    const kept = disc.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    assert.equal(kept, true, 'the contextmenu is left alone');
  });
  assert.equal(wayMenu(document), null);
  await press('mouse', TOUCH_LONG_PRESS_MS);
  assert.equal(wayMenu(document), null);
  assert.deepEqual(counts, { submits: 1, later: 0, stops: 0 }, 'the hold sent it as a tap does');
  await reset();
  await key({ key: 'Enter', ctrlKey: true });
  assert.deepEqual(counts, { submits: 1, later: 1, stops: 0 }, 'Ctrl+Enter on the disc goes the way it did');
});

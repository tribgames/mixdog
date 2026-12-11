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
      .dispatchEvent(new pane.window.KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true }));
  });

/** A pointer event as the browser sends it (jsdom has no PointerEvent). */
function pointerEvent(window, type, { pointerType, button = 0, relatedTarget = null }) {
  const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, button, detail: 1, relatedTarget });
  Object.defineProperty(event, 'pointerType', { value: pointerType });
  Object.defineProperty(event, 'pointerId', { value: 1 });
  Object.defineProperty(event, 'isPrimary', { value: true });
  return event;
}

test('while a turn runs a touch long press on the disc sends that one message after the turn, and the next send goes in again', async (t) => {
  const pane = await runningPane(t);
  const { window, document, type, click, submits } = pane;
  const disc = () => document.querySelector('button.send-button');
  await type('write the commit message');
  // The product's touch long press reaches the disc as `contextmenu` while that touch is down (touch-gestures.ts).
  await act(async () => {
    disc().dispatchEvent(pointerEvent(window, 'pointerdown', { pointerType: 'touch' }));
    disc().dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }));
  });
  await act(async () => {
    disc().dispatchEvent(pointerEvent(window, 'pointerup', { pointerType: 'touch' }));
    disc().dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
  });
  await settleQueue();
  await type('also check lint');
  await click(disc());
  await settleQueue();
  assert.deepEqual(ways(submits), [
    ['write the commit message', 'later'],
    ['also check lint', 'now'],
  ]);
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

test('a message sent after the turn while its picture still loads goes after the turn once the picture lands', async (t) => {
  const pane = await runningPane(t);
  const { held } = pictures(t, pane.window);
  await pane.type('look at this');
  const picture = held('photo.png');
  await pastePictures(pane, [picture.file], { landed: false });
  await ctrlEnter(pane);
  await settleQueue();
  assert.deepEqual(pane.submits, [], 'nothing goes before the picture lands');
  await act(async () => picture.land());
  await settleQueue();
  await settleQueue();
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
  const { picture } = pictures(t, pane.window);
  await pane.type('look at this');
  await pastePictures(pane, [picture('photo.png')]);
  await ctrlEnter(pane);
  await settleQueue();
  assert.deepEqual(pane.submits, [], 'the send waits on the digest');
  await pane.show({ shown: 'sess_l', selected: 'sess_l', lane: { busy: false } });
  await act(async () => gate.resolve());
  await settleQueue();
  await settleQueue();
  assert.deepEqual(
    pane.submits.map((entry) => entry.options?.priority ?? 'now'),
    ['now']
  );
});

/** The disc as the footer renders it while a turn runs, in a form whose submits are counted, with a controlled clock
 *  for its press timer. A long press queues the draft: the draft leaves, so the disc becomes Stop, as it does in the
 *  composer. */
async function mountDisc(t) {
  const { document, root } = mount(t);
  const window = document.defaultView;
  const timers = [];
  window.setTimeout = (callback, ms) => timers.push({ callback, ms });
  window.clearTimeout = (handle) => {
    if (timers[handle - 1]) timers[handle - 1].callback = null;
  };
  const counts = { submits: 0, later: 0, stops: 0 };
  let queued = false;
  const render = () =>
    root.render(
      React.createElement(
        'form',
        {
          onSubmit: (event) => {
            event.preventDefault();
            counts.submits += 1;
          },
        },
        React.createElement(SendButton, {
          stopOnly: queued,
          voiceSend: false,
          submitting: false,
          transitioning: false,
          hasConversation: true,
          dictationState: 'idle',
          sendable: !queued,
          laterOffered: !queued,
          onSendLater: () => {
            counts.later += 1;
            queued = true;
            render();
          },
          onStop: () => {
            counts.stops += 1;
          },
          onStopDictationAndSend() {},
        })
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
  const click = () => disc.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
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
  const reset = () =>
    act(async () => {
      queued = false;
      render();
    });
  return { window, document, disc, counts, press, send, hold, click, reset };
}

for (const pointerType of ['mouse', 'pen']) {
  test(`a ${pointerType} long press on the disc sends after the turn, and its release never activates the Stop the disc became`, async (t) => {
    const { counts, press, reset } = await mountDisc(t);
    await press(pointerType, TOUCH_LONG_PRESS_MS - 1);
    assert.deepEqual(counts, { submits: 1, later: 0, stops: 0 }, 'a short press sends into the turn');
    await press(pointerType, TOUCH_LONG_PRESS_MS);
    assert.deepEqual(counts, { submits: 1, later: 1, stops: 0 }, 'the long press queued, and its release stopped nothing');
    await reset();
    await press(pointerType, 0);
    assert.deepEqual(counts, { submits: 2, later: 1, stops: 0 }, 'the next press is an ordinary one');
  });
}

test('a press dragged off the disc and let go outside queues nothing and sends nothing', async (t) => {
  const { document, counts, send, hold } = await mountDisc(t);
  await act(async () => {
    send('pointerdown', { pointerType: 'mouse' });
    send('pointerout', { pointerType: 'mouse', relatedTarget: document.body });
    hold(TOUCH_LONG_PRESS_MS);
    send('pointerup', { pointerType: 'mouse' }, document.body);
  });
  assert.deepEqual(counts, { submits: 0, later: 0, stops: 0 });
});

test('a desktop right-click or the context key on the disc does nothing new; Ctrl+Enter on it sends after the turn', async (t) => {
  const { window, disc, counts, send } = await mountDisc(t);
  assert.equal(disc.getAttribute('aria-keyshortcuts'), 'Control+Enter');
  assert.equal(disc.getAttribute('aria-description'), 'Hold or press Ctrl+Enter to run after this task');
  let menus = 0;
  await act(async () => {
    send('pointerdown', { pointerType: 'mouse', button: 2 });
    if (disc.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }))) menus += 1;
    send('pointerup', { pointerType: 'mouse', button: 2 });
    // The context key: a contextmenu with no press.
    if (disc.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }))) menus += 1;
  });
  assert.deepEqual(counts, { submits: 0, later: 0, stops: 0 });
  assert.equal(menus, 2, 'the platform keeps its own context menu');
  await act(async () => {
    disc.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.deepEqual(counts, { submits: 0, later: 1, stops: 0 });
});

import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const PREFERENCE = 'mixdog.desktop.composer-predictions.v1';
const SUGGESTION = 'Show me how to test this change.';
const MODEL = {
  provider: 'openai',
  model: 'composer-prediction-test',
  display: 'Test model',
  effortOptions: [],
  fastCapable: false,
  fastEfforts: [],
  fastPreferred: false,
  modelParameterOptions: [],
  parameterVariants: [],
  defaultModelParameters: {},
  savedModelParameters: {},
};
let sequence = 0;

function turnItems(turnId, status = 'done') {
  return [
    { id: `${turnId}-user`, kind: 'user', text: 'Make this change.', turnId },
    { id: `${turnId}-assistant`, kind: 'assistant', text: 'The change is ready.', turnId },
    { id: `${turnId}-end`, kind: 'turndone', status, turnId, finalAssistantId: `${turnId}-assistant` },
  ];
}

async function mountComposer(t, initial = {}) {
  const { window, document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver', 'localStorage'],
  });
  const noop = () => {};
  window.localStorage.setItem(PREFERENCE, initial.enabled === false ? 'off' : 'on');
  window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.requestAnimationFrame ??= globalThis.requestAnimationFrame;
  window.cancelAnimationFrame ??= globalThis.cancelAnimationFrame;
  window.HTMLElement.prototype.scrollIntoView ??= noop;
  window.HTMLElement.prototype.attachEvent ??= noop;
  window.HTMLElement.prototype.detachEvent ??= noop;
  if (!globalThis.getComputedStyle) {
    globalThis.getComputedStyle = window.getComputedStyle.bind(window);
    t.after(() => delete globalThis.getComputedStyle);
  }
  const predictions = [];
  const cancellations = [];
  const submits = [];
  window.mixdogDesktop = {
    rendererDiagnostic: noop,
    listProviderModels: async () => [MODEL],
    sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
    invokeCapability: async (request) => {
      if (request.capability === 'predictNextMessage') {
        return new Promise((resolve, reject) => predictions.push({ request, resolve, reject }));
      }
      if (request.capability === 'cancelNextMessagePrediction') {
        cancellations.push(request);
        return { value: {} };
      }
      return request.capability === 'getProviderSetup'
        ? { value: { api: [{ id: MODEL.provider, authenticated: true }] } }
        : { value: null };
    },
  };
  const { ConversationComposerDock } = await import('./conversation-pane-composer-dock.tsx');
  const actionCache = new Map();
  const actions = new Proxy(
    {},
    {
      get: (_, name) => {
        if (!actionCache.has(name))
          actionCache.set(
            name,
            name === 'composerInvokeResult'
              ? (action) => action()
              : name === 'composerSubmit'
                ? async (content) => {
                    submits.push(content);
                    return true;
                  }
                : noop
          );
        return actionCache.get(name);
      },
    }
  );
  const island = {
    wrapSubmit: (submit) => submit,
    approval: null,
    islandFlash: null,
    quotaCard: null,
    quotaResume: null,
  };
  let state = { sessionId: `prediction-${++sequence}`, busy: true, items: [], active: true, ...initial };
  const show = async (patch = {}) => {
    state = { ...state, ...patch };
    const route = {
      sessionId: state.sessionId,
      busy: state.busy,
      commandBusy: state.commandBusy,
      promptRestore: state.promptRestore ?? null,
      provider: MODEL.provider,
      model: MODEL.model,
    };
    await act(async () =>
      root.render(
        React.createElement(ConversationComposerDock, {
          snapshot: route,
          routeSnapshot: route,
          sessionAddress: state.sessionId,
          selectedSessionId: state.selectedSessionId ?? state.sessionId,
          transitioning: state.transitioning ?? false,
          composerFocusRequest: 0,
          projects: [],
          showProjectSelector: false,
          activeProjectPath: '/project',
          activeProjectLabel: 'project',
          onClearProject: noop,
          onSelectProject: noop,
          draftWorkflow: null,
          draftOrchestrationMode: null,
          draftModelSelection: null,
          contextIndicator: null,
          usageReadout: null,
          goalIsland: null,
          onAddProject: noop,
          draftMode: state.draftMode ?? false,
          draftId: '',
          agentMode: false,
          reviewActive: state.active,
          dropTargetRef: { current: null },
          routeProject: '/project',
          island,
          submission: {
            goalSubmissionId: '',
            reviewItems: [],
            steerItems: state.steerItems ?? [],
            pendingPromptIds: state.pending ?? [],
            holdSlashCommand: noop,
            actions,
          },
          settledItems: state.items,
          openFile: noop,
          recoveryScope: state.sessionId,
          hasConversation: true,
        })
      )
    );
  };
  if (initial.draft) {
    const { stashComposerDraft } = await import('./composer-draft');
    stashComposerDraft(state.sessionId, initial.draft);
  }
  if (initial.attachments) {
    const { stashComposerAttachments } = await import('./composer-draft');
    stashComposerAttachments(state.sessionId, initial.attachments);
  }
  await show();
  const input = () => document.querySelector('textarea');
  const ghost = () => document.querySelector('.composer-prediction');
  const type = (text) =>
    act(async () => {
      input().focus();
      Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input(), text);
      input().dispatchEvent(new window.Event('input', { bubbles: true }));
    });
  const key = (key, options = {}) =>
    act(async () => {
      input().dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }));
    });
  const finish = (turnId = `turn-${sequence}`, status) => show({ busy: false, items: turnItems(turnId, status) });
  const answer = (index = 0, text = SUGGESTION, overrides = {}) =>
    act(async () => {
      const pending = predictions[index];
      assert.ok(pending, 'a prediction request was issued');
      pending.resolve({
        value: {
          threadId: pending.request.sessionId,
          afterTurnId: pending.request.args[0],
          predictionId: pending.request.args[1],
          text,
          ...overrides,
        },
      });
    });
  const enabled = async (value) => {
    const { setComposerPredictions } = await import('./composer-prediction-preference');
    await act(async () => setComposerPredictions(value));
  };
  return {
    window,
    document,
    root,
    show,
    input,
    ghost,
    type,
    key,
    finish,
    answer,
    enabled,
    predictions,
    cancellations,
    submits,
    sessionId: () => state.sessionId,
  };
}

test('a new completed turn shows a prediction without writing, saving, or submitting it', async (t) => {
  const view = await mountComposer(t);
  await view.finish('completed-turn');
  assert.equal(view.predictions.length, 1, 'one prediction starts after the active turn completes');
  assert.equal(view.predictions[0].request.sessionId, view.sessionId());
  assert.equal(view.predictions[0].request.args[0], 'completed-turn');
  await view.answer();
  assert.equal(view.ghost()?.textContent.includes(SUGGESTION), true);
  assert.equal(view.input().value, '', 'the suggestion is not draft text');
  assert.equal(view.document.querySelector('button.send-button').disabled, true);
  view.window.dispatchEvent(new view.window.Event('pagehide'));
  assert.equal(view.window.localStorage.getItem('mixdog.composer-drafts')?.includes(SUGGESTION), false);
  await view.key('Enter');
  assert.deepEqual(view.submits, [], 'Enter does not accept or send a prediction');
});

for (const acceptance of ['Tab', 'ArrowRight', 'button']) {
  test(`${acceptance} accepts the suggestion into the draft without sending`, async (t) => {
    const view = await mountComposer(t);
    await view.finish();
    await view.answer();
    if (acceptance === 'button') {
      await act(async () => view.document.querySelector('button[aria-label="Accept suggested message"]').click());
    } else await view.key(acceptance);
    assert.equal(view.input().value, SUGGESTION);
    assert.equal(view.ghost(), null);
    assert.deepEqual(view.submits, []);
    assert.equal(view.document.querySelector('button.send-button').disabled, false);
    await view.key('Enter');
    assert.equal(view.submits.length, 1);
    assert.equal(view.submits[0], SUGGESTION);
  });
}

test('modified and repeated acceptance keys leave the suggestion out of the draft', async (t) => {
  const view = await mountComposer(t);
  await view.finish();
  await view.answer();
  for (const [key, options] of [
    ['Tab', { shiftKey: true }],
    ['Tab', { ctrlKey: true }],
    ['ArrowRight', { metaKey: true }],
    ['ArrowRight', { altKey: true }],
    ['Tab', { repeat: true }],
  ]) {
    await view.key(key, options);
    assert.equal(view.input().value, '');
    assert.ok(view.ghost());
  }
  assert.deepEqual(view.submits, []);
});

test('initial history and switching the preference on never predict an old turn', async (t) => {
  const view = await mountComposer(t, { busy: false, items: turnItems('old'), enabled: false });
  await view.enabled(true);
  await view.show({ items: [...turnItems('old')] });
  assert.equal(view.predictions.length, 0);
  await view.show({ busy: true });
  await view.finish('new');
  assert.equal(view.predictions.length, 1);
  await view.show({ items: [...turnItems('new')] });
  await view.enabled(false);
  await view.enabled(true);
  assert.equal(view.predictions.length, 1, 'the same turn is never regenerated');
});

for (const [name, initial] of [
  ['disabled', { enabled: false }],
  ['restored draft', { draft: 'keep my draft' }],
  [
    'queued prompt',
    {
      steerItems: [
        { id: 'queued', kind: 'user', text: 'Waiting prompt', pending: true, accepted: true, submittedAt: 1 },
      ],
    },
  ],
  ['pending submission', { pending: ['pending'] }],
  ['inactive pane', { active: false }],
  ['held lane', { selectedSessionId: 'incoming-session' }],
  ['command in progress', { commandBusy: true }],
  ['transition', { transitioning: true }],
  ['new-task draft', { draftMode: true }],
  [
    'restored attachment',
    {
      attachments: [
        { id: 1, kind: 'file', name: 'notes.txt', mimeType: 'text/plain', data: 'notes', token: '[File #1]' },
      ],
    },
  ],
]) {
  test(`${name} does not request a suggestion`, async (t) => {
    const view = await mountComposer(t, initial);
    await view.finish();
    assert.equal(view.predictions.length, 0);
    assert.equal(view.ghost(), null);
  });
}

test('whitespace and a newer user prompt are not an empty completed conversation', async (t) => {
  const view = await mountComposer(t);
  await view.type(' ');
  await view.finish('one');
  assert.equal(view.predictions.length, 0);
  await view.type('');
  assert.equal(view.predictions.length, 0, 'clearing typed text does not regenerate');
  await view.show({ busy: true });
  await view.show({
    busy: false,
    items: [...turnItems('two'), { kind: 'user', id: 'new', text: 'Next', turnId: 'three' }],
  });
  assert.equal(view.predictions.length, 0);
});

test('a prompt handed back in the completion commit prevents the transient empty draft from predicting', async (t) => {
  const view = await mountComposer(t);
  const { nextComposerSubmissionId } = await import('./composer-draft');
  const id = nextComposerSubmissionId();
  await view.show({
    busy: false,
    items: turnItems('restore-turn'),
    promptRestore: {
      id: 'restore-offer',
      ids: [id],
      text: 'Keep this prompt',
      device: 'desktop',
      at: 1,
    },
  });
  assert.equal(view.input().value, 'Keep this prompt');
  assert.equal(view.predictions.length, 0);
});

for (const status of ['failed', 'cancelled']) {
  test(`${status} turns do not predict`, async (t) => {
    const view = await mountComposer(t);
    await view.finish(`turn-${status}`, status);
    assert.equal(view.predictions.length, 0);
  });
}

test('completion arriving just before or just after idle requests only once', async (t) => {
  const view = await mountComposer(t);
  await view.show({ items: turnItems('first') });
  assert.equal(view.predictions.length, 0, 'still running');
  await view.show({ busy: false });
  assert.equal(view.predictions.length, 1);
  await view.show({ busy: true });
  await view.show({ busy: false });
  assert.equal(view.predictions.length, 1, 'the previous completion is not reused');
  await view.show({ items: turnItems('second') });
  assert.equal(view.predictions.length, 2);
});

for (const cause of [
  'typing',
  'paste',
  'composition',
  'new turn',
  'session switch',
  'toggle off',
  'inactive pane',
  'unmount',
]) {
  test(`${cause} cancels an in-flight request and discards its late reply`, async (t) => {
    const view = await mountComposer(t);
    await view.finish();
    assert.equal(view.predictions.length, 1);
    if (cause === 'typing') await view.type('My words');
    if (cause === 'paste')
      await act(async () => {
        const event = new view.window.Event('paste', { bubbles: true, cancelable: true });
        Object.defineProperty(event, 'clipboardData', { value: { files: [], items: [], getData: () => '' } });
        view.input().dispatchEvent(event);
      });
    if (cause === 'composition')
      await act(async () => {
        view.input().dispatchEvent(new view.window.CompositionEvent('compositionstart', { bubbles: true, data: '한' }));
      });
    if (cause === 'new turn') await view.show({ busy: true });
    if (cause === 'session switch') await view.show({ sessionId: 'other-session', busy: false });
    if (cause === 'toggle off') await view.enabled(false);
    if (cause === 'inactive pane') await view.show({ active: false });
    if (cause === 'unmount') await act(async () => view.root.unmount());
    assert.equal(view.cancellations.length, 1);
    assert.deepEqual(view.cancellations[0], {
      capability: 'cancelNextMessagePrediction',
      sessionId: view.predictions[0].request.sessionId,
      args: [view.predictions[0].request.args[1]],
    });
    await view.answer();
    assert.equal(view.ghost(), null);
    assert.deepEqual(view.submits, []);
  });
}

test('typing removes a displayed prediction and clearing the input does not bring it back', async (t) => {
  const view = await mountComposer(t);
  await view.finish();
  await view.answer();
  await view.type('My own message');
  assert.equal(view.ghost(), null);
  assert.equal(view.input().value, 'My own message');
  await view.type('');
  await view.show();
  assert.equal(view.predictions.length, 1);
  assert.equal(view.ghost(), null);
});

for (const options of [{ isComposing: true }, { keyCode: 229 }]) {
  test(`IME acceptance keys do not take a suggestion (${JSON.stringify(options)})`, async (t) => {
    const view = await mountComposer(t);
    await view.finish();
    await view.answer();
    await view.key('Tab', options);
    assert.equal(view.input().value, '');
    assert.equal(view.ghost(), null);
    assert.deepEqual(view.submits, []);
  });
}

test('a slash palette retains Tab completion after a prediction is dismissed', async (t) => {
  const view = await mountComposer(t);
  await view.finish();
  await view.answer();
  await view.type('/');
  await view.key('Tab');
  assert.match(view.input().value, /^\/\S+ /);
  assert.equal(view.ghost(), null);
  assert.deepEqual(view.submits, []);
});

test('mismatched reply identity and a null prediction never reach the draft', async (t) => {
  const view = await mountComposer(t);
  for (const [index, overrides] of [
    { threadId: 'wrong-session' },
    { afterTurnId: 'wrong-turn' },
    { predictionId: 'wrong-request' },
    { text: null },
  ].entries()) {
    if (index) await view.show({ busy: true });
    await view.finish(`reply-${index}`);
    await view.answer(index, SUGGESTION, overrides);
    assert.equal(view.ghost(), null);
    assert.equal(view.input().value, '');
  }
});

test('a cancelled older request cannot replace the next turn’s suggestion', async (t) => {
  const view = await mountComposer(t);
  await view.finish('old-request');
  await view.show({ busy: true });
  await view.finish('current-request');
  assert.equal(view.predictions.length, 2);
  assert.equal(view.cancellations.length, 1);
  await view.answer(1, 'Keep the current suggestion.');
  await view.answer(0, 'Discard this old suggestion.');
  assert.match(view.ghost().textContent, /Keep the current suggestion/);
  assert.equal(view.ghost().textContent.includes('Discard'), false);
  assert.equal(view.input().value, '');
});

test('replaying a discarded turn after reconnect does not generate it again', async (t) => {
  const view = await mountComposer(t);
  await view.finish('discarded');
  await view.answer();
  await view.type('My own text');
  await view.type('');
  await view.show({ busy: true, items: [] });
  await view.finish('discarded');
  assert.equal(view.predictions.length, 1);
  assert.equal(view.ghost(), null);
  await view.show({ busy: true });
  await view.finish('fresh');
  assert.equal(view.predictions.length, 2, 'a genuinely new turn can still predict');
});

test('prediction controls have translations in every supported UI language', async () => {
  const { SUPPORTED_UI_LANGUAGES } = await import('../shared/ui-language');
  for (const { value } of SUPPORTED_UI_LANGUAGES) {
    if (value === 'en') continue;
    const catalog = JSON.parse(readFileSync(new URL(`./locales/${value}.json`, import.meta.url), 'utf8'));
    for (const key of [
      'Composer predictions',
      'Suggest your next message after a reply. Uses the enabled Maintainer model configured in Agents.',
      'Accept suggested message',
      'Tab or → to accept',
    ]) {
      assert.ok(catalog[key]?.trim(), `${value}: ${key}`);
    }
  }
});

test('prediction requests also work on a browser without crypto.randomUUID', async (t) => {
  const view = await mountComposer(t);
  t.mock.method(globalThis.crypto, 'randomUUID', () => {
    throw new TypeError('randomUUID is unavailable');
  });
  await view.finish();
  assert.equal(view.predictions.length, 1);
  assert.ok(view.predictions[0].request.args[1]);
  await view.answer();
  assert.ok(view.ghost());
});

import { readFileSync } from 'node:fs';
import React, { act, useState } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
const { restore: restoreBootstrapDom } = installTestDom(null);
const [
  { useConversationPendingPrompts },
  { useConversationSubmission },
  { useConversationComposerActions },
  { pendingPromptTranscriptItems },
  { defaultSessionLaneStore },
  { followSessionStates },
  { connect, sessionReducer, sessionStateOf },
  { MockNetwork },
] = await Promise.all([
  import('./use-conversation-pending-prompts.ts'),
  import('./use-conversation-submission.ts'),
  import('./conversation-support.tsx'),
  import('./conversation-prompt-items.ts'),
  import('./session-lane-store.ts'),
  import('./remote-session-states.ts'),
  import('../../../../packages/protocol-client/src/index.ts'),
  import('../../../../packages/protocol-client/src/mock.ts'),
]);
const protocolOptions = JSON.parse(
  readFileSync(new URL('../../../../packages/protocol-client/conformance/options.json', import.meta.url), 'utf8')
);
function mountDom(t) {
  const { document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event'],
    rootId: 'root',
  });
  return { document, root };
}
async function mountPendingHarness(t, { queuedAtSubmit = true } = {}) {
  const { root } = mountDom(t);
  const view = {
    optimisticPrompts: [],
    steerItems: [],
    pendingItems: [],
    actions: null,
    setOptimisticPrompts: null,
  };
  const host = { reply: null, replies: new Map() };
  const refs = {
    acceptSnapshotContextRef: {
      current: { snapshotRevision: undefined, restoring: false, snapshotPreview: false },
    },
    armFollowOnSubmitRef: { current: () => {} },
    composerActions: {
      current: {
        invokeResult: (action) => action(),
        submit: (_content, options) =>
          new Promise((resolve) => {
            host.reply = resolve;
            if (options?.id !== undefined) host.replies.set(String(options.id), resolve);
          }),
      },
    },
    draftModeRef: { current: false },
    goalSubmission: { current: null },
    goalSubmitScopeRef: { current: 's1' },
    queuedBehindTurnAtSubmit: { current: queuedAtSubmit },
    routeSessionIdRef: { current: 's1' },
    suppressDraftSubmitPaintHandoff: { current: false },
  };
  // biome-ignore lint/correctness/noComponentHookFactories: a test harness closing over the mount's props, as the *.test.* override allows
  function Harness({
    sessionKey = 's1',
    settledItems = [],
    queued = [],
    busy = false,
    compacting = false,
    hasOlder = false,
    turnId = '',
    snapshotRevision,
    snapshotPreview = false,
    restoring = false,
  }) {
    const [optimisticPrompts, setOptimisticPrompts] = useState([]);
    refs.acceptSnapshotContextRef.current = { snapshotRevision, restoring, snapshotPreview };
    const pending = useConversationPendingPrompts({
      optimisticPrompts,
      setOptimisticPrompts,
      settledItems,
      queued,
      transcriptSessionKey: sessionKey,
      promotedOwnDraft: { current: false },
      busy,
      compacting,
      hasOlder,
      turnId,
      snapshotRevision,
      snapshotPreview,
      restoring,
    });
    view.actions = useConversationComposerActions({
      ...refs,
      goalSubmission: pending.goalSubmission,
      goalSubmitScopeRef: pending.goalSubmitScopeRef,
      setOptimisticPrompts,
    });
    view.optimisticPrompts = optimisticPrompts;
    view.steerItems = pending.steerItems;
    view.pendingItems = pending.transcriptPendingPromptItems;
    view.setOptimisticPrompts = setOptimisticPrompts;
    return null;
  }
  const show = (props) => act(async () => root.render(React.createElement(Harness, props)));
  const submit = async (text, id) => {
    let sending;
    await act(async () => {
      sending = view.actions.composerSubmit(text, { id });
    });
    return { sending, id };
  };
  const accept = async ({ sending, id }, value = true) => {
    await act(async () => {
      const resolve = (id !== undefined ? host.replies.get(String(id)) : null) ?? host.reply;
      resolve(value);
      await sending;
    });
  };
  const acceptAndShow = async ({ sending, id }, value, props) => {
    await act(async () => {
      const resolve = (id !== undefined ? host.replies.get(String(id)) : null) ?? host.reply;
      resolve(value);
      await sending;
      root.render(React.createElement(Harness, props));
    });
  };
  return { view, show, submit, accept, acceptAndShow };
}
const baseRunning = [
  { kind: 'user', id: 'u1', text: 'first prompt' },
  { kind: 'assistant', id: 'a1', text: 'working...' },
];

export {
  MockNetwork,
  baseRunning,
  connect,
  defaultSessionLaneStore,
  followSessionStates,
  mountDom,
  mountPendingHarness,
  pendingPromptTranscriptItems,
  protocolOptions,
  restoreBootstrapDom,
  sessionReducer,
  sessionStateOf,
  useConversationSubmission,
};

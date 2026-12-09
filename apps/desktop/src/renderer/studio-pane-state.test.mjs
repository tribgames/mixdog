import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'http://localhost:5173/' },
  actEnvironment: false,
});
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

// Dev Electron window: served over http://localhost with a native desktop bridge.
window.mixdogDesktop = { bootContext: { bootId: 'dev-boot-1' } };

const { createRoot } = await import('react-dom/client');
const { contentLocalStorage, purgeRemoteConversationCaches } = await import('./remote-conversation-privacy.ts');
const { useStudioLaneChoice } = await import('./studio-pane-catalog.ts');
const { useStudioRouteSync } = await import('./studio-pane-route.ts');
const { useStudioDraft } = await import('./studio-pane-state.ts');

const geminiImageSpec = {
  defaultModel: 'imagen-4',
  controls: {},
  models: [
    { id: 'imagen-3', label: 'Imagen 3', controls: {} },
    { id: 'imagen-4', label: 'Imagen 4', controls: {} },
  ],
};
const geminiVideoSpec = {
  defaultModel: 'gemini_omni_1.1_flash',
  controls: {},
  models: [{ id: 'gemini_omni_1.1_flash', label: 'Gemini Omni 1.1 Flash', controls: {} }],
};
const geminiLane = {
  id: 'gemini',
  label: 'Gemini',
  authType: 'api-key',
  authProvider: 'google',
  authenticated: true,
  kinds: ['image', 'video'],
  supportedKinds: ['image', 'video'],
  image: geminiImageSpec,
  video: geminiVideoSpec,
};
const dreaminaVideoSpec = {
  defaultModel: 'seedance-2',
  controls: {},
  models: [
    { id: 'seedance-2', label: 'Dreamina Seedance 2.0', controls: {} },
    { id: 'seedance-2-mini', label: 'Dreamina Seedance 2.0 Mini', controls: {} },
  ],
};
const dreaminaPendingLane = {
  id: 'dreamina',
  label: 'Dreamina',
  authType: 'connector',
  authProvider: 'dreamina',
  authenticated: true,
  catalogPending: true,
  kinds: [],
  supportedKinds: ['image', 'video'],
  image: null,
  video: null,
};
const dreaminaReadyLane = {
  ...dreaminaPendingLane,
  catalogPending: false,
  kinds: ['video'],
  video: dreaminaVideoSpec,
};

function clearAllStorage() {
  window.localStorage.clear();
  contentLocalStorage().removeItem('mixdog.studio-draft.v1');
}

test('reloading in dev Electron restores the last kind and each kind’s last model, even when a lane catalog loads late', async () => {
  clearAllStorage();
  const pushedDefaults = [];
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setMediaDefault') pushedDefaults.push(args[0]);
      if (capability === 'getMediaDefault') return { value: null, snapshot: null };
      return { value: null, snapshot: null };
    },
  };

  let state;
  function Harness({ lanes }) {
    const draft = useStudioDraft(true, api);
    const choice = useStudioLaneChoice({
      lanes,
      kind: draft.kind,
      setKind: draft.setKind,
      laneId: draft.laneId,
      model: draft.model,
    });
    useStudioRouteSync({
      active: true,
      activeModel: choice.activeModel,
      api,
      kind: draft.kind,
      lane: choice.lane,
      laneId: draft.laneId,
      lanePending: choice.lanePending,
      model: draft.model,
      setOptions: draft.setOptions,
      spec: choice.spec,
    });
    state = { draft, choice };
    return null;
  }

  // Session 1: pick an image model, then switch to video and pick Dreamina Seedance 2.0 Mini.
  const host1 = document.createElement('main');
  document.body.append(host1);
  const root1 = createRoot(host1);
  try {
    await act(async () => root1.render(React.createElement(Harness, { lanes: [geminiLane, dreaminaReadyLane] })));
    await act(async () => {
      state.draft.setLaneId('gemini');
      state.draft.setModel('imagen-4');
    });
    await act(async () => {
      state.draft.setKind('video');
    });
    await act(async () => {
      state.draft.setLaneId('dreamina');
      state.draft.setModel('seedance-2-mini');
    });
    assert.equal(state.draft.kind, 'video');
    assert.equal(state.choice.lane?.id, 'dreamina');
    assert.equal(state.choice.activeModel, 'seedance-2-mini');
  } finally {
    await act(async () => root1.unmount());
    host1.remove();
  }

  // In dev Electron, both the draft metadata and route preference land in localStorage and survive startup checks.
  assert.ok(window.localStorage.getItem('mixdog.studio-draft.v1'), 'dev Electron persists mixdog.studio-draft.v1');
  purgeRemoteConversationCaches(window.localStorage, window.sessionStorage, undefined);
  assert.ok(window.localStorage.getItem('mixdog.studio-draft.v1'), 'startup purge leaves dev Electron draft intact');
  pushedDefaults.length = 0;

  // Session 2: Dreamina catalog is still loading while Gemini is already ready.
  const host2 = document.createElement('main');
  document.body.append(host2);
  const root2 = createRoot(host2);
  try {
    await act(async () => root2.render(React.createElement(Harness, { lanes: [geminiLane, dreaminaPendingLane] })));
    assert.equal(state.draft.kind, 'video', 'Studio reopens on the last kind');
    assert.equal(state.choice.lanePending, true, 'late Dreamina catalog is recognized as pending');
    assert.equal(state.choice.lane, null, 'no unrelated lane stands in while Dreamina loads');
    assert.deepEqual(pushedDefaults, [], 'must never overwrite media/defaults.json while loading');

    // Dreamina catalog lands late: Studio settles on Seedance 2.0 Mini without touching runtime defaults.
    await act(async () => root2.render(React.createElement(Harness, { lanes: [geminiLane, dreaminaReadyLane] })));
    assert.equal(state.choice.lanePending, false);
    assert.equal(state.choice.lane?.id, 'dreamina');
    assert.equal(state.choice.activeModel, 'seedance-2-mini');
    assert.deepEqual(pushedDefaults, [], 'restoring Studio selection must not overwrite runtime defaults');

    // Switching back to image still remembers Imagen 4.
    await act(async () => state.draft.setKind('image'));
    assert.equal(state.choice.lane?.id, 'gemini');
    assert.equal(state.choice.activeModel, 'imagen-4');
  } finally {
    await act(async () => root2.unmount());
    host2.remove();
  }
});

test('when local storage is empty, useStudioDraft hydrates per-kind defaults from the core without a stand-in overwriting them', async () => {
  clearAllStorage();
  const pushedDefaults = [];
  let resolveVideoDefault;
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setMediaDefault') pushedDefaults.push(args[0]);
      if (capability === 'getMediaDefault') {
        if (args[0] === 'video') {
          return {
            value: await new Promise((resolve) => {
              resolveVideoDefault = resolve;
            }),
            snapshot: null,
          };
        }
        return { value: null, snapshot: null };
      }
      return { value: null, snapshot: null };
    },
  };

  let state;
  function Harness({ lanes }) {
    const draft = useStudioDraft(true, api);
    const choice = useStudioLaneChoice({
      lanes,
      kind: draft.kind,
      setKind: draft.setKind,
      laneId: draft.laneId,
      model: draft.model,
    });
    useStudioRouteSync({
      active: true,
      activeModel: choice.activeModel,
      api,
      kind: draft.kind,
      lane: choice.lane,
      laneId: draft.laneId,
      lanePending: choice.lanePending,
      model: draft.model,
      setOptions: draft.setOptions,
      spec: choice.spec,
    });
    state = { draft, choice };
    return null;
  }

  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Harness, { lanes: [geminiLane, dreaminaReadyLane] })));
    await act(async () => state.draft.setKind('video'));
    assert.deepEqual(pushedDefaults, [], 'stand-in must not overwrite core default before hydration finishes');

    await act(async () => {
      resolveVideoDefault({ kind: 'video', lane: 'dreamina', model: 'seedance-2-mini' });
    });
    assert.equal(state.choice.lane?.id, 'dreamina');
    assert.equal(state.choice.activeModel, 'seedance-2-mini');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('remembered kind stays selected while its only offering lane has a pending catalog, then settles when that catalog lands', async () => {
  clearAllStorage();
  const geminiImageOnlyLane = {
    ...geminiLane,
    kinds: ['image'],
    supportedKinds: ['image'],
    video: null,
  };
  const pushedDefaults = [];
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setMediaDefault') pushedDefaults.push(args[0]);
      if (capability === 'getMediaDefault') return { value: null, snapshot: null };
      return { value: null, snapshot: null };
    },
  };

  let state;
  function Harness({ lanes }) {
    const draft = useStudioDraft(true, api);
    const choice = useStudioLaneChoice({
      lanes,
      kind: draft.kind,
      setKind: draft.setKind,
      laneId: draft.laneId,
      model: draft.model,
    });
    useStudioRouteSync({
      active: true,
      activeModel: choice.activeModel,
      api,
      kind: draft.kind,
      lane: choice.lane,
      laneId: draft.laneId,
      lanePending: choice.lanePending,
      model: draft.model,
      setOptions: draft.setOptions,
      spec: choice.spec,
    });
    state = { draft, choice };
    return null;
  }

  // Session 1: user picks video -> Dreamina Seedance 2.0 Mini.
  const host1 = document.createElement('main');
  document.body.append(host1);
  const root1 = createRoot(host1);
  try {
    await act(async () =>
      root1.render(React.createElement(Harness, { lanes: [geminiImageOnlyLane, dreaminaReadyLane] }))
    );
    await act(async () => state.draft.setKind('video'));
    await act(async () => {
      state.draft.setLaneId('dreamina');
      state.draft.setModel('seedance-2-mini');
    });
  } finally {
    await act(async () => root1.unmount());
    host1.remove();
  }

  // Session 2 (reload): Gemini returns image-only first while Dreamina's video catalog is still pending.
  pushedDefaults.length = 0;
  const host2 = document.createElement('main');
  document.body.append(host2);
  const root2 = createRoot(host2);
  try {
    await act(async () =>
      root2.render(React.createElement(Harness, { lanes: [geminiImageOnlyLane, dreaminaPendingLane] }))
    );
    assert.equal(state.draft.kind, 'video', 'pending Dreamina video catalog must hold the remembered video kind');
    assert.equal(state.choice.lanePending, true);
    assert.deepEqual(pushedDefaults, []);

    // Once Dreamina's catalog lands, Studio settles on video -> Seedance 2.0 Mini without pushing setMediaDefault.
    await act(async () =>
      root2.render(React.createElement(Harness, { lanes: [geminiImageOnlyLane, dreaminaReadyLane] }))
    );
    assert.equal(state.draft.kind, 'video');
    assert.equal(state.choice.lane?.id, 'dreamina');
    assert.equal(state.choice.activeModel, 'seedance-2-mini');
    assert.deepEqual(pushedDefaults, []);
  } finally {
    await act(async () => root2.unmount());
    host2.remove();
  }
});

test('Studio leaves the model unset when nothing is saved, and hydrates last-used changes when reopened', async () => {
  clearAllStorage();
  const saved = { image: null, video: null, audio: null };
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'getMediaDefault') return { value: saved[args[0]] ?? null, snapshot: null };
      return { value: null, snapshot: null };
    },
  };

  let state;
  function Harness({ active, lanes }) {
    const draft = useStudioDraft(active, api);
    const choice = useStudioLaneChoice({
      lanes,
      kind: draft.kind,
      setKind: draft.setKind,
      laneId: draft.laneId,
      model: draft.model,
    });
    state = { draft, choice };
    return null;
  }

  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const allLanes = [geminiLane, dreaminaReadyLane];
  try {
    // Nothing set: Studio must not silently show a model as chosen even though signed-in lanes exist.
    await act(async () => root.render(React.createElement(Harness, { active: true, lanes: allLanes })));
    await act(async () => Promise.resolve());
    assert.equal(state.choice.lane, null);
    assert.equal(state.choice.activeModel, '');

    // Agent generates an image and a video, recording last-used in core -> reopening Studio shows them.
    await act(async () => root.render(React.createElement(Harness, { active: false, lanes: allLanes })));
    saved.image = { kind: 'image', lane: 'gemini', model: 'imagen-4' };
    saved.video = { kind: 'video', lane: 'dreamina', model: 'seedance-2-mini' };
    await act(async () => root.render(React.createElement(Harness, { active: true, lanes: allLanes })));
    await act(async () => Promise.resolve());
    assert.equal(state.choice.lane?.id, 'gemini');
    assert.equal(state.choice.activeModel, 'imagen-4');

    await act(async () => state.draft.setKind('video'));
    assert.equal(state.choice.lane?.id, 'dreamina');
    assert.equal(state.choice.activeModel, 'seedance-2-mini');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

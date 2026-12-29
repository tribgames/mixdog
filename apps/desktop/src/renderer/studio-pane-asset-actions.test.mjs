import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'HTMLButtonElement', 'HTMLTextAreaElement', 'FileReader'],
  actEnvironment: false,
});
globalThis.Blob = dom.window.Blob;
globalThis.File = dom.window.File;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const {
  readStudioDraftReferenceState,
  removeStudioAssetReferences,
  writeStudioAssetReferences,
  writeStudioDraftReferences,
} = await import('./studio-draft-cache.ts');
const { studioReferenceChip } = await import('./studio-media-types.ts');
const { cacheHostJobOutputs, mediaJobHostFor, openHostPane, releaseHostPane, removeHostResults } = await import(
  './studio-media-job-host.ts'
);
const { createStudioAssetActions, useStudioCompletedJobRequests } = await import('./studio-pane-asset-actions.ts');
const {
  createStudioAssetRoutes,
  resolveStudioReuseRoute,
  studioMakeVideoState,
  studioPictureDigest,
  studioReferenceActionState,
  useStudioAssetPictureIndex,
} = await import('./studio-pane-asset-routes.ts');
const { StudioGallery } = await import('./studio-gallery.tsx');
const { StudioDetailViewer } = await import('./studio-media-components.tsx');
const { EMPTY_STUDIO_ATTACHMENTS, studioAllAttachments, studioFitAttachments, studioSlotContext } = await import(
  './studio-attachments.ts'
);
const { DEFAULT_STUDIO_OPTIONS, modelControls } = await import('./studio-support.ts');

const PNG_BYTES = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);

function makeAttachments({
  pictures = [],
  videos = [],
  audios = [],
  keptPictures = [],
  keptVideos = [],
  keptAudios = [],
} = {}) {
  return {
    ...EMPTY_STUDIO_ATTACHMENTS,
    pictures,
    videos,
    audios,
    keptPictures,
    keptVideos,
    keptAudios,
  };
}

function memoryStore() {
  const map = new Map();
  return {
    async read(key) {
      return map.get(key);
    },
    async write(key, value) {
      map.set(key, structuredClone(value));
    },
    async remove(key) {
      map.delete(key);
    },
  };
}

function makeHarness({
  lanes = [],
  initial = {},
  jobs = [],
  referenceStore = memoryStore(),
  readOriginalMedia = async () => ({ bytes: PNG_BYTES.buffer, mime: 'image/png' }),
} = {}) {
  const initialKind = initial.kind ?? 'image';
  const initialLaneId = initial.laneId ?? 'gemini';
  const initialModel = initial.model ?? 'imagen';
  const initialRoutes = initial.routes
    ? structuredClone(initial.routes)
    : { [initialKind]: { laneId: initialLaneId, model: initialModel } };
  const initialAttachments =
    initial.attachments ??
    makeAttachments({
      pictures: initial.refs ?? [{ base64: 'ZHJhZnQ=', mime: 'image/png', url: 'data:image/png;base64,ZHJhZnQ=' }],
      videos: (initial.clips ?? []).filter((clip) => clip.kind === 'video'),
      audios: (
        initial.clips ?? [
          { kind: 'audio', mime: 'audio/mpeg', name: 'held sound', assetId: 'held-audio-1', seconds: 4 },
        ]
      ).filter((clip) => clip.kind === 'audio'),
      keptPictures: initial.keptPictures ?? [],
      keptVideos: initial.keptVideos ?? [],
      keptAudios: initial.keptAudios ?? [],
    });
  const state = {
    kind: initialKind,
    laneId: initialLaneId,
    model: initialModel,
    routes: initialRoutes,
    options: { ...DEFAULT_STUDIO_OPTIONS, ...(initial.options ?? {}) },
    prompt: initial.prompt ?? 'existing draft prompt',
    attachments: initialAttachments,
    selected: initial.selected ?? { id: 'opened-asset', kind: 'image' },
    hoverId: 'hover-1',
    jobs: [...jobs],
    error: '',
    busyReferenceIds: new Set(),
    busyVideoIds: new Set(),
    rememberedPictures: [],
  };
  const calls = {
    started: [],
    addedFiles: [],
    addedClips: [],
    toasts: [],
    focused: 0,
  };
  const promptRef = {
    current: {
      focus() {
        calls.focused += 1;
      },
    },
  };
  const setKind = (nextKind) => {
    state.kind = nextKind;
    state.laneId = state.routes[nextKind]?.laneId ?? '';
    state.model = state.routes[nextKind]?.model ?? '';
  };
  const setLaneId = (nextLaneId) => {
    state.laneId = nextLaneId;
    state.routes = {
      ...state.routes,
      [state.kind]: { laneId: nextLaneId, model: state.routes[state.kind]?.model ?? '' },
    };
  };
  const setModel = (nextModel) => {
    state.model = nextModel;
    state.routes = {
      ...state.routes,
      [state.kind]: { laneId: state.routes[state.kind]?.laneId ?? '', model: nextModel },
    };
  };
  const setRoutes = (nextRoutes) => {
    state.routes = { ...nextRoutes };
    state.laneId = state.routes[state.kind]?.laneId ?? '';
    state.model = state.routes[state.kind]?.model ?? '';
  };
  const setOptions = (update) => {
    state.options = typeof update === 'function' ? update(state.options) : update;
  };
  const setAttachments = (update) => {
    state.attachments = typeof update === 'function' ? update(state.attachments) : update;
  };
  const setJobs = (update) => {
    state.jobs = typeof update === 'function' ? update(state.jobs) : update;
  };
  const getDraft = () => ({
    kind: state.kind,
    laneId: state.laneId,
    model: state.model,
    routes: state.routes,
    options: state.options,
    prompt: state.prompt,
    attachments: state.attachments,
  });
  const rememberPicture = (asset, base64) => {
    state.rememberedPictures = [...state.rememberedPictures, { assetId: asset.id, base64 }];
  };
  const showToast = (text, tone = 'info', options = {}) => {
    calls.toasts.push({ text, tone, options });
    return `toast-${calls.toasts.length}`;
  };
  const actions = createStudioAssetActions({
    addFiles: async (files) => {
      calls.addedFiles.push([...files]);
    },
    deferredDeletes: { hide() {}, undo() {} },
    getDraft,
    jobs: state.jobs,
    lanes,
    promptRef,
    readOriginalMedia,
    referenceStore,
    rememberPicture,
    selected: state.selected,
    setAttachments,
    setError: (error) => {
      state.error = error;
    },
    setHoverId: (id) => {
      state.hoverId = id;
    },
    setJobs,
    setKind,
    setLaneId,
    setModel,
    setOptions,
    setPrompt: (prompt) => {
      state.prompt = prompt;
    },
    setRoutes,
    setSelected: (selected) => {
      state.selected = selected;
    },
    showToast,
    startQueuedRequest: async (request) => {
      calls.started.push(request);
      return true;
    },
  });
  const activeLane = lanes.find((entry) => entry.id === state.laneId && entry.authenticated) ?? null;
  const activeSpec = activeLane ? activeLane[state.kind] : null;
  const controls = modelControls(activeSpec, state.model);
  const routes = createStudioAssetRoutes({
    lanes,
    lane: activeLane,
    laneId: state.laneId,
    model: state.model,
    routes: state.routes,
    kind: state.kind,
    options: state.options,
    prompt: state.prompt,
    attachments: state.attachments,
    getDraft,
    controls,
    clipLookOf: () => ({ seconds: 5 }),
    addAssetClip: (asset, look) => {
      calls.addedClips.push({ asset, look });
      return true;
    },
    addAssetReference: actions.addAssetReference,
    startVideoFrom: actions.startVideoFrom,
    setKind,
    setLaneId,
    setModel,
    setRoutes,
    setOptions,
    setPrompt: (prompt) => {
      state.prompt = prompt;
    },
    setAttachments,
    setSelected: (selected) => {
      state.selected = selected;
    },
    promptRef,
    busyReferenceIds: state.busyReferenceIds,
    setBusyReferenceIds: (update) => {
      state.busyReferenceIds = typeof update === 'function' ? update(state.busyReferenceIds) : update;
    },
    busyVideoIds: state.busyVideoIds,
    setBusyVideoIds: (update) => {
      state.busyVideoIds = typeof update === 'function' ? update(state.busyVideoIds) : update;
    },
    showToast,
  });
  return { state, calls, actions, routes, referenceStore };
}

const geminiLane = {
  id: 'gemini',
  label: 'Google Gemini',
  authType: 'api-key',
  authProvider: 'gemini',
  authenticated: true,
  supportedKinds: ['image', 'video', 'audio'],
  kinds: ['image', 'video'],
  image: {
    defaultModel: 'imagen',
    controls: { maxReferences: 3 },
    models: [{ id: 'imagen', label: 'Imagen 4', controls: { maxReferences: 3 } }],
  },
  video: {
    defaultModel: 'veo',
    controls: { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 },
    models: [
      {
        id: 'veo',
        label: 'Veo 3',
        controls: { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 },
      },
    ],
  },
};

const dreaminaLane = {
  id: 'dreamina',
  label: 'Dreamina',
  authType: 'connector',
  authProvider: 'dreamina',
  authenticated: true,
  supportedKinds: ['image', 'video', 'audio'],
  kinds: ['image', 'video', 'audio'],
  image: {
    defaultModel: 'seedream',
    controls: { maxReferences: 5 },
    models: [{ id: 'seedream', label: 'Seedream 4', controls: { maxReferences: 5 } }],
  },
  video: {
    defaultModel: 'seedance',
    controls: {
      referenceModes: ['reference'],
      maxReferences: 4,
      maxVideoReferences: 2,
      maxAudioReferences: 1,
      maxTotalReferences: 4,
    },
    models: [
      {
        id: 'seedance',
        label: 'Seedance 2',
        controls: {
          referenceModes: ['reference'],
          maxReferences: 4,
          maxVideoReferences: 2,
          maxAudioReferences: 1,
          maxTotalReferences: 4,
        },
      },
    ],
  },
  audio: {
    defaultModel: 'speech',
    controls: { maxReferences: 0 },
    models: [{ id: 'speech', label: 'Speech', controls: { maxReferences: 0 } }],
  },
};

const baseAsset = {
  id: 'asset-1',
  kind: 'image',
  lane: 'gemini',
  model: 'imagen',
  prompt: 'a sunset over mountains',
  options: { aspectRatio: '16:9' },
  mime: 'image/png',
  bytes: 1024,
  createdAt: 100,
};

test('Regenerate refuses to queue when recorded picture or clip references are missing locally, and offers Reuse prompt', async () => {
  const harness = makeHarness({ lanes: [geminiLane] });
  const assetWithMissingPics = { ...baseAsset, referenceCount: 2 };

  await harness.actions.regenerate(assetWithMissingPics);
  assert.equal(harness.calls.started.length, 0, 'never spends credits on a text-only run when references are missing');
  const toast = harness.calls.toasts.at(-1);
  assert.equal(toast.tone, 'warn');
  assert.match(toast.text, /Original reference images aren't on this device/i);
  assert.equal(toast.options.action?.label, 'Reuse prompt');

  // Clicking Reuse prompt from the toast restores the prompt, drops held clips, warns about missing refs, and offers Undo.
  await toast.options.action.run();
  assert.equal(harness.state.prompt, 'a sunset over mountains');
  assert.deepEqual(harness.state.attachments.pictures, []);
  assert.deepEqual(harness.state.attachments.videos, []);
  assert.deepEqual(harness.state.attachments.audios, []);
  assert.deepEqual(harness.state.attachments.keptVideos, []);
  assert.deepEqual(harness.state.attachments.keptAudios, []);
  const reuseToast = harness.calls.toasts.at(-1);
  assert.match(reuseToast.text, /Original reference images aren't saved here/i);
  assert.equal(reuseToast.options.action?.label, 'Undo');

  // Asset made with clips cannot regenerate locally because clips are not cached locally.
  const assetWithClip = { ...baseAsset, id: 'asset-clip', kind: 'video', clipCount: 1 };
  await harness.actions.regenerate(assetWithClip);
  assert.equal(harness.calls.started.length, 0);
  assert.match(harness.calls.toasts.at(-1).text, /Original reference clips aren't on this device/i);

  // Asset made with both pictures and clips names both.
  const assetWithBoth = { ...baseAsset, id: 'asset-both', kind: 'video', referenceCount: 1, clipCount: 1 };
  await harness.actions.regenerate(assetWithBoth);
  assert.equal(harness.calls.started.length, 0);
  assert.match(harness.calls.toasts.at(-1).text, /Original images and clips aren't on this device/i);
});

test('Regenerate runs when all recorded references are cached locally, and preserves pre-change behaviour without counts', async () => {
  const store = memoryStore();
  await writeStudioAssetReferences('asset-cached', [{ base64: 'cmVmMQ==', mime: 'image/png' }], store);
  const harness = makeHarness({ lanes: [geminiLane], referenceStore: store });

  await harness.actions.regenerate({ ...baseAsset, id: 'asset-cached', referenceCount: 1 });
  assert.equal(harness.calls.started.length, 1);
  assert.deepEqual(harness.calls.started[0].references, [
    { base64: 'cmVmMQ==', mime: 'image/png', url: 'data:image/png;base64,cmVmMQ==' },
  ]);

  // Pre-change asset (no referenceCount / clipCount recorded) keeps existing behaviour.
  await harness.actions.regenerate({ ...baseAsset, id: 'asset-legacy' });
  assert.equal(harness.calls.started.length, 2);
  assert.deepEqual(harness.calls.started[1].references, []);
});

test('Reuse prompt drops held clips (visible and kept) and offers Undo restoring the complete previous draft', async () => {
  const store = memoryStore();
  await writeStudioAssetReferences('asset-reused', [{ base64: 'cmV1c2U=', mime: 'image/png' }], store);
  const harness = makeHarness({
    lanes: [geminiLane, dreaminaLane],
    referenceStore: store,
    initial: {
      kind: 'video',
      laneId: 'dreamina',
      model: 'seedance',
      options: { aspectRatio: '9:16', referenceMode: 'reference', duration: 8 },
      prompt: 'my in-progress video prompt',
      attachments: makeAttachments({
        pictures: [null, { base64: 'a2VwdA==', mime: 'image/png', url: 'data:image/png;base64,a2VwdA==' }],
        videos: [{ kind: 'video', mime: 'video/mp4', name: 'walk.mp4', assetId: 'clip-1', seconds: 3 }],
        keptAudios: [{ kind: 'audio', mime: 'audio/mpeg', name: 'kept.mp3', assetId: 'kept-a-1', seconds: 2 }],
      }),
    },
  });

  await harness.actions.reusePrompt({ ...baseAsset, id: 'asset-reused', referenceCount: 1 });
  assert.equal(harness.state.kind, 'image');
  assert.equal(harness.state.laneId, 'gemini');
  assert.equal(harness.state.model, 'imagen');
  assert.equal(harness.state.prompt, 'a sunset over mountains');
  assert.equal(harness.state.options.aspectRatio, '16:9');
  assert.deepEqual(harness.state.attachments.videos, [], 'Reuse drops visible clips not belonging to the recipe');
  assert.deepEqual(harness.state.attachments.audios, []);
  assert.deepEqual(harness.state.attachments.keptVideos, []);
  assert.deepEqual(harness.state.attachments.keptAudios, [], 'Reuse drops kept clips not belonging to the recipe');
  assert.equal(harness.state.attachments.pictures.length, 1);

  const toast = harness.calls.toasts.at(-1);
  assert.equal(toast.options.action?.label, 'Undo');
  toast.options.action.run();

  assert.equal(harness.state.kind, 'video');
  assert.equal(harness.state.laneId, 'dreamina');
  assert.equal(harness.state.model, 'seedance');
  assert.equal(harness.state.prompt, 'my in-progress video prompt');
  assert.equal(harness.state.options.aspectRatio, '9:16');
  assert.equal(harness.state.options.referenceMode, 'reference');
  assert.equal(harness.state.options.duration, 8);
  assert.equal(harness.state.attachments.pictures[0], null);
  assert.equal(harness.state.attachments.pictures[1].base64, 'a2VwdA==');
  assert.equal(harness.state.attachments.videos[0].assetId, 'clip-1');
  assert.equal(harness.state.attachments.keptAudios[0].assetId, 'kept-a-1');
});

test('To video from a picture and from a sound both offer Undo restoring the previous draft', async () => {
  const pictureHarness = makeHarness({
    lanes: [geminiLane],
    initial: {
      kind: 'image',
      laneId: 'gemini',
      model: 'imagen',
      prompt: 'keep this',
      refs: [{ base64: 'b2xk', mime: 'image/png', url: 'data:image/png;base64,b2xk' }],
      clips: [{ kind: 'audio', mime: 'audio/mpeg', name: 'old.mp3', assetId: 'a-old' }],
    },
  });
  await pictureHarness.routes.makeVideo(baseAsset);
  assert.equal(pictureHarness.state.kind, 'video');
  assert.equal(pictureHarness.state.model, 'veo');
  assert.equal(pictureHarness.state.attachments.pictures.length, 1);
  assert.deepEqual(pictureHarness.state.attachments.audios, [], 'clips that do not fit first_last_frame move to kept');
  assert.equal(pictureHarness.state.attachments.keptAudios[0].assetId, 'a-old');
  const picUndo = pictureHarness.calls.toasts.at(-1).options.action;
  assert.equal(picUndo?.label, 'Undo');
  picUndo.run();
  assert.equal(pictureHarness.state.kind, 'image');
  assert.equal(pictureHarness.state.model, 'imagen');
  assert.equal(pictureHarness.state.attachments.pictures[0].base64, 'b2xk');
  assert.equal(pictureHarness.state.attachments.audios[0].assetId, 'a-old');

  // Reuse on a model with smaller room (imagen maxReferences=3) deduplicates and splits overflow into keptPictures.
  const overflowStore = memoryStore();
  await writeStudioAssetReferences(
    'asset-overflow',
    [
      { base64: 'cDE=', mime: 'image/png' },
      { base64: 'cDE=', mime: 'image/png' },
      { base64: 'cDI=', mime: 'image/png' },
      { base64: 'cDM=', mime: 'image/png' },
      { base64: 'cDQ=', mime: 'image/png' },
    ],
    overflowStore
  );
  const overflowHarness = makeHarness({ lanes: [geminiLane], referenceStore: overflowStore });
  await overflowHarness.actions.reusePrompt({ ...baseAsset, id: 'asset-overflow', referenceCount: 4 });
  assert.deepEqual(
    overflowHarness.state.attachments.pictures.map((p) => p.base64),
    ['cDE=', 'cDI=', 'cDM=']
  );
  assert.deepEqual(
    overflowHarness.state.attachments.keptPictures.map((p) => p.base64),
    ['cDQ=']
  );

  const soundHarness = makeHarness({
    lanes: [geminiLane, dreaminaLane],
    initial: {
      kind: 'audio',
      laneId: 'dreamina',
      model: 'speech',
      prompt: 'spoken line',
      refs: [],
      clips: [],
    },
  });
  const soundAsset = { ...baseAsset, id: 'sound-1', kind: 'audio', mime: 'audio/mpeg', prompt: 'raindrops' };
  await soundHarness.routes.makeVideo(soundAsset);
  assert.equal(soundHarness.state.kind, 'video');
  assert.equal(soundHarness.state.laneId, 'dreamina');
  assert.equal(soundHarness.state.model, 'seedance');
  assert.equal(soundHarness.state.attachments.audios[0].assetId, 'sound-1');
  const soundUndo = soundHarness.calls.toasts.at(-1).options.action;
  assert.equal(soundUndo?.label, 'Undo');
  soundUndo.run();
  assert.equal(soundHarness.state.kind, 'audio');
  assert.equal(soundHarness.state.model, 'speech');
  assert.deepEqual(soundHarness.state.attachments.audios, []);
});

test('To video from a sound with no room leaves route unchanged, never drops held sound, and names the real reason', async () => {
  // Case 1: Audio slot already full (maxAudioReferences = 1, 1 kept audio clip held while on audio tab).
  const audioFull = makeHarness({
    lanes: [dreaminaLane],
    initial: {
      kind: 'audio',
      laneId: 'dreamina',
      model: 'speech',
      attachments: makeAttachments({
        keptAudios: [{ kind: 'audio', mime: 'audio/mpeg', name: 'existing.mp3', assetId: 'held-sound' }],
      }),
    },
  });
  await audioFull.routes.makeVideo({ ...baseAsset, id: 'new-sound', kind: 'audio', mime: 'audio/mpeg' });
  assert.equal(audioFull.state.kind, 'audio', 'route kind must stay unchanged');
  assert.equal(audioFull.state.model, 'speech', 'route model must stay unchanged');
  assert.deepEqual(
    audioFull.state.attachments.keptAudios.map((c) => c.assetId),
    ['held-sound'],
    'held sound must never be dropped silently'
  );
  assert.match(audioFull.calls.toasts.at(-1).text, /Seedance 2 already has an audio clip/);
  assert.doesNotMatch(audioFull.calls.toasts.at(-1).text, /Some files skipped/);

  // Case 2: Total reference slots full (maxTotalReferences = 4, 4 pictures already attached, 0 audio clips).
  const totalFull = makeHarness({
    lanes: [dreaminaLane],
    initial: {
      kind: 'image',
      laneId: 'dreamina',
      model: 'seedream',
      refs: [
        { base64: '1', mime: 'image/png', url: 'data:image/png;base64,1' },
        { base64: '2', mime: 'image/png', url: 'data:image/png;base64,2' },
        { base64: '3', mime: 'image/png', url: 'data:image/png;base64,3' },
        { base64: '4', mime: 'image/png', url: 'data:image/png;base64,4' },
      ],
      clips: [],
    },
  });
  await totalFull.routes.makeVideo({ ...baseAsset, id: 'new-sound-2', kind: 'audio', mime: 'audio/mpeg' });
  assert.equal(totalFull.state.kind, 'image', 'route kind stays unchanged when total slots are full');
  assert.equal(totalFull.state.model, 'seedream');
  assert.deepEqual(totalFull.state.attachments.audios, []);
  assert.match(totalFull.calls.toasts.at(-1).text, /reference slots full.*4/);
  assert.doesNotMatch(totalFull.calls.toasts.at(-1).text, /Some files skipped/);
});

test('studioMakeVideoState names signed-out providers instead of hiding To video', () => {
  const signedOutGemini = {
    id: 'gemini',
    label: 'Google Gemini',
    authType: 'api-key',
    authProvider: 'gemini',
    authenticated: false,
    supportedKinds: ['image', 'video', 'audio'],
    kinds: [],
    image: null,
    video: null,
  };
  const signedOutDreamina = {
    id: 'dreamina',
    label: 'Dreamina',
    authType: 'connector',
    authProvider: 'dreamina',
    authenticated: false,
    supportedKinds: ['image', 'video', 'audio'],
    kinds: [],
    image: null,
    video: null,
  };

  const picState = studioMakeVideoState({
    lanes: [signedOutGemini, signedOutDreamina],
    soundVideo: null,
    pictureVideo: null,
    assetKind: 'image',
  });
  assert.equal(picState.enabled, false);
  assert.match(picState.reason, /Google Gemini, Dreamina/);

  const soundState = studioMakeVideoState({
    lanes: [geminiLane, signedOutDreamina],
    soundVideo: null,
    pictureVideo: { lane: 'gemini', model: 'veo', modelLabel: 'Veo 3' },
    assetKind: 'audio',
  });
  assert.equal(soundState.enabled, false);
  assert.match(soundState.reason, /Dreamina/);

  // Video-output-only signed-out providers (e.g. Gemini) are never suggested as audio-to-video sign-in targets.
  const videoOnlySignedOut = studioMakeVideoState({
    lanes: [signedOutGemini],
    soundVideo: null,
    pictureVideo: null,
    assetKind: 'audio',
  });
  assert.equal(videoOnlySignedOut.enabled, false);
  assert.equal(videoOnlySignedOut.reason, 'No connected video model supports audio.');
  assert.doesNotMatch(videoOnlySignedOut.reason, /Google Gemini/);
});

test('Use as reference enforces one rule across unsupported kinds, full slots, empty frame slots, and busy downloads', async () => {
  const noAudioModel = { maxReferences: 2, maxVideoReferences: 0, maxAudioReferences: 0 };
  const unsupported = studioReferenceActionState({
    controls: noAudioModel,
    hasLane: true,
    kind: 'image',
    options: DEFAULT_STUDIO_OPTIONS,
    attachments: makeAttachments(),
    assetKind: 'audio',
  });
  assert.equal(unsupported.enabled, false);
  assert.match(unsupported.reason, /doesn't support reference audio/i);

  const full = studioReferenceActionState({
    controls: noAudioModel,
    hasLane: true,
    kind: 'image',
    options: DEFAULT_STUDIO_OPTIONS,
    attachments: makeAttachments({ pictures: [{ base64: 'a' }, { base64: 'b' }] }),
    assetKind: 'image',
  });
  assert.equal(full.enabled, false);
  assert.match(full.reason, /Reference image slots full/i);

  // Hidden keptPictures and emptied (null) frame slots do not block adding when a visible slot is free.
  const okWithKept = studioReferenceActionState({
    controls: noAudioModel,
    hasLane: true,
    kind: 'image',
    options: DEFAULT_STUDIO_OPTIONS,
    attachments: makeAttachments({
      pictures: [{ base64: 'a' }],
      keptPictures: [{ base64: 'k1' }, { base64: 'k2' }],
    }),
    assetKind: 'image',
  });
  assert.equal(okWithKept.enabled, true);
  assert.equal(okWithKept.reason, '');

  const okWithNullFrame = studioReferenceActionState({
    controls: { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 },
    hasLane: true,
    kind: 'video',
    options: { referenceMode: 'first_last_frame', videoOperation: '' },
    attachments: makeAttachments({ pictures: [null, { base64: 'last' }] }),
    assetKind: 'image',
  });
  assert.equal(okWithNullFrame.enabled, true);
  assert.equal(okWithNullFrame.reason, '');

  // Busy state is tracked per asset: starting B does not clear A, and finishing B keeps A busy until A settles.
  let resolveA;
  let resolveB;
  const downloads = {
    'asset-a': new Promise((resolve) => {
      resolveA = resolve;
    }),
    'asset-b': new Promise((resolve) => {
      resolveB = resolve;
    }),
  };
  const harness = makeHarness({
    lanes: [geminiLane],
    initial: { refs: [], clips: [] },
    readOriginalMedia: (asset) => downloads[asset.id],
  });
  const promiseA = harness.routes.takeAsReference({ ...baseAsset, id: 'asset-a' });
  const promiseB = harness.routes.takeAsReference({ ...baseAsset, id: 'asset-b' });
  assert.equal(harness.state.busyReferenceIds.has('asset-a'), true, 'A stays busy when B starts');
  assert.equal(harness.state.busyReferenceIds.has('asset-b'), true, 'B is busy concurrently');
  resolveB({ bytes: PNG_BYTES.buffer, mime: 'image/png' });
  await promiseB;
  assert.equal(harness.state.busyReferenceIds.has('asset-b'), false, 'B clears once B finishes');
  assert.equal(harness.state.busyReferenceIds.has('asset-a'), true, 'A remains busy while still downloading');
  resolveA({ bytes: PNG_BYTES.buffer, mime: 'image/png' });
  await promiseA;
  assert.equal(harness.state.busyReferenceIds.size, 0, 'all busy ids clear once downloads finish');
  assert.equal(harness.calls.addedFiles.length, 2);
});

test('Already-attached picture or clip disables Use as reference without hiding full-room reason, and duplicate add leaves detail open', async () => {
  const oneSlotModel = { maxReferences: 1, maxVideoReferences: 0, maxAudioReferences: 1 };
  const attachedPicBase64 = Buffer.from(PNG_BYTES).toString('base64');
  const attachments = makeAttachments({
    pictures: [
      {
        base64: attachedPicBase64,
        mime: 'image/png',
        url: `data:image/png;base64,${attachedPicBase64}`,
        assetId: 'pic-attached',
      },
    ],
    audios: [{ kind: 'audio', mime: 'audio/mpeg', name: 'sound', assetId: 'aud-attached' }],
  });

  // Attached picture shows "Already attached."; a different picture on the full 1-slot model still reports "No room left".
  const attachedPicState = studioReferenceActionState({
    controls: oneSlotModel,
    hasLane: true,
    kind: 'image',
    options: DEFAULT_STUDIO_OPTIONS,
    attachments,
    assetKind: 'image',
    assetId: 'pic-attached',
  });
  assert.equal(attachedPicState.enabled, false);
  assert.equal(attachedPicState.reason, 'Already attached.');

  const otherPicState = studioReferenceActionState({
    controls: oneSlotModel,
    hasLane: true,
    kind: 'image',
    options: DEFAULT_STUDIO_OPTIONS,
    attachments,
    assetKind: 'image',
    assetId: 'pic-other',
  });
  assert.equal(otherPicState.enabled, false);
  assert.match(otherPicState.reason, /Reference image slots full/i);

  // Attached audio clip shows "Already attached." on a model that takes audio.
  const attachedClipState = studioReferenceActionState({
    controls: oneSlotModel,
    hasLane: true,
    kind: 'image',
    options: DEFAULT_STUDIO_OPTIONS,
    attachments,
    assetKind: 'audio',
    assetId: 'aud-attached',
  });
  assert.equal(attachedClipState.enabled, false);
  assert.equal(attachedClipState.reason, 'Already attached.');

  // Duplicate addAssetReference keeps the detail viewer open and does not move focus.
  const dupHarness = makeHarness({
    lanes: [geminiLane],
    initial: {
      refs: [{ base64: attachedPicBase64, mime: 'image/png', url: `data:image/png;base64,${attachedPicBase64}` }],
      clips: [],
      selected: { ...baseAsset, id: 'pic-attached' },
    },
  });
  await dupHarness.actions.addAssetReference({ ...baseAsset, id: 'pic-attached' });
  assert.equal(dupHarness.state.selected?.id, 'pic-attached', 'duplicate add does not close detail view');
  assert.equal(dupHarness.calls.focused, 0, 'duplicate add does not move focus');
  assert.deepEqual(dupHarness.state.rememberedPictures, [{ assetId: 'pic-attached', base64: attachedPicBase64 }]);
});

test('Undo snapshots live draft at replacement time (during To video download and delayed Reuse from Regenerate toast)', async () => {
  // 1. Text typed while startVideoFrom downloads the original picture is preserved on Undo.
  let resolveDownload;
  const videoHarness = makeHarness({
    lanes: [geminiLane],
    initial: { kind: 'image', laneId: 'gemini', model: 'imagen', prompt: 'before click', refs: [], clips: [] },
    readOriginalMedia: () =>
      new Promise((resolve) => {
        resolveDownload = resolve;
      }),
  });
  const pending = videoHarness.routes.makeVideo(baseAsset);
  videoHarness.state.prompt = 'typed while original downloaded';
  resolveDownload({ bytes: PNG_BYTES.buffer, mime: 'image/png' });
  await pending;
  videoHarness.calls.toasts.at(-1).options.action.run();
  assert.equal(videoHarness.state.prompt, 'typed while original downloaded');

  // 2. Text typed after Regenerate before clicking Reuse prompt on its toast is preserved on Undo.
  const regenHarness = makeHarness({
    lanes: [geminiLane],
    initial: { kind: 'image', laneId: 'gemini', model: 'imagen', prompt: 'before regenerate', refs: [], clips: [] },
  });
  await regenHarness.actions.regenerate({ ...baseAsset, referenceCount: 1 });
  const reuseAction = regenHarness.calls.toasts.at(-1).options.action;
  regenHarness.state.prompt = 'typed after regenerate';
  await reuseAction.run();
  assert.equal(regenHarness.state.prompt, baseAsset.prompt);
  regenHarness.calls.toasts.at(-1).options.action.run();
  assert.equal(regenHarness.state.prompt, 'typed after regenerate');
});

test('Undo restores every per-kind route overwritten by To video or different-kind Reuse', async () => {
  // 1. Audio To video overwrites routes.video to dreamina/seedance; Undo restores routes.video back to gemini/veo.
  const harness = makeHarness({
    lanes: [geminiLane, dreaminaLane],
    initial: {
      kind: 'image',
      laneId: 'gemini',
      model: 'imagen',
      routes: {
        image: { laneId: 'gemini', model: 'imagen' },
        video: { laneId: 'gemini', model: 'veo' },
      },
      refs: [],
      clips: [],
    },
  });
  await harness.routes.makeVideo({ ...baseAsset, id: 'snd-route', kind: 'audio', mime: 'audio/mpeg' });
  assert.equal(harness.state.kind, 'video');
  assert.deepEqual(harness.state.routes.video, { laneId: 'dreamina', model: 'seedance' });
  harness.calls.toasts.at(-1).options.action.run();
  assert.equal(harness.state.kind, 'image');
  assert.deepEqual(harness.state.routes.video, { laneId: 'gemini', model: 'veo' });
  assert.deepEqual(harness.state.routes.image, { laneId: 'gemini', model: 'imagen' });

  // 2. Different-kind Reuse overwrites routes.image; Undo restores previous routes.image and kind.
  const reuseHarness = makeHarness({
    lanes: [geminiLane, dreaminaLane],
    initial: {
      kind: 'video',
      laneId: 'gemini',
      model: 'veo',
      routes: {
        image: { laneId: 'gemini', model: 'imagen' },
        video: { laneId: 'gemini', model: 'veo' },
      },
      refs: [],
      clips: [],
    },
  });
  await reuseHarness.actions.reusePrompt({ ...baseAsset, id: 'dr-img', lane: 'dreamina', model: 'seedream' });
  assert.equal(reuseHarness.state.kind, 'image');
  assert.deepEqual(reuseHarness.state.routes.image, { laneId: 'dreamina', model: 'seedream' });
  reuseHarness.calls.toasts.at(-1).options.action.run();
  assert.equal(reuseHarness.state.kind, 'video');
  assert.deepEqual(reuseHarness.state.routes.image, { laneId: 'gemini', model: 'imagen' });
});

test('Regenerate of a clip-based work created in this session reuses the completed job request instead of rejecting clipCount', async () => {
  const sessionClip = { kind: 'audio', mime: 'audio/mpeg', name: 'beat.mp3', assetId: 'aud-1', seconds: 5 };
  const completedJob = {
    id: 'job-clip-1',
    status: 'done',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    progress: 1,
    assetId: 'vid-clip-1',
    request: {
      lane: 'dreamina',
      kind: 'video',
      model: 'seedance',
      prompt: 'dance to the beat',
      options: { referenceMode: 'reference' },
      references: [],
      clips: [sessionClip],
    },
  };
  const harness = makeHarness({ lanes: [dreaminaLane], jobs: [completedJob] });
  await harness.actions.regenerate({
    ...baseAsset,
    id: 'vid-clip-1',
    jobId: 'job-clip-1',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    prompt: 'dance to the beat',
    clipCount: 1,
  });
  assert.equal(harness.calls.started.length, 1);
  assert.deepEqual(harness.calls.started[0].clips, [sessionClip]);
});

test('To video from a picture says first frame only when landing in first_last_frame and reference otherwise', async () => {
  const frameHarness = makeHarness({ lanes: [geminiLane], initial: { refs: [], clips: [] } });
  await frameHarness.routes.makeVideo(baseAsset);
  assert.equal(frameHarness.calls.toasts.at(-1).text, 'Switched to video with this first frame.');

  const refOnlyHarness = makeHarness({ lanes: [dreaminaLane], initial: { refs: [], clips: [] } });
  await refOnlyHarness.routes.makeVideo(baseAsset);
  assert.equal(refOnlyHarness.calls.toasts.at(-1).text, 'Switched to video with this reference.');
});

test('Reuse of edit results warns that retouch cannot be restored as an edit and blocks non-restorable edits', async () => {
  const harness = makeHarness({ lanes: [geminiLane] });

  // Upscale / area / cutout / expand / edit:* rework cannot be restored into composer and never touch the draft.
  for (const editAsset of [
    { ...baseAsset, id: 'e-up', edit: { id: 'upscale', assetId: 'src-1', resolution: '2K' } },
    { ...baseAsset, id: 'e-area', edit: { id: 'area', assetId: 'src-1', instruction: 'blue hat' } },
    { ...baseAsset, id: 'e-cut', edit: { id: 'cutout', assetId: 'src-1' } },
    { ...baseAsset, id: 'e-vid', kind: 'video', model: 'edit:upscale', clipCount: 1 },
  ]) {
    await harness.actions.reusePrompt(editAsset);
    assert.equal(harness.state.prompt, 'existing draft prompt', `draft untouched for ${editAsset.id}`);
    assert.match(harness.calls.toasts.at(-1).text, /can't be loaded here/i);
  }

  // Retouch loads original picture + instruction and warns that Generate will make a plain run, with Undo.
  const retouchAsset = {
    ...baseAsset,
    id: 'e-retouch',
    edit: { id: 'retouch', assetId: 'src-1', instruction: 'make the sky golden' },
  };
  await harness.actions.reusePrompt(retouchAsset);
  assert.equal(harness.state.prompt, 'make the sky golden');
  assert.equal(harness.state.attachments.pictures.length, 1);
  assert.deepEqual(harness.state.attachments.videos, []);
  assert.deepEqual(harness.state.attachments.audios, []);
  const retouchToast = harness.calls.toasts.at(-1);
  assert.equal(retouchToast.tone, 'warn');
  assert.match(retouchToast.text, /Loaded the original image and prompt instead.*normal image generation/i);
  assert.equal(retouchToast.options.action?.label, 'Undo');

  // If the source picture of a retouch edit is missing, draft stays untouched and a clear notice is shown.
  const brokenRetouch = makeHarness({
    lanes: [geminiLane],
    readOriginalMedia: async () => {
      throw new Error('gone');
    },
  });
  await brokenRetouch.actions.reusePrompt(retouchAsset);
  assert.equal(brokenRetouch.state.prompt, 'existing draft prompt');
  assert.match(brokenRetouch.calls.toasts.at(-1).text, /original image is missing/i);
});

test('Reuse from a signed-out provider names the model it switched to', async () => {
  const signedOutGrok = {
    id: 'grok-oauth',
    label: 'Grok Imagine',
    authType: 'oauth',
    authProvider: 'grok-oauth',
    authenticated: false,
    supportedKinds: ['image', 'video'],
    kinds: [],
    image: null,
    video: null,
  };
  const route = resolveStudioReuseRoute([signedOutGrok, geminiLane], {
    kind: 'image',
    lane: 'grok-oauth',
    model: 'grok-imagine-image',
  });
  assert.equal(route.available, true);
  assert.equal(route.switched, true);
  assert.equal(route.signedOut, true);
  assert.equal(route.modelLabel, 'Imagen 4');

  const harness = makeHarness({ lanes: [signedOutGrok, geminiLane] });
  await harness.actions.reusePrompt({
    ...baseAsset,
    id: 'grok-work',
    lane: 'grok-oauth',
    model: 'grok-imagine-image',
  });
  assert.equal(harness.state.laneId, 'gemini');
  assert.equal(harness.state.model, 'imagen');
  const toast = harness.calls.toasts.at(-1);
  assert.equal(toast.tone, 'warn');
  assert.match(toast.text, /Grok Imagine is signed out; switched to Imagen 4\./);
  assert.equal(toast.options.action?.label, 'Undo');
});

const galleryProps = (asset, refActionState, overrides = {}) => ({
  assetUrl: () => '',
  balance: null,
  boards: [],
  openBoard: null,
  onMoveToBoard() {},
  onNewBoard() {},
  makeVideoState: () => ({ enabled: true, reason: '' }),
  onMakeVideo() {},
  onCopyPrompt() {},
  onOpenFolder() {},
  onSelectFrom() {},
  checkedIds: new Set(),
  cleanup: null,
  durations: {},
  eagerThumbnailCount: 2,
  failedThumbs: {},
  gridMotionReady: true,
  gridRef: { current: null },
  gridWidth: 700,
  hasAvailableLane: true,
  hoverId: '',
  kind: asset.kind,
  kindCounts: { [asset.kind]: 1 },
  kindsOffered: ['image', 'video', 'audio'],
  layoutSections: [
    {
      id: 'today',
      label: 'Today',
      rows: [[{ asset: asset, width: 320, height: 160 }]],
    },
  ],
  loading: false,
  localTransport: true,
  mediaForeground: true,
  narrowPane: false,
  pendingJobs: [],
  resultsRef: { current: null },
  rowHeight: 160,
  selectedId: '',
  selecting: false,
  sharpOf() {},
  thumbs: {},
  tileSize: 3,
  tileSizes: [2, 3, 4],
  visibleAssets: [asset],
  modelLabel: () => 'Speech',
  referenceActionState: () => refActionState,
  onCancel() {},
  onDelete() {},
  onDismiss() {},
  onHoverEnd() {},
  onHoverStart() {},
  onKindChange() {},
  onOpen() {},
  onRegenerate() {},
  onResultsScroll() {},
  onRetry() {},
  onSave() {},
  onSelectMode() {},
  onThumbnailError() {},
  onThumbnailLoad() {},
  onThumbnailStall() {},
  onTileSizeChange() {},
  onToggleChecked() {},
  onUseAsReference() {},
  ...overrides,
});

test('Gallery tile, context menu, and detail view render consistent reference/video disabled reasons and busy state across all kinds', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const audioAsset = { ...baseAsset, id: 'aud-1', kind: 'audio', mime: 'audio/mpeg', prompt: 'wind chimes' };
  const videoAsset = { ...baseAsset, id: 'vid-1', kind: 'video', mime: 'video/mp4', prompt: 'ocean waves' };
  const disabledReason = 'This model does not take reference audio. Switch to another model.';
  const busyState = { enabled: false, busy: true, reason: 'Loading original…' };

  try {
    // 1. StudioGallery renders Use as reference on audio & video tiles too, and its open context menu updates live.
    await act(async () => {
      root.render(
        React.createElement(StudioGallery, galleryProps(audioAsset, { enabled: false, reason: disabledReason }))
      );
    });
    const tileRefButton = host.querySelector('.studio-tile-actions button[aria-label="Use as reference"]');
    assert.ok(tileRefButton, 'audio tile renders Use as reference button');
    assert.equal(tileRefButton.disabled, true);
    assert.equal(tileRefButton.getAttribute('data-tooltip'), disabledReason);

    // Open tile right-click menu and verify disabled Use as reference item carries the exact same reason.
    await act(async () => {
      host
        .querySelector('.studio-tile-open')
        .dispatchEvent(
          new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 20, clientY: 20 })
        );
    });
    let menuItem = document.querySelector('[role="menuitem"][data-action-id="use-as-reference"]');
    assert.ok(menuItem, 'tile context menu includes Use as reference');
    assert.equal(menuItem.disabled, true);
    assert.equal(menuItem.getAttribute('title'), disabledReason);

    // Re-rendering while the menu is open updates its item from live state (no stale snapshot).
    await act(async () => {
      root.render(React.createElement(StudioGallery, galleryProps(audioAsset, busyState)));
    });
    menuItem = document.querySelector('[role="menuitem"][data-action-id="use-as-reference"]');
    assert.equal(menuItem.textContent.trim(), 'Loading original…');
    assert.equal(menuItem.disabled, true);
    assert.equal(menuItem.getAttribute('title'), 'Loading original…');

    await act(async () => {
      root.render(
        React.createElement(StudioGallery, galleryProps(audioAsset, { enabled: false, reason: 'Already attached.' }))
      );
    });
    menuItem = document.querySelector('[role="menuitem"][data-action-id="use-as-reference"]');
    assert.equal(menuItem.textContent.trim(), 'Use as reference');
    assert.equal(menuItem.disabled, true);
    assert.equal(menuItem.getAttribute('title'), 'Already attached.');

    // 2. StudioDetailViewer always shows As reference (even for video) and To video (disabled with provider reason for audio) plus busy state.
    const toVideoReason = 'Sign in to Dreamina to turn this audio into a video.';
    await act(async () => {
      root.render(
        React.createElement(StudioDetailViewer, {
          asset: audioAsset,
          assets: [audioAsset, videoAsset],
          assetUrl: () => '',
          referenceAction: busyState,
          makeVideo: { enabled: false, reason: toVideoReason },
          copied: false,
          edits: null,
          imageEdits: null,
          filmThumb: () => '',
          localTransport: true,
          mediaForeground: true,
          mediaKept: true,
          modelLabel: 'Speech',
          previewUrl: '',
          promptOpen: false,
          providerLabel: 'Dreamina',
          thumbUrl: '',
          voiceLabel: '',
          onClose() {},
          onCopyPrompt() {},
          onEdit() {},
          onEditImage() {},
          onPaint() {},
          onPickEditEngine() {},
          onMakeVideo() {},
          onOpenAsset() {},
          onOpenFolder() {},
          onRegenerate() {},
          onRemove() {},
          onReusePrompt() {},
          onSave() {},
          onSelectAsset() {},
          onTogglePrompt() {},
          onUrlBroken() {},
          onUseAsReference() {},
        })
      );
    });
    const buttons = [...host.querySelectorAll('.studio-detail-actions button')];
    const detailRef = buttons.find((button) => button.textContent.includes('As reference'));
    const detailVideo = buttons.find((button) => button.textContent.includes('To video'));
    assert.ok(detailRef, 'detail view shows As reference for audio');
    assert.equal(detailRef.disabled, true);
    assert.equal(detailRef.getAttribute('aria-busy'), 'true');
    assert.equal(detailRef.getAttribute('data-tooltip'), 'Loading original…');
    assert.ok(detailRef.querySelector('.studio-spinner'), 'busy state shows spinner');

    assert.ok(detailVideo, 'detail view shows disabled To video instead of hiding it');
    assert.equal(detailVideo.disabled, true);
    assert.equal(detailVideo.getAttribute('data-tooltip'), toVideoReason);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Reuse prompt of a clip-based work made in this session brings its clips back', async () => {
  const sessionClip = { kind: 'audio', mime: 'audio/mpeg', name: 'beat.mp3', assetId: 'aud-1', seconds: 5 };
  const completedJob = {
    id: 'job-clip-2',
    status: 'done',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    progress: 1,
    assetId: 'vid-clip-2',
    request: {
      lane: 'dreamina',
      kind: 'video',
      model: 'seedance',
      prompt: 'dance to the beat',
      options: { referenceMode: 'reference' },
      references: [],
      clips: [sessionClip],
    },
  };
  const harness = makeHarness({ lanes: [dreaminaLane], jobs: [completedJob] });
  await harness.actions.reusePrompt({
    ...baseAsset,
    id: 'vid-clip-2',
    jobId: 'job-clip-2',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    prompt: 'dance to the beat',
    clipCount: 1,
  });
  assert.deepEqual(
    harness.state.attachments.audios.map((clip) => clip.assetId),
    ['aud-1']
  );
  assert.doesNotMatch(harness.calls.toasts.at(-1).text, /not saved on this device/i);
});

test('Undo after a replaced draft puts frame pictures back in their places', async () => {
  const last = { base64: 'bGFzdA==', mime: 'image/png', url: 'data:image/png;base64,bGFzdA==' };
  // In Image, a picture that is the Last frame of the video draft (its First frame emptied).
  const harness = makeHarness({
    lanes: [geminiLane],
    initial: {
      kind: 'image',
      routes: { image: { laneId: 'gemini', model: 'imagen' }, video: { laneId: 'gemini', model: 'veo' } },
      attachments: {
        ...makeAttachments({ pictures: [last] }),
        frameLayout: { first: null, keyframes: [], last: 'bGFzdA==' },
      },
    },
  });
  await harness.actions.reusePrompt({ ...baseAsset, id: 'img-reuse' });
  harness.calls.toasts.at(-1).options.action.run();
  const framesCtx = studioSlotContext(modelControls(geminiLane.video, 'veo'), 'video', DEFAULT_STUDIO_OPTIONS);
  assert.deepEqual(
    studioFitAttachments(harness.state.attachments, framesCtx).pictures.map((entry) => entry?.base64 ?? null),
    [null, 'bGFzdA==']
  );
});

test('a gallery picture attached before a restart still counts as attached, and a kept one can come back', async () => {
  const base64 = Buffer.from(PNG_BYTES).toString('base64');
  const harness = makeHarness({
    lanes: [geminiLane],
    initial: { refs: [{ base64, mime: 'image/png', url: `data:image/png;base64,${base64}` }], clips: [] },
  });
  await harness.actions.addAssetReference({ ...baseAsset, id: 'pic-1' });
  const store = memoryStore();
  await writeStudioDraftReferences(studioAllAttachments(harness.state.attachments).references, store);
  const restored = await readStudioDraftReferenceState(store);
  const reopened = makeAttachments({ pictures: restored.references.map(studioReferenceChip) });
  const actionState = (attachments) =>
    studioReferenceActionState({
      controls: { maxReferences: 3 },
      hasLane: true,
      kind: 'image',
      options: DEFAULT_STUDIO_OPTIONS,
      attachments,
      assetKind: 'image',
      assetId: 'pic-1',
    });
  assert.equal(actionState(reopened).reason, 'Already attached.');
  assert.equal(
    actionState(makeAttachments({ keptPictures: reopened.pictures })).enabled,
    true,
    'a kept picture is not shown, so adding it again brings it back'
  );
});

test('a board without this kind says so and keeps its guidance, and a tile menu reaches the folder and shows the picture on a phone', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const picture = { ...baseAsset, id: 'img-1', kind: 'image', prompt: 'a lighthouse' };
  const enabled = { enabled: true, reason: '' };
  const empty = { layoutSections: [], visibleAssets: [], kindCounts: { image: 0 } };
  const opened = [];
  try {
    // A board that holds only videos, seen on its Images tab with no image provider signed in.
    await act(async () => {
      root.render(
        React.createElement(
          StudioGallery,
          galleryProps(picture, enabled, {
            ...empty,
            openBoard: { id: 'b', name: 'Trips', createdAt: 1, count: 2 },
            hasAvailableLane: false,
          })
        )
      );
    });
    const blank = host.querySelector('.studio-blank--board');
    assert.equal(blank.querySelector('strong').textContent, 'No images in “Trips” yet');
    assert.match(blank.textContent, /selection mode/, 'how to fill the board stays');
    assert.ok(blank.querySelector('.studio-blank-links'), 'and the missing provider is named under it');

    await act(async () => {
      root.render(
        React.createElement(
          StudioGallery,
          galleryProps(picture, enabled, { openBoard: { id: 'b', name: 'Trips', createdAt: 1, count: 0 }, ...empty })
        )
      );
    });
    assert.equal(host.querySelector('.studio-blank--board strong').textContent, '“Trips” is empty');

    // On a phone the tile's ⋯ opens a sheet headed by the work's picture, and its menu reaches the folder.
    document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
    await act(async () => {
      root.render(
        React.createElement(
          StudioGallery,
          galleryProps(picture, enabled, {
            thumbs: { 'img-1': 'data:image/png;base64,dGh1bWI=' },
            onOpenFolder: (asset) => opened.push(asset.id),
          })
        )
      );
    });
    await act(async () => host.querySelector('.studio-tile-more').click());
    const sheet = document.querySelector('.dock-scm-context-menu[data-phone-sheet]');
    assert.equal(sheet.querySelector('.mx-sheet-head img').getAttribute('src'), 'data:image/png;base64,dGh1bWI=');
    await act(async () => sheet.querySelector('[data-action-id="open-folder"]').click());
    assert.deepEqual(opened, ['img-1']);
  } finally {
    document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
    await act(async () => root.unmount());
    host.remove();
  }
});

function renderHook(useValue) {
  const host = document.createElement('div');
  const root = createRoot(host);
  const probe = { value: undefined };
  function Probe(props) {
    probe.value = useValue(props);
    return null;
  }
  return {
    probe,
    render: (props = {}) => act(async () => root.render(React.createElement(Probe, props))),
    unmount: () => act(async () => root.unmount()),
  };
}

test('a run keeps only the clips Regenerate cannot read back, on its results in the host every pane reads, while they remain', async () => {
  const picture = 'QUJD'.repeat(4096);
  const request = (clips) => ({
    lane: 'dreamina',
    kind: 'video',
    model: 'seedance',
    prompt: 'dance to the beat',
    options: {},
    references: [{ base64: picture, mime: 'image/png', url: `data:image/png;base64,${picture}` }],
    clips,
  });
  const api = { sections: {} };
  const host = mediaJobHostFor(api);
  // The Studio pane is open throughout, as its job list registers it.
  const pane = {};
  openHostPane(host, pane, undefined, () => []);
  const store = memoryStore();
  const hook = renderHook(({ jobs }) => useStudioCompletedJobRequests(jobs, api));
  const otherPane = renderHook(() => useStudioCompletedJobRequests([], api));
  const job = (id, clips) => ({
    id,
    status: 'running',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    progress: 0,
    request: request(clips),
  });

  const dismissed = job('job-dismissed', []);
  await hook.render({ jobs: [dismissed] });
  assert.equal(hook.probe.value({ id: '', jobId: 'job-dismissed' }), dismissed.request, 'a listed run answers whole');
  await hook.render({ jobs: [] });
  assert.equal(hook.probe.value({ id: '', jobId: 'job-dismissed' }), null, 'a run gone without results keeps nothing');

  const clip = { kind: 'audio', mime: 'audio/mpeg', name: 'beat.mp3', base64: 'YXVkaW8=' };
  const landed = job('job-landed', [clip]);
  await hook.render({ jobs: [landed] });
  // Its first result shows and the tile leaves.
  await cacheHostJobOutputs(host, 'job-landed', ['vid-landed'], landed.request, store, false);
  await hook.render({ jobs: [] });
  await otherPane.render();
  const kept = hook.probe.value({ id: 'vid-landed', jobId: 'job-landed' });
  assert.deepEqual(kept?.clips, [clip], 'Regenerate still has the clips');
  assert.deepEqual(kept?.references, [], 'the pictures are read back from the reference store, not held');
  assert.deepEqual(otherPane.probe.value({ id: 'vid-landed', jobId: 'job-landed' })?.clips, [clip], 'in any pane');

  await removeHostResults(host, ['vid-landed'], store);
  assert.equal(hook.probe.value({ id: 'vid-landed', jobId: 'job-landed' }), null, 'a deleted result takes the clips');
  assert.equal(host.runInputs.has('job-landed'), false);
  await hook.unmount();
  await otherPane.unmount();
  releaseHostPane(host, pane);
});

test('results named after their run left get its clips, and the last deletion lets them go', async () => {
  const clip = { kind: 'audio', mime: 'audio/mpeg', name: 'beat.mp3', base64: 'YXVkaW8=' };
  const request = {
    lane: 'dreamina',
    kind: 'video',
    model: 'seedance',
    prompt: 'p',
    options: {},
    references: [],
    clips: [clip],
  };
  const api = { sections: {} };
  const host = mediaJobHostFor(api);
  const pane = {};
  openHostPane(host, pane, undefined, () => []);
  const store = memoryStore();
  const hook = renderHook(() => useStudioCompletedJobRequests([], api));
  await hook.render();
  await cacheHostJobOutputs(host, 'job-pair', ['pair-1'], request, store, false);
  // The run's whole list is known after it left, with no request at hand.
  await cacheHostJobOutputs(host, 'job-pair', ['pair-1', 'pair-2'], undefined, store, true);
  await removeHostResults(host, ['pair-1'], store);
  assert.deepEqual(
    hook.probe.value({ id: 'pair-2', jobId: 'job-pair' })?.clips,
    [clip],
    'the second result keeps the clips'
  );
  await removeHostResults(host, ['pair-2'], store);
  assert.equal(hook.probe.value({ id: '', jobId: 'job-pair' }), null, 'the last deletion lets them go');
  assert.equal(host.runInputs.size, 0);
  assert.equal(host.inputsByResult.size, 0);
  await hook.unmount();
  releaseHostPane(host, pane);
});

test('a digest match is only a candidate, so two different pictures are never taken as the same', async () => {
  const shown = 'U0hPV04='.repeat(1024);
  const other = 'T1RIRVI='.repeat(1024);
  const picture = (base64) => ({ base64, mime: 'image/png', url: `data:image/png;base64,${base64}` });
  const actionState = (attachments, assetId, extra = {}) =>
    studioReferenceActionState({
      controls: { maxReferences: 3 },
      hasLane: true,
      kind: 'image',
      options: DEFAULT_STUDIO_OPTIONS,
      attachments,
      assetKind: 'image',
      assetId,
      ...extra,
    });
  assert.equal(
    actionState(makeAttachments({ pictures: [picture(shown)] }), 'pic-other', {
      knownPictureDigest: studioPictureDigest(shown),
    }).enabled,
    true,
    'a digest whose bytes were never compared refuses nothing'
  );

  // Every digest collides: only the bytes read back from the store can tell the pictures apart.
  const originals = new Map([
    ['pic-other', other],
    ['pic-same', shown],
  ]);
  const reads = [];
  const hook = renderHook(() => {
    const [attachments, setAttachments] = React.useState(() => makeAttachments({ pictures: [picture(shown)] }));
    const index = useStudioAssetPictureIndex({
      attachments,
      setAttachments,
      readPicture: async (asset) => {
        reads.push(asset.id);
        return originals.get(asset.id);
      },
      digestOf: () => 'collide',
    });
    return { attachments, ...index };
  });
  const settle = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  await hook.render();
  await act(async () => hook.probe.value.rememberPicture({ ...baseAsset, id: 'pic-other' }, other));
  await settle();
  assert.deepEqual(reads, ['pic-other'], 'the colliding work is read back to compare');
  assert.equal(
    actionState(hook.probe.value.attachments, 'pic-other').enabled,
    true,
    'a different picture is not attached'
  );

  await act(async () => hook.probe.value.rememberPicture({ ...baseAsset, id: 'pic-same' }, shown));
  await settle();
  assert.equal(actionState(hook.probe.value.attachments, 'pic-same').reason, 'Already attached.', 'the same bytes are');
  await hook.unmount();
});

test('two works of the same bytes settle on one shown picture: neither is read again and again nor takes it from the other', async () => {
  const bytes = 'U0FNRQ=='.repeat(1024);
  const reads = [];
  // Each read waits for the test, so every round of reading back is counted, never run away with.
  const waiting = [];
  let renders = 0;
  const hook = renderHook(() => {
    renders += 1;
    const [attachments, setAttachments] = React.useState(() =>
      makeAttachments({ pictures: [{ base64: bytes, mime: 'image/png', url: '', assetId: 'twin-a' }] })
    );
    const index = useStudioAssetPictureIndex({
      attachments,
      setAttachments,
      readPicture: (asset) => {
        reads.push(asset.id);
        return new Promise((resolve) => waiting.push(() => resolve(bytes)));
      },
    });
    return { attachments, ...index };
  });
  const answerReads = () =>
    act(async () => {
      for (const answer of waiting.splice(0)) answer();
    });
  await hook.render();
  await act(async () => {
    hook.probe.value.rememberPicture({ ...baseAsset, id: 'twin-a' }, bytes);
    hook.probe.value.rememberPicture({ ...baseAsset, id: 'twin-b' }, bytes);
  });
  for (let round = 0; round < 4; round += 1) await answerReads();
  assert.deepEqual(reads, ['twin-b'], 'the copy is read back once to compare');
  assert.equal(hook.probe.value.attachments.pictures[0].assetId, 'twin-a', 'the picture keeps standing for its work');
  const settledRenders = renders;
  await answerReads();
  assert.equal(renders, settledRenders, 'nothing renders again');
  for (const assetId of ['twin-a', 'twin-b']) {
    const state = studioReferenceActionState({
      controls: { maxReferences: 3 },
      hasLane: true,
      kind: 'image',
      options: DEFAULT_STUDIO_OPTIONS,
      attachments: hook.probe.value.attachments,
      assetKind: 'image',
      assetId,
      shownCopy: hook.probe.value.shownPictureIds.has(assetId),
    });
    assert.equal(state.reason, 'Already attached.', `${assetId} shows attached`);
  }

  // A deleted work leaves the index with its copy record.
  await act(async () => removeStudioAssetReferences('twin-b', memoryStore()));
  assert.equal(hook.probe.value.shownPictureIds.has('twin-b'), false);
  await hook.unmount();
});

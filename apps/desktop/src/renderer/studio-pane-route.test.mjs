import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  actEnvironment: false,
});
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { createRoot } = await import('react-dom/client');
const { useStudioRouteSync } = await import('./studio-pane-route.ts');
const { studioRouteRows } = await import('./studio-pane-support.tsx');
const { requestOptions } = await import('./studio-request-options.ts');
const { DEFAULT_STUDIO_OPTIONS, modelControls } = await import('./studio-support.ts');

test('options snap onto a gateway model whose quality tiers have no "auto"', async () => {
  const model = { id: 'openai/gpt-image-2.5/flare/text-to-image', label: 'GPT Image 2.5 Flare' };
  const spec = {
    defaultModel: model.id,
    controls: {},
    models: [{ ...model, controls: { resolution: ['1k', '2k'], quality: ['low', 'high'], maxReferences: 8 } }],
  };
  const lane = { id: 'nano-gpt', label: 'NanoGPT', authType: 'api-key', authProvider: 'nano-gpt', authenticated: true };
  let options = { ...DEFAULT_STUDIO_OPTIONS };
  function Probe() {
    const [state, setOptions] = React.useState(DEFAULT_STUDIO_OPTIONS);
    options = state;
    useStudioRouteSync({
      active: false,
      activeModel: model.id,
      api: undefined,
      kind: 'image',
      lane: { ...lane, kinds: ['image'], image: spec, video: null },
      laneId: lane.id,
      model: model.id,
      setOptions,
      spec,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Probe)));
    assert.equal(options.quality, 'low', 'an "auto" quality the model does not list never reaches the request');
    assert.equal(options.resolution, '1k');
    assert.equal(options.aspectRatio, 'auto', 'no aspect control, so the value is left alone');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('speech that reads only in a listed voice starts in its first voice instead of Auto', async () => {
  const model = { id: 'legacy_tts', label: 'Seed TTS' };
  const voices = [
    { id: '7102354325850034689', label: 'Adorable Girl' },
    { id: '7130515992936976897', label: 'Jessie' },
  ];
  const spec = { defaultModel: model.id, controls: {}, models: [{ ...model, controls: { voices, voiceRequired: true } }] };
  const lane = { id: 'dreamina', label: 'Dreamina', authType: 'connector', authProvider: 'dreamina', authenticated: true };
  let options = { ...DEFAULT_STUDIO_OPTIONS };
  function Probe() {
    const [state, setOptions] = React.useState(DEFAULT_STUDIO_OPTIONS);
    options = state;
    useStudioRouteSync({
      active: false,
      activeModel: model.id,
      api: undefined,
      kind: 'audio',
      lane: { ...lane, kinds: ['audio'], image: null, video: null, audio: spec },
      laneId: lane.id,
      model: model.id,
      setOptions,
      spec,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Probe)));
    assert.equal(options.voice, voices[0].id, 'a run of this model is never sent without a voice');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a failed or unavailable catalog does not overwrite the remembered lane or model', async () => {
  const fallbackSpec = {
    defaultModel: 'imagen-3',
    controls: {},
    models: [{ id: 'imagen-3', label: 'Imagen 3', controls: {} }],
  };
  const fallbackLane = {
    id: 'gemini',
    label: 'Gemini',
    authType: 'api-key',
    authProvider: 'gemini',
    authenticated: true,
    kinds: ['image'],
    image: fallbackSpec,
    video: null,
  };
  const defaults = [];
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setMediaDefault') defaults.push(args[0]);
      return { value: null, snapshot: null };
    },
  };
  function Probe() {
    const [, setOptions] = React.useState(DEFAULT_STUDIO_OPTIONS);
    useStudioRouteSync({
      active: true,
      activeModel: 'imagen-3',
      api,
      kind: 'image',
      lane: fallbackLane,
      laneId: 'nano-gpt',
      lanePending: false,
      model: 'flux-pro',
      setOptions,
      spec: fallbackSpec,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Probe)));
    assert.deepEqual(defaults, [], 'fallback display must not overwrite the runtime default');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('duration chip and synced options match the length sent for discrete and ranged video models', async () => {
  const veo = { id: 'veo-3.1', label: 'Veo 3.1', controls: { durations: [4, 6, 8] } };
  const grok = { id: 'grok-video', label: 'Grok Video', controls: { durationRange: [3, 10] } };
  const spec = { defaultModel: veo.id, controls: {}, models: [veo, grok] };
  const lane = {
    id: 'gemini',
    label: 'Gemini',
    authType: 'api-key',
    authProvider: 'google',
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: spec,
  };

  // Even before the sync effect runs, the duration chip reports the exact length requestOptions sends.
  const veoControls = modelControls(spec, veo.id);
  const initialRow = studioRouteRows({
    controls: veoControls,
    disabled: false,
    kind: 'video',
    way: '',
    options: DEFAULT_STUDIO_OPTIONS,
    setOptions() {},
  }).routeRows.find((row) => row.id === 'duration');
  assert.equal(initialRow?.value, '4s', 'Veo chip shows 4s instead of the unsnapped 5s default');
  assert.equal(requestOptions(veoControls, 'video', DEFAULT_STUDIO_OPTIONS).duration, 4);

  let currentOptions = { ...DEFAULT_STUDIO_OPTIONS };
  let setExternalOptions;
  let setExternalModel;
  function Probe() {
    const [activeModel, setModel] = React.useState(veo.id);
    const [state, setOptions] = React.useState(DEFAULT_STUDIO_OPTIONS);
    currentOptions = state;
    setExternalOptions = setOptions;
    setExternalModel = setModel;
    useStudioRouteSync({
      active: false,
      activeModel,
      api: undefined,
      kind: 'video',
      lane,
      laneId: lane.id,
      model: activeModel,
      setOptions,
      spec,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Probe)));
    assert.equal(currentOptions.duration, 4, 'default 5s snaps to Veo’s first allowed duration');

    // A valid Veo pick stays untouched.
    await act(async () => setExternalOptions((prev) => ({ ...prev, duration: 8 })));
    assert.equal(currentOptions.duration, 8);

    // Switching to a ranged model clamps an out-of-range duration; switching back to Veo snaps again.
    await act(async () => setExternalOptions((prev) => ({ ...prev, duration: 15 })));
    await act(async () => setExternalModel(grok.id));
    assert.equal(currentOptions.duration, 10, 'out-of-range duration clamps to the ranged model ceiling');
    await act(async () => setExternalModel(veo.id));
    assert.equal(currentOptions.duration, 4, '10s from another model snaps onto Veo’s allowed durations');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('stand-in lane while lanePending is true does not overwrite the user’s saved duration', async () => {
  const veoSpec = {
    defaultModel: 'veo-3.1',
    controls: {},
    models: [{ id: 'veo-3.1', label: 'Veo 3.1', controls: { durations: [4, 6, 8] } }],
  };
  const veoLane = {
    id: 'gemini',
    label: 'Gemini',
    authType: 'api-key',
    authProvider: 'google',
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: veoSpec,
  };
  const grokSpec = {
    defaultModel: 'grok-video',
    controls: {},
    models: [{ id: 'grok-video', label: 'Grok Video', controls: { durationRange: [3, 15] } }],
  };
  const grokLane = {
    id: 'grok',
    label: 'Grok',
    authType: 'api-key',
    authProvider: 'xai',
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: grokSpec,
  };

  let currentOptions = { ...DEFAULT_STUDIO_OPTIONS, duration: 12 };
  function Probe({ lane, activeModel, spec, lanePending }) {
    const [state, setOptions] = React.useState(() => ({ ...DEFAULT_STUDIO_OPTIONS, duration: 12 }));
    currentOptions = state;
    useStudioRouteSync({
      active: true,
      activeModel,
      api: undefined,
      kind: 'video',
      lane,
      laneId: 'grok',
      lanePending,
      model: 'grok-video',
      setOptions,
      spec,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    // Remembered Grok lane is still loading; Veo stands in temporarily.
    await act(async () =>
      root.render(
        React.createElement(Probe, { lane: veoLane, activeModel: 'veo-3.1', spec: veoSpec, lanePending: true })
      )
    );
    assert.equal(currentOptions.duration, 12, 'stand-in Veo must not overwrite saved 12s while Grok is pending');

    // Remembered Grok lane arrives with 3-15s range: saved 12s stays intact.
    await act(async () =>
      root.render(
        React.createElement(Probe, { lane: grokLane, activeModel: 'grok-video', spec: grokSpec, lanePending: false })
      )
    );
    assert.equal(currentOptions.duration, 12, 'saved 12s survives once the remembered lane loads');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a stand-in for a remembered route that failed to load leaves the user’s values alone, and requests carry only listed values', async () => {
  const listed = { aspectRatio: ['1:1', '16:9'], resolution: ['1k', '2k'], quality: ['standard'] };
  const sent = requestOptions(listed, 'image', {
    ...DEFAULT_STUDIO_OPTIONS,
    aspectRatio: '21:9',
    resolution: '4k',
    quality: 'high',
  });
  assert.deepEqual([sent.aspectRatio, sent.resolution, sent.quality], ['1:1', '1k', 'standard']);

  const video = (id, controls) => ({
    id,
    label: id,
    authType: 'api-key',
    authProvider: id,
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: { defaultModel: id, controls: {}, models: [{ id, label: id, controls }] },
  });
  const veo = video('veo-3.1', { durations: [4, 6, 8] });
  const grok = video('grok-video', { durationRange: [3, 15] });
  let currentOptions;
  function Probe({ lane }) {
    const [state, setOptions] = React.useState(() => ({ ...DEFAULT_STUDIO_OPTIONS, duration: 12 }));
    currentOptions = state;
    useStudioRouteSync({
      active: true,
      activeModel: lane.id,
      api: undefined,
      kind: 'video',
      lane,
      laneId: grok.id,
      lanePending: false,
      model: grok.id,
      setOptions,
      spec: lane.video,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Probe, { lane: veo })));
    assert.equal(currentOptions.duration, 12, 'Veo standing in for a failed Grok catalog keeps the saved 12s');
    assert.equal(requestOptions(modelControls(veo.video, veo.id), 'video', currentOptions).duration, 4);
    await act(async () => root.render(React.createElement(Probe, { lane: grok })));
    assert.equal(currentOptions.duration, 12, 'the saved 12s is there when Grok comes back');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('reloading lanes on the Extend way does not clamp the shared duration used by New video', async () => {
  const makeSpec = () => ({
    defaultModel: 'seedance-2',
    controls: {},
    models: [
      {
        id: 'seedance-2',
        label: 'Seedance 2',
        controls: {
          referenceModes: ['first_last_frame'],
          durationRange: [4, 15],
          extendRange: [4, 7],
          videoOperations: ['extend'],
        },
      },
    ],
  });
  const makeLane = (spec) => ({
    id: 'dreamina',
    label: 'Dreamina',
    authType: 'connector',
    authProvider: 'dreamina',
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: spec,
  });

  let currentOptions = { ...DEFAULT_STUDIO_OPTIONS, duration: 10, videoOperation: 'extend' };
  let setExternalOptions;
  function Probe({ spec }) {
    const [state, setOptions] = React.useState(() => ({
      ...DEFAULT_STUDIO_OPTIONS,
      duration: 10,
      videoOperation: 'extend',
    }));
    currentOptions = state;
    setExternalOptions = setOptions;
    useStudioRouteSync({
      active: true,
      activeModel: 'seedance-2',
      api: undefined,
      kind: 'video',
      lane: makeLane(spec),
      laneId: 'dreamina',
      lanePending: false,
      model: 'seedance-2',
      setOptions,
      spec,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    const initialSpec = makeSpec();
    await act(async () => root.render(React.createElement(Probe, { spec: initialSpec })));
    // Simulate a lane catalog reload producing a fresh spec reference while Extend is active.
    const reloadedSpec = makeSpec();
    await act(async () => root.render(React.createElement(Probe, { spec: reloadedSpec })));
    assert.equal(currentOptions.duration, 10, 'Extend reload must not overwrite New video’s shared 10s duration');

    const controls = modelControls(reloadedSpec, 'seedance-2');
    assert.equal(requestOptions(controls, 'video', currentOptions).duration, 7, 'Extend request still clamps to 7s');
    const extendSlider = studioRouteRows({
      controls,
      disabled: false,
      kind: 'video',
      way: 'extend',
      options: currentOptions,
      setOptions() {},
    }).durationSlider;
    assert.equal(extendSlider?.value, 7, 'Extend slider still displays the clamped 7s ceiling');

    // Switching back to New video restores the unclamped 10s duration.
    await act(async () => setExternalOptions((prev) => ({ ...prev, videoOperation: '' })));
    assert.equal(currentOptions.duration, 10);
    assert.equal(requestOptions(controls, 'video', currentOptions).duration, 10);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('durationsByResolution narrows Veo 1080p duration chip and requestOptions to 8s without overwriting stored duration', () => {
  const veo = {
    aspectRatio: ['16:9', '9:16'],
    resolution: ['720p', '1080p'],
    durations: [4, 6, 8],
    durationsByResolution: { '1080p': [8] },
    maxReferences: 1,
    referenceModes: ['first_last_frame'],
    maxFrames: 1,
  };
  const at1080p = { ...DEFAULT_STUDIO_OPTIONS, resolution: '1080p', duration: 6 };
  let writes = 0;
  const rows1080 = studioRouteRows({
    controls: veo,
    disabled: false,
    kind: 'video',
    way: 'first_last_frame',
    options: at1080p,
    setOptions: () => (writes += 1),
  });
  const chip1080 = rows1080.routeRows.find((row) => row.id === 'duration');
  assert.deepEqual(
    chip1080?.options.map((entry) => entry.value),
    ['8s']
  );
  assert.equal(chip1080?.value, '8s');
  assert.equal(rows1080.durationSlider, null);
  assert.equal(requestOptions(veo, 'video', at1080p).duration, 8);
  assert.equal(writes, 0);
  assert.equal(at1080p.duration, 6, 'remembered 6s stays intact when 1080p forces 8s');

  const at720p = { ...at1080p, resolution: '720p' };
  const chip720 = studioRouteRows({
    controls: veo,
    disabled: false,
    kind: 'video',
    way: 'first_last_frame',
    options: at720p,
    setOptions() {},
  }).routeRows.find((row) => row.id === 'duration');
  assert.deepEqual(
    chip720?.options.map((entry) => entry.value),
    ['4s', '6s', '8s']
  );
  assert.equal(chip720?.value, '6s');
  assert.equal(requestOptions(veo, 'video', at720p).duration, 6);

  // An unlisted remembered resolution falls back to 720p, so 720p durations apply to both chip and request.
  const at4k = { ...at1080p, resolution: '4k' };
  assert.equal(requestOptions(veo, 'video', at4k).resolution, '720p');
  assert.equal(requestOptions(veo, 'video', at4k).duration, 6);
});

test('referenceLimits narrows Grok duration slider, resolution chip and requestOptions without overwriting stored options', () => {
  const grok1 = {
    resolution: ['480p', '720p'],
    durationRange: [1, 15],
    maxFrames: 1,
    referenceModes: ['first_last_frame', 'references'],
    referenceLimits: { durationRange: [1, 10] },
  };
  const grok1Refs = { ...DEFAULT_STUDIO_OPTIONS, referenceMode: 'references', duration: 15 };
  let writes = 0;
  for (const referenceCount of [1, undefined]) {
    const slider = studioRouteRows({
      controls: grok1,
      disabled: false,
      kind: 'video',
      way: 'references',
      options: grok1Refs,
      setOptions: () => (writes += 1),
      referenceCount,
    }).durationSlider;
    assert.deepEqual([slider?.min, slider?.max, slider?.value], [1, 10, 10]);
    assert.equal(requestOptions(grok1, 'video', grok1Refs, referenceCount).duration, 10);
  }
  assert.equal(writes, 0);
  assert.equal(grok1Refs.duration, 15, 'stored 15s is preserved for unrestricted modes');
  const grok1Frame = { ...grok1Refs, referenceMode: 'first_last_frame' };
  const frameSlider = studioRouteRows({
    controls: grok1,
    disabled: false,
    kind: 'video',
    way: 'first_last_frame',
    options: grok1Frame,
    setOptions() {},
    referenceCount: 1,
  }).durationSlider;
  assert.deepEqual([frameSlider?.min, frameSlider?.max, frameSlider?.value], [1, 15, 15]);
  assert.equal(requestOptions(grok1, 'video', grok1Frame, 1).duration, 15);

  const grok15 = {
    resolution: ['480p', '720p', '1080p'],
    durationRange: [1, 15],
    maxFrames: 6,
    maxReferences: 14,
    referenceModes: ['first_last_frame', 'references'],
    referenceLimits: { resolution: ['480p', '720p'] },
    voices: [{ id: 'ava', label: 'Ava' }],
    maxVoices: 3,
  };
  const cases = [
    { label: 'two pinned frames', options: { ...DEFAULT_STUDIO_OPTIONS, resolution: '1080p', referenceMode: 'first_last_frame' }, way: 'first_last_frame', referenceCount: 2 },
    { label: 'reference images', options: { ...DEFAULT_STUDIO_OPTIONS, resolution: '1080p', referenceMode: 'references' }, way: 'references', referenceCount: 1 },
    { label: 'chosen voice without images', options: { ...DEFAULT_STUDIO_OPTIONS, resolution: '1080p', referenceMode: 'first_last_frame', voice: 'ava' }, way: 'first_last_frame', referenceCount: 0 },
  ];
  for (const entry of cases) {
    const resRow = studioRouteRows({
      controls: grok15,
      disabled: false,
      kind: 'video',
      way: entry.way,
      options: entry.options,
      setOptions: () => (writes += 1),
      referenceCount: entry.referenceCount,
    }).routeRows.find((row) => row.id === 'resolution');
    assert.deepEqual(
      resRow?.options.map((opt) => opt.value),
      ['480p', '720p'],
      `Grok 1.5 ${entry.label} hides 1080p`
    );
    assert.equal(resRow?.value, '480p');
    assert.equal(requestOptions(grok15, 'video', entry.options, entry.referenceCount).resolution, '480p');
    assert.equal(entry.options.resolution, '1080p', 'stored 1080p is not overwritten');
  }
  assert.equal(writes, 0);

  // Single start frame with no voice keeps 1080p available and restores remembered 1080p.
  const singleFrame = { ...DEFAULT_STUDIO_OPTIONS, resolution: '1080p', referenceMode: 'first_last_frame' };
  const fullResRow = studioRouteRows({
    controls: grok15,
    disabled: false,
    kind: 'video',
    way: 'first_last_frame',
    options: singleFrame,
    setOptions() {},
    referenceCount: 1,
  }).routeRows.find((row) => row.id === 'resolution');
  assert.deepEqual(
    fullResRow?.options.map((opt) => opt.value),
    ['480p', '720p', '1080p']
  );
  assert.equal(fullResRow?.value, '1080p');
  assert.equal(requestOptions(grok15, 'video', singleFrame, 1).resolution, '1080p');
});

test('firstLastFrameDurationRange caps Omni first/last frame slider and requestOptions at 10s without overwriting stored duration', () => {
  const omni = {
    resolution: ['720p', '1080p', '4k', '360p'],
    durationRange: [3, 15],
    firstLastFrameDurationRange: [3, 10],
    maxFrames: 2,
    maxReferences: 6,
    referenceModes: ['first_last_frame', 'references'],
    videoOperations: ['edit', 'extend'],
    extendRange: [3, 10],
  };
  const pinned = { ...DEFAULT_STUDIO_OPTIONS, referenceMode: 'first_last_frame', duration: 15 };
  let writes = 0;
  for (const referenceCount of [2, undefined]) {
    const slider = studioRouteRows({
      controls: omni,
      disabled: false,
      kind: 'video',
      way: 'first_last_frame',
      options: pinned,
      setOptions: () => (writes += 1),
      referenceCount,
    }).durationSlider;
    assert.deepEqual([slider?.min, slider?.max, slider?.value], [3, 10, 10]);
    assert.equal(requestOptions(omni, 'video', pinned, referenceCount).duration, 10);
  }
  assert.equal(writes, 0);
  assert.equal(pinned.duration, 15, 'stored 15s is kept for single-frame or reference runs');

  // Single start frame keeps the full 3–15s range.
  const oneFrameSlider = studioRouteRows({
    controls: omni,
    disabled: false,
    kind: 'video',
    way: 'first_last_frame',
    options: pinned,
    setOptions() {},
    referenceCount: 1,
  }).durationSlider;
  assert.deepEqual([oneFrameSlider?.min, oneFrameSlider?.max, oneFrameSlider?.value], [3, 15, 15]);
  assert.equal(requestOptions(omni, 'video', pinned, 1).duration, 15);

  // Switching to references restores 15s on both slider and requestOptions.
  const refs = { ...pinned, referenceMode: 'references' };
  const refSlider = studioRouteRows({
    controls: omni,
    disabled: false,
    kind: 'video',
    way: 'references',
    options: refs,
    setOptions() {},
    referenceCount: 2,
  }).durationSlider;
  assert.deepEqual([refSlider?.min, refSlider?.max, refSlider?.value], [3, 15, 15]);
  assert.equal(requestOptions(omni, 'video', refs, 2).duration, 15);
});

test('useStudioRouteSync snaps only to model-wide limits and keeps remembered options under conditional limits', async () => {
  const veoControls = {
    resolution: ['720p', '1080p'],
    durations: [4, 6, 8],
    durationsByResolution: { '1080p': [8] },
    referenceModes: ['first_last_frame'],
    maxFrames: 1,
  };
  const grokControls = {
    resolution: ['480p', '720p', '1080p'],
    durationRange: [1, 15],
    maxFrames: 6,
    referenceModes: ['first_last_frame', 'references'],
    referenceLimits: { resolution: ['480p', '720p'], durationRange: [1, 10] },
    voices: [{ id: 'ava', label: 'Ava' }],
    maxVoices: 3,
  };
  const omniControls = {
    resolution: ['720p', '1080p', '4k', '360p'],
    durationRange: [3, 15],
    firstLastFrameDurationRange: [3, 10],
    maxFrames: 2,
    referenceModes: ['first_last_frame', 'references'],
  };
  const makeSpec = (id, controls) => ({
    defaultModel: id,
    controls: {},
    models: [{ id, label: id, controls }],
  });
  const makeLane = (id, spec) => ({
    id,
    label: id,
    authType: 'api-key',
    authProvider: id,
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: spec,
  });

  let currentOptions;
  let setExternalOptions;
  function Probe({ lane, model, spec, initial }) {
    const [state, setOptions] = React.useState(initial);
    currentOptions = state;
    setExternalOptions = setOptions;
    useStudioRouteSync({
      active: true,
      activeModel: model,
      api: undefined,
      kind: 'video',
      lane,
      laneId: lane.id,
      lanePending: false,
      model,
      setOptions,
      spec,
    });
    return null;
  }

  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    // Veo at 1080p with 6s: reload keeps remembered 6s while requestOptions sends 8s.
    const veoSpec1 = makeSpec('veo-3.1', veoControls);
    const veoSpec2 = makeSpec('veo-3.1', veoControls);
    await act(async () =>
      root.render(
        React.createElement(Probe, {
          lane: makeLane('gemini', veoSpec1),
          model: 'veo-3.1',
          spec: veoSpec1,
          initial: { ...DEFAULT_STUDIO_OPTIONS, resolution: '1080p', duration: 6 },
        })
      )
    );
    await act(async () =>
      root.render(
        React.createElement(Probe, {
          lane: makeLane('gemini', veoSpec2),
          model: 'veo-3.1',
          spec: veoSpec2,
          initial: currentOptions,
        })
      )
    );
    assert.equal(currentOptions.duration, 6, 'Veo 1080p reload must not overwrite stored 6s');
    assert.equal(requestOptions(veoControls, 'video', currentOptions, 0).duration, 8);

    // Grok 1.5 with references + voice: keeps remembered 1080p and 15s while requestOptions enforces referenceLimits.
    await act(async () =>
      setExternalOptions((prev) => ({
        ...prev,
        resolution: '1080p',
        duration: 15,
        referenceMode: 'references',
        voice: 'ava',
      }))
    );
    const grokSpec = makeSpec('grok-imagine-video-1.5', grokControls);
    await act(async () =>
      root.render(
        React.createElement(Probe, {
          lane: makeLane('xai', grokSpec),
          model: 'grok-imagine-video-1.5',
          spec: grokSpec,
          initial: currentOptions,
        })
      )
    );
    assert.equal(currentOptions.resolution, '1080p', 'Grok referenceLimits must not overwrite stored 1080p');
    assert.equal(currentOptions.duration, 15, 'Grok referenceLimits must not overwrite stored 15s');
    assert.equal(requestOptions(grokControls, 'video', currentOptions, 1).resolution, '480p');
    assert.equal(requestOptions(grokControls, 'video', currentOptions, 1).duration, 10);

    // Gemini Omni on first_last_frame: keeps remembered 15s while 2 pinned frames send 10s and 1 frame sends 15s.
    await act(async () =>
      setExternalOptions((prev) => ({ ...prev, referenceMode: 'first_last_frame', duration: 15, voice: '' }))
    );
    const omniSpec = makeSpec('gemini-omni', omniControls);
    await act(async () =>
      root.render(
        React.createElement(Probe, {
          lane: makeLane('gemini', omniSpec),
          model: 'gemini-omni',
          spec: omniSpec,
          initial: currentOptions,
        })
      )
    );
    assert.equal(currentOptions.duration, 15, 'Omni firstLastFrameDurationRange must not overwrite stored 15s');
    assert.equal(requestOptions(omniControls, 'video', currentOptions, 2).duration, 10);
    assert.equal(requestOptions(omniControls, 'video', currentOptions, 1).duration, 15);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a stand-in shown when nothing is remembered locally never overwrites the runtime media default', async () => {
  const geminiSpec = {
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
    kinds: ['video'],
    image: null,
    video: geminiSpec,
  };
  const dreaminaSpec = {
    defaultModel: 'seedance-2-mini',
    controls: {},
    models: [{ id: 'seedance-2-mini', label: 'Dreamina Seedance 2.0 Mini', controls: {} }],
  };
  const dreaminaLane = {
    id: 'dreamina',
    label: 'Dreamina',
    authType: 'connector',
    authProvider: 'dreamina',
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: dreaminaSpec,
  };
  const defaults = [];
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setMediaDefault') defaults.push(args[0]);
      return { value: null, snapshot: null };
    },
  };
  function Probe({ lane, activeModel, laneId, model, spec, lanePending = false }) {
    const [, setOptions] = React.useState(DEFAULT_STUDIO_OPTIONS);
    useStudioRouteSync({
      active: true,
      activeModel,
      api,
      kind: 'video',
      lane,
      laneId,
      lanePending,
      model,
      setOptions,
      spec,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    // Switching to video with nothing remembered locally displays the first lane as a stand-in:
    // setMediaDefault must not be called with Gemini Omni.
    await act(async () =>
      root.render(
        React.createElement(Probe, {
          lane: geminiLane,
          activeModel: 'gemini_omni_1.1_flash',
          laneId: '',
          model: '',
          spec: geminiSpec,
        })
      )
    );
    assert.deepEqual(defaults, [], 'unpicked stand-in must not overwrite media/defaults.json');

    // Picking Dreamina Seedance 2.0 Mini explicitly pushes that pick as the runtime default.
    await act(async () =>
      root.render(
        React.createElement(Probe, {
          lane: dreaminaLane,
          activeModel: 'seedance-2-mini',
          laneId: 'dreamina',
          model: 'seedance-2-mini',
          spec: dreaminaSpec,
        })
      )
    );
    assert.deepEqual(defaults, [{ kind: 'video', lane: 'dreamina', model: 'seedance-2-mini' }]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a remembered lane with an empty model never overwrites media/defaults.json with the lane’s first model', async () => {
  const dreaminaSpec = {
    defaultModel: 'seedance-2',
    controls: {},
    models: [
      { id: 'seedance-2', label: 'Dreamina Seedance 2.0', controls: {} },
      { id: 'seedance-2-mini', label: 'Dreamina Seedance 2.0 Mini', controls: {} },
    ],
  };
  const dreaminaLane = {
    id: 'dreamina',
    label: 'Dreamina',
    authType: 'connector',
    authProvider: 'dreamina',
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: dreaminaSpec,
  };
  const defaults = [];
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setMediaDefault') defaults.push(args[0]);
      return { value: null, snapshot: null };
    },
  };
  function Probe({ activeModel, model }) {
    const [, setOptions] = React.useState(DEFAULT_STUDIO_OPTIONS);
    useStudioRouteSync({
      active: true,
      activeModel,
      api,
      kind: 'video',
      lane: dreaminaLane,
      laneId: 'dreamina',
      lanePending: false,
      model,
      setOptions,
      spec: dreaminaSpec,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(React.createElement(Probe, { activeModel: 'seedance-2', model: '' }))
    );
    assert.deepEqual(defaults, [], 'a lane-only remembered default must not be overwritten with the list’s first model');

    await act(async () =>
      root.render(React.createElement(Probe, { activeModel: 'seedance-2-mini', model: 'seedance-2-mini' }))
    );
    assert.deepEqual(defaults, [{ kind: 'video', lane: 'dreamina', model: 'seedance-2-mini' }]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

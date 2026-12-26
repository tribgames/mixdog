import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Element', 'Node', 'navigator', 'FileReader'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
HTMLElement.prototype.scrollIntoView = () => {};
Object.defineProperty(window, 'innerHeight', { configurable: true, value: 900 });
Object.defineProperty(window, 'innerWidth', { configurable: true, value: 1200 });

// After the DOM: react-dom reads the input events it supports when it loads.
const { createRoot } = await import('react-dom/client');
const { StudioOptionSelect } = await import('./studio-option-select.tsx');
const { StudioReferenceChips } = await import('./studio-composer.tsx');
const { StudioModelSelect } = await import('./studio-model-select.tsx');
const { StudioRail } = await import('./studio-rail.tsx');
const { StudioWaySlots } = await import('./studio-reference-ways.tsx');
const { createStudioGenerationActions } = await import('./studio-pane-generation.ts');
const { namedFileType } = await import('./studio-pane-support.tsx');
const { useStudioDraftReferences } = await import('./studio-pane-references.ts');
const { MAX_STUDIO_DRAFT_BASE64_CHARS, readStudioRecent, writeStudioDraftClips, writeStudioDraftReferences } =
  await import('./studio-draft-cache.ts');
const {
  EMPTY_STUDIO_ATTACHMENTS,
  studioAttachmentsFrom,
  studioFitAttachments,
  studioSlotAdd,
  studioSlotContext,
  studioSlotMove,
  studioSlotPut,
  studioSlotRemove,
} = await import('./studio-attachments.ts');
const { studioPickWay, studioVideoWay } = await import('./studio-request-options.ts');
const { DEFAULT_STUDIO_OPTIONS } = await import('./studio-support.ts');

const PIXEL =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ' +
  'AAAADUlEQVR42mNk+M/wHwAEAQH/2kGLWQAAAABJRU5ErkJggg==';

async function mount(element, t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(element));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return { host, rerender: (next) => act(async () => root.render(next)) };
}

const press = (target, key) =>
  act(async () => target.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true })));

/** Opens the kept chip in `host` and presses its Clear kept action. */
async function clearKept(host) {
  await act(async () => host.querySelector('button.studio-kept').click());
  const clear = [...document.querySelectorAll('.studio-kept-pop button')].find(
    (button) => button.textContent === 'Clear kept'
  );
  await act(async () => clear.click());
}

test('the aspect ratio picker moves along rows of four and stops at the last row', async (t) => {
  const picked = [];
  const ratios = ['21:9', '16:9', '3:2', '4:3', '1:1', '3:4', '2:3', '9:16'];
  const { host } = await mount(
    React.createElement(StudioOptionSelect, {
      row: {
        id: 'aspectRatio',
        label: 'Aspect',
        value: '21:9',
        valueLabel: '21:9',
        options: ratios.map((value) => ({ value, label: value })),
        onPick: (value) => picked.push(value),
      },
    }),
    t
  );
  const trigger = host.querySelector('[role="combobox"]');
  trigger.getBoundingClientRect = () => ({
    x: 0,
    y: 100,
    left: 0,
    right: 288,
    top: 100,
    bottom: 132,
    width: 288,
    height: 32,
  });
  await press(trigger, 'ArrowDown');
  const options = [...document.querySelectorAll('[role="option"]')];
  assert.equal(document.activeElement, options[0]);
  await press(document.activeElement, 'ArrowDown');
  assert.equal(document.activeElement, options[4], 'down goes one row of four');
  await press(document.activeElement, 'ArrowRight');
  assert.equal(document.activeElement, options[5]);
  await press(document.activeElement, 'ArrowDown');
  assert.equal(document.activeElement, options[5], 'nothing lies below the last row');
  await press(document.activeElement, 'Enter');
  assert.deepEqual(picked, ['3:4']);
});

test('a sound that is on or off is a switch and up to four counts stand in sight; a longer list opens', async (t) => {
  const picked = [];
  const row = (id, label, values, value) =>
    React.createElement(StudioOptionSelect, {
      key: `${id}-${values.length}`,
      row: {
        id,
        label,
        value,
        valueLabel: value,
        options: values.map((entry) => ({ value: entry, label: entry })),
        onPick: (next) => picked.push([id, next]),
      },
    });
  const { host } = await mount(
    React.createElement('div', null, [
      row('audio', 'Audio', ['on', 'off'], 'off'),
      row('count', 'Count', ['1', '2', '3', '4'], '1'),
      row('count', 'Many', ['1', '2', '3', '4', '5'], '1'),
    ]),
    t
  );
  await act(async () => host.querySelector('[role="switch"][aria-label="Audio"]').click());
  await act(async () => host.querySelector('[role="radiogroup"][aria-label="Count"] [data-value="3"]').click());
  assert.deepEqual(picked, [
    ['audio', 'on'],
    ['count', '3'],
  ]);
  assert.ok(host.querySelector('[role="combobox"][aria-label="Many"]'));
});

test('the panel’s model picker opens the catalog on its search, its brands beside it, and a pick closes it', async (t) => {
  const picked = [];
  const gateway = { lane: 'gw', laneLabel: 'Gateway', authType: 'api-key' };
  const entries = [
    { ...gateway, model: 'kling-a', label: 'Kling A', brand: 'kling' },
    { ...gateway, model: 'kling-b', label: 'Kling B', brand: 'kling' },
    { ...gateway, model: 'veo', label: 'Veo', brand: 'google' },
  ];
  const { host } = await mount(
    React.createElement(StudioModelSelect, {
      entries,
      lane: 'gw',
      model: 'veo',
      ariaLabel: 'Model',
      onSelect: (entry) => picked.push(entry.model),
    }),
    t
  );
  const trigger = host.querySelector('button[aria-label="Model"]');
  assert.deepEqual([trigger.textContent, trigger.dataset.tooltip], ['Veo', 'Veo · Gateway']);
  trigger.getBoundingClientRect = () => ({
    x: 900,
    y: 100,
    left: 900,
    right: 1188,
    top: 100,
    bottom: 132,
    width: 288,
    height: 32,
  });
  await act(async () => trigger.click());
  const catalog = document.querySelector('.route-sheet-flyout--model');
  assert.equal(document.activeElement, catalog.querySelector('.model-search input'));
  assert.deepEqual(
    [...catalog.querySelectorAll('.model-option-row strong')].map((node) => node.textContent),
    ['kling', 'Veo']
  );
  await act(async () => catalog.querySelector('.studio-brand-row').click());
  const brand = document.querySelector('.studio-brand-flyout');
  assert.ok(
    Number.parseFloat(brand.style.left) < Number.parseFloat(catalog.style.left),
    'the brand opens on the side with room'
  );
  await act(async () => brand.querySelector('.model-option-row').click());
  assert.deepEqual(picked, ['kling-a']);
  assert.equal(document.querySelector('.route-sheet-flyout--model'), null);
});

test('the reference frames offer an add frame while the model takes more, and none at its limit', async (t) => {
  const attached = [];
  const frames = (references, max) =>
    React.createElement(StudioReferenceChips, {
      references,
      onOpenReference: async () => {},
      onSlotMove: () => {},
      onSlotRemove: () => {},
      slots: { max, addLabel: 'Add reference image', onAttach: () => attached.push(max) },
    });
  const { host, rerender } = await mount(frames([{ url: PIXEL, base64: '1', mime: 'image/png' }], 2), t);
  await act(async () => host.querySelector('button[aria-label="Add reference image"]').click());
  assert.deepEqual(attached, [2]);
  await rerender(
    frames(
      [
        { url: PIXEL, base64: '1', mime: 'image/png' },
        { url: `${PIXEL}#2`, base64: '2', mime: 'image/png' },
      ],
      2
    )
  );
  assert.equal(host.querySelector('button[aria-label="Add reference image"]'), null);
});

test('pinned frames are named by their place, a new keyframe goes before the last, and two frames swap', async (t) => {
  const makeCtx = (frames) => ({ room: { image: frames, video: 0, audio: 0 }, way: 'first_last_frame', rework: false });
  let attachments = studioAttachmentsFrom(
    [1, 2, 3, 4].map((at) => ({ url: `${PIXEL}#${at}`, base64: String(at), mime: 'image/png' })),
    [],
    makeCtx(6)
  );
  const attached = [];
  const choice = {
    ways: [{ id: 'first_last_frame', label: 'First and last frame' }],
    way: 'first_last_frame',
    rework: false,
    required: false,
    onPick() {},
  };
  const slots = (frames) =>
    React.createElement(StudioWaySlots, {
      choice,
      room: { image: frames, video: 0, audio: 0 },
      references: attachments.pictures,
      clips: [],
      place: 'rail',
      onAttach: () => attached.push(frames),
      onOpenReference: async () => {},
      onSlotMove: (from, to, position) => {
        attachments = studioSlotMove(attachments, makeCtx(frames), from, to, position).state;
      },
      onSlotRemove: (target) => {
        attachments = studioSlotRemove(attachments, makeCtx(frames), target).state;
      },
    });
  const { host, rerender } = await mount(slots(6), t);
  assert.deepEqual(
    [...host.querySelectorAll('.studio-slot-label')].map((label) => label.textContent),
    ['First frame', 'Keyframe 1', 'Keyframe 2', 'Keyframe', 'Last frame']
  );
  await act(async () =>
    [...host.querySelectorAll('button')].find((button) => button.textContent === 'Keyframe').click()
  );
  assert.deepEqual(attached, [6]);

  attachments = studioAttachmentsFrom(attachments.pictures.slice(0, 2), [], makeCtx(2));
  await rerender(slots(2));
  await act(async () => host.querySelector('button[aria-label="Swap first and last"]').click());
  assert.deepEqual(
    attachments.pictures.map((reference) => reference?.base64),
    ['2', '1']
  );

  // Removing First leaves First empty & required while Last holds its place.
  await rerender(slots(2));
  await act(async () => host.querySelectorAll('button[aria-label="Remove reference"]')[0].click());
  await rerender(slots(2));
  assert.deepEqual(
    attachments.pictures.map((reference) => reference?.base64 ?? null),
    [null, '1']
  );
  assert.deepEqual(
    [...host.querySelectorAll('.studio-slot-label')].map((label) => label.textContent),
    ['First frame · Required', 'Last frame']
  );
});

/** The composer's file actions over a video model's controls, with the attachments, notice messages/tones, and
 *  pane errors they leave. */
function generationActions(controls, initialAttachments = EMPTY_STUDIO_ATTACHMENTS) {
  const state = { attachments: initialAttachments, notices: [], messages: [], errors: [] };
  const actions = createStudioGenerationActions({
    activeModel: 'model',
    api: undefined,
    attachments: state.attachments,
    boardId: '',
    captureVideoPoster: async () => ({ url: PIXEL, duration: 72 }),
    controls,
    kind: 'video',
    lane: null,
    options: DEFAULT_STUDIO_OPTIONS,
    prompt: '',
    setAttachments: (update) => {
      state.attachments = typeof update === 'function' ? update(state.attachments) : update;
    },
    setError: (notice) => state.errors.push(notice),
    setJobs: () => {},
    setOptions: () => {},
    showNotice: (message, tone) => {
      state.messages.push(message);
      state.notices.push(tone);
    },
  });
  return { ...actions, state };
}

test('a picked video shows its first frame and its length in its slot', async (t) => {
  const { addFiles, state } = generationActions({
    referenceModes: ['m2v'],
    maxReferences: 9,
    maxVideoReferences: 3,
    maxAudioReferences: 3,
  });
  await addFiles([new window.File(['clip'], 'walk.mp4', { type: 'video/mp4' })]);
  const { host } = await mount(
    React.createElement(StudioWaySlots, {
      choice: {
        ways: [{ id: 'm2v', label: 'Omni reference' }],
        way: 'm2v',
        rework: false,
        required: false,
        onPick() {},
      },
      room: { image: 9, video: 3, audio: 3 },
      references: [],
      clips: state.attachments.videos,
      place: 'composer',
      onAttach: () => {},
      onOpenReference: async () => {},
      onSlotMove: () => {},
      onSlotRemove: () => {},
    }),
    t
  );
  const slot = host.querySelector('[aria-label="Video 1"]');
  assert.deepEqual([slot.querySelector('img')?.getAttribute('src'), slot.textContent], [PIXEL, '1:12']);
});

test('a drop reports the files it leaves out once, past the room or of a kind the model does not take', async () => {
  const png = (name, body = name) => new window.File([body], name, { type: 'image/png' });
  const oneFrame = generationActions({ referenceModes: ['first_last_frame'], maxFrames: 1, maxReferences: 1 });
  await oneFrame.addDroppedFiles({ files: [png('a.png'), png('b.png')] });
  const frames = generationActions({ referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 });
  await frames.addDroppedFiles({
    files: [png('a.png'), new window.File(['pdf'], 'a.pdf', { type: 'application/pdf' })],
  });
  assert.deepEqual([oneFrame.state.notices.length, frames.state.notices.length], [1, 1]);
});

test('a file no way of the model takes is reported in passing, not left as the pane error', async () => {
  const { addFiles, state } = generationActions({
    referenceModes: ['first_last_frame'],
    maxFrames: 2,
    maxReferences: 2,
  });
  await addFiles([new window.File(['tone'], 'tone.wav', { type: 'audio/wav' })]);
  assert.deepEqual([state.attachments.audios.length, state.notices, state.errors.length], [0, ['info'], 0]);
});

test('the same picture or studio clip is never attached twice and reports a passing notice', async () => {
  const controls = { referenceModes: ['m2v'], maxReferences: 5, maxVideoReferences: 3 };
  const ctx = studioSlotContext(controls, 'video', DEFAULT_STUDIO_OPTIONS);
  const existingPic = { base64: btoa('same-img'), mime: 'image/png', url: PIXEL };
  const existingClip = { kind: 'video', mime: 'video/mp4', name: 'Clip 1', assetId: 'asset-v1' };
  const initial = studioAttachmentsFrom([existingPic], [existingClip], ctx);
  const { addAssetClip, addFiles, state } = generationActions(controls, initial);

  await addFiles([new window.File(['same-img'], 'dup.png', { type: 'image/png' })]);
  assert.equal(state.attachments.pictures.length, 1);
  assert.deepEqual(state.messages, ['Already attached.']);

  const added = addAssetClip(
    {
      id: 'asset-v1',
      kind: 'video',
      lane: 'd',
      model: 'm',
      prompt: 'Clip 1',
      mime: 'video/mp4',
      bytes: 1,
      createdAt: 1,
    },
    {}
  );
  assert.equal(added, false);
  assert.equal(state.attachments.videos.length, 1);
  assert.deepEqual(state.messages, ['Already attached.', 'Already attached.']);
});

test('visible room ignores kept items: a new picture lands in a visible slot', async () => {
  const controls = { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 };
  const initial = {
    pictures: [null, { base64: btoa('last'), mime: 'image/png', url: PIXEL }],
    videos: [],
    audios: [],
    keptPictures: [
      { base64: btoa('kept-1'), mime: 'image/png', url: `${PIXEL}#k1` },
      { base64: btoa('kept-2'), mime: 'image/png', url: `${PIXEL}#k2` },
    ],
    keptVideos: [],
    keptAudios: [],
  };
  const { addFiles, state } = generationActions(controls, initial);
  await addFiles([new window.File(['fresh'], 'fresh.png', { type: 'image/png' })]);
  assert.deepEqual(
    state.attachments.pictures.map((p) => p?.base64),
    [btoa('fresh'), btoa('last')]
  );
  assert.equal(state.attachments.keptPictures.length, 2);
  assert.equal(state.notices.length, 0);
});

test('a file dropped on a pinned frame goes to the pane and leaves the frames in place', async (t) => {
  const ctx = { room: { image: 2, video: 0, audio: 0 }, way: 'first_last_frame', rework: false };
  let attachments = studioAttachmentsFrom(
    [1, 2].map((at) => ({ url: `${PIXEL}#${at}`, base64: String(at), mime: 'image/png' })),
    [],
    ctx
  );
  const { host } = await mount(
    React.createElement(StudioWaySlots, {
      choice: {
        ways: [{ id: 'first_last_frame', label: 'First and last frame' }],
        way: 'first_last_frame',
        rework: false,
        required: false,
        onPick() {},
      },
      room: { image: 2, video: 0, audio: 0 },
      references: attachments.pictures,
      clips: [],
      place: 'rail',
      onAttach: () => {},
      onOpenReference: async () => {},
      onSlotMove: (from, to, position) => {
        attachments = studioSlotMove(attachments, ctx, from, to, position).state;
      },
      onSlotRemove: (target) => {
        attachments = studioSlotRemove(attachments, ctx, target).state;
      },
    }),
    t
  );
  const drop = new window.Event('drop', { bubbles: true, cancelable: true });
  Object.defineProperty(drop, 'dataTransfer', { value: { types: ['Files'], getData: () => '', files: [] } });
  await act(async () => host.querySelector('[aria-label="Open image · Last frame"]').dispatchEvent(drop));
  assert.deepEqual(
    attachments.pictures.map((reference) => reference?.base64),
    ['1', '2']
  );
  assert.equal(drop.defaultPrevented, false, 'the pane takes the file');
});

test('held-but-not-shown attachments show as +N kept with a clear action in composer and session panel', async (t) => {
  let cleared = 0;
  const railHost = document.createElement('aside');
  document.body.append(railHost);
  t.after(() => railHost.remove());
  await mount(
    React.createElement(StudioRail, {
      host: railHost,
      boards: [],
      boardId: '',
      onSelectBoard: () => {},
      modelEntries: [],
      lane: 'gemini',
      model: 'tts',
      onSelectModel: () => {},
      rows: [],
      slider: null,
      references: [{ url: PIXEL, base64: '1', mime: 'image/png' }],
      clips: [],
      keptCount: 3,
      onClearKept: () => {
        cleared += 1;
      },
      room: { image: 2, video: 0, audio: 0 },
      ways: null,
      onAttach: () => {},
      recent: [],
      onAddRecent: () => {},
      onOpenReference: async () => {},
      onSlotMove: () => {},
      onSlotRemove: () => {},
      credits: null,
    }),
    t
  );
  assert.ok(railHost.textContent.includes('1 / 2'), 'panel count reflects sent items only');
  assert.ok(railHost.textContent.includes('Kept 3'));
  await clearKept(railHost);
  assert.equal(cleared, 1);

  // Even when a model takes 0 references, kept attachments still show so they can be cleared.
  const zeroHost = document.createElement('aside');
  document.body.append(zeroHost);
  t.after(() => zeroHost.remove());
  await mount(
    React.createElement(StudioRail, {
      host: zeroHost,
      boards: [],
      boardId: '',
      onSelectBoard: () => {},
      modelEntries: [],
      lane: 'gemini',
      model: 'tts',
      onSelectModel: () => {},
      rows: [],
      slider: null,
      references: [],
      clips: [],
      keptCount: 2,
      onClearKept: () => {
        cleared += 1;
      },
      room: { image: 0, video: 0, audio: 0 },
      ways: null,
      onAttach: () => {},
      recent: [],
      onAddRecent: () => {},
      onOpenReference: async () => {},
      onSlotMove: () => {},
      onSlotRemove: () => {},
      credits: null,
    }),
    t
  );
  assert.ok(zeroHost.textContent.includes('Kept 2'));
  await clearKept(zeroHost);
  assert.equal(cleared, 2);
});

test('async file read applies against the active room at finish time, not the pre-switch room', async () => {
  let releasePoster;
  const posterReady = new Promise((resolve) => {
    releasePoster = resolve;
  });
  const started = [];
  const live = {
    attachments: EMPTY_STUDIO_ATTACHMENTS,
    controls: { referenceModes: ['m2v'], maxReferences: 5, maxVideoReferences: 2 },
    kind: 'video',
    options: DEFAULT_STUDIO_OPTIONS,
  };
  const messages = [];
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'startMediaJob') {
        started.push(args[0]);
        return {
          value: { id: 'job-1', status: 'running', kind: live.kind, lane: 'multi', model: 'tts' },
          snapshot: null,
        };
      }
      return { value: null, snapshot: null };
    },
  };
  const makeActions = () =>
    createStudioGenerationActions({
      activeModel: live.kind === 'audio' ? 'tts' : 'vid',
      api,
      attachments: live.attachments,
      boardId: '',
      captureVideoPoster: async () => {
        await posterReady;
        return { url: PIXEL, duration: 5 };
      },
      controls: live.controls,
      getApplyState: () => live,
      kind: live.kind,
      lane: {
        id: 'multi',
        label: 'Multi',
        authType: 'api-key',
        authProvider: 'multi',
        authenticated: true,
        kinds: ['video', 'audio'],
      },
      options: live.options,
      prompt: 'Speak softly',
      setAttachments: (update) => {
        live.attachments = typeof update === 'function' ? update(live.attachments) : update;
      },
      setError: () => {},
      setJobs: () => {},
      setOptions: (update) => {
        live.options = typeof update === 'function' ? update(live.options) : update;
      },
      showNotice: (message) => messages.push(message),
    });

  const pending = makeActions().addFiles([new window.File(['mp4-bytes'], 'clip.mp4', { type: 'video/mp4' })]);
  // Switch to an audio model that takes no video clips while the MP4 read is in flight.
  live.kind = 'audio';
  live.controls = { maxReferences: 0 };
  releasePoster();
  await pending;

  assert.equal(live.attachments.videos.length, 0, 'the MP4 is not placed into the audio model');
  assert.ok(messages.length > 0, 'the user is told the file could not be added');
  await makeActions().generate();
  assert.equal(started.length, 1);
  assert.equal(started[0].mediaReferences, undefined, 'audio run sends no video mediaReferences');
});

test('duplicates are checked before room is reserved when picking multiple files together', async () => {
  const controls = { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 };
  const initial = {
    pictures: [{ base64: btoa('pic-a'), mime: 'image/png', url: PIXEL }],
    videos: [],
    audios: [],
    keptPictures: [],
    keptVideos: [],
    keptAudios: [],
  };
  const { addFiles, state } = generationActions(controls, initial);
  await addFiles([
    new window.File(['pic-a'], 'a.png', { type: 'image/png' }),
    new window.File(['pic-b'], 'b.png', { type: 'image/png' }),
  ]);
  assert.deepEqual(
    state.attachments.pictures.map((entry) => entry?.base64),
    [btoa('pic-a'), btoa('pic-b')]
  );
  assert.deepEqual(state.messages, ['Already attached.']);
});

function memoryReferenceStore() {
  const values = new Map();
  const pending = new Set();
  const track = (promise) => {
    pending.add(promise);
    return promise.finally(() => pending.delete(promise));
  };
  return {
    values,
    async flush() {
      while (pending.size) await Promise.all([...pending]);
    },
    read(key) {
      return track(Promise.resolve(values.get(key)));
    },
    write(key, value) {
      return track(
        Promise.resolve().then(() => {
          values.set(key, structuredClone(value));
        })
      );
    },
    remove(key) {
      return track(
        Promise.resolve().then(() => {
          values.delete(key);
        })
      );
    },
  };
}

function DraftReferencesHarness({
  active = true,
  store,
  references,
  clips,
  saved = {},
  onHydrate,
  onUnsaved,
  onState,
}) {
  const result = useStudioDraftReferences(active, store, references, clips, saved, onHydrate, onUnsaved);
  onState?.(result);
  return null;
}

test('useStudioDraftReferences announces once per oversized file in the draft, but not on launch hydration', async (t) => {
  const store = memoryReferenceStore();
  const savedPic = { base64: btoa('saved-pic'), mime: 'image/png' };
  const savedAssetClip = { kind: 'video', mime: 'video/mp4', name: 'saved-work.mp4', assetId: 'asset-saved' };
  const savedPickedClip = { kind: 'audio', mime: 'audio/mpeg', name: 'saved.mp3', base64: btoa('saved-audio') };
  await writeStudioDraftReferences([savedPic], store);
  await writeStudioDraftClips([savedAssetClip, savedPickedClip], store);

  let unsavedCalls = 0;
  let hydratedCount = 0;
  let refs = [];
  let clips = [];
  const renderHarness = () =>
    React.createElement(DraftReferencesHarness, {
      store,
      references: refs,
      clips,
      onHydrate: (hydratedRefs, hydratedClips) => {
        hydratedCount += 1;
        refs = hydratedRefs;
        clips = hydratedClips;
      },
      onUnsaved: () => {
        unsavedCalls += 1;
      },
    });

  const { rerender } = await mount(renderHarness(), t);
  await act(async () => {
    await store.flush();
  });
  await rerender(renderHarness());
  await act(async () => {
    await store.flush();
  });
  assert.equal(hydratedCount, 1);
  assert.equal(unsavedCalls, 0, 'hydrating a saved draft at launch never announces oversized files');

  const oversized = 'A'.repeat(MAX_STUDIO_DRAFT_BASE64_CHARS + 1);
  const bigClip = { kind: 'video', mime: 'video/mp4', name: 'big.mp4', base64: oversized };
  clips = [...clips, bigClip];
  await rerender(renderHarness());
  await act(async () => {
    await store.flush();
  });
  assert.equal(unsavedCalls, 1, 'an oversized clip in the draft announces once');

  const smallPic = { base64: btoa('small'), mime: 'image/png', url: PIXEL };
  const workClip = { kind: 'video', mime: 'video/mp4', name: 'work.mp4', assetId: 'asset-work' };
  refs = [...refs, smallPic];
  clips = [...clips, workClip];
  await rerender(renderHarness());
  await act(async () => {
    await store.flush();
  });
  assert.equal(unsavedCalls, 1, 're-renders with the same oversized file or a gallery clip do not repeat the notice');

  // Reuse prompt or Undo placing another oversized file (here an image) into the draft announces once for it too.
  const bigPic = { base64: oversized, mime: 'image/png', url: PIXEL };
  refs = [...refs, bigPic];
  await rerender(renderHarness());
  await act(async () => {
    await store.flush();
  });
  assert.equal(unsavedCalls, 2, 'a second oversized file placed into the draft announces once');

  // Removing and undoing back the same file object does not re-announce it.
  clips = clips.filter((clip) => clip !== bigClip);
  await rerender(renderHarness());
  clips = [...clips, bigClip];
  await rerender(renderHarness());
  await act(async () => {
    await store.flush();
  });
  assert.equal(unsavedCalls, 2);
});

test('Recent keeps a gallery picture’s assetId across restart and a launch-restored draft does not jump to the front', async (t) => {
  const store = memoryReferenceStore();
  const galleryPic = { base64: btoa('gallery-pic'), mime: 'image/png', url: PIXEL, assetId: 'asset-pic-1' };
  const newerPic = { base64: btoa('newer-pic'), mime: 'image/png', url: `${PIXEL}#2` };
  const freshPic = { base64: btoa('fresh-pic'), mime: 'image/png', url: `${PIXEL}#3`, assetId: 'asset-pic-3' };

  // Session 1: attach galleryPic, then newerPic, then remove newerPic so draft holds galleryPic while Recent leads with newerPic.
  const session1Host = document.createElement('div');
  document.body.append(session1Host);
  const session1Root = createRoot(session1Host);
  const renderSession1 = (references) =>
    React.createElement(DraftReferencesHarness, {
      store,
      references,
      clips: [],
      onHydrate: () => {},
      onUnsaved: () => {},
    });
  await act(async () => session1Root.render(renderSession1([])));
  await act(async () => {
    await store.flush();
  });
  for (const references of [[galleryPic], [galleryPic, newerPic], [galleryPic]]) {
    await act(async () => session1Root.render(renderSession1(references)));
    await act(async () => {
      await store.flush();
    });
  }
  await act(async () => session1Root.unmount());
  session1Host.remove();

  assert.deepEqual(await readStudioRecent(store), [
    { kind: 'image', base64: newerPic.base64, mime: 'image/png' },
    { kind: 'image', base64: galleryPic.base64, mime: 'image/png', assetId: 'asset-pic-1' },
  ]);

  // Session 2 (restart): hydrate draft galleryPic; Recent keeps its order and keeps galleryPic's assetId.
  let session2Recent = [];
  let setSession2Refs;
  function Session2() {
    const [references, setReferences] = React.useState([]);
    setSession2Refs = setReferences;
    const result = useStudioDraftReferences(
      true,
      store,
      references,
      [],
      {},
      (hydratedRefs) => setReferences(hydratedRefs),
      () => {}
    );
    session2Recent = result.recent;
    return null;
  }
  await mount(React.createElement(Session2), t);
  await act(async () => {
    await store.flush();
  });
  await act(async () => {
    await store.flush();
  });
  assert.deepEqual(
    session2Recent.map((entry) => ({ base64: entry.item.base64, assetId: entry.item.assetId })),
    [
      { base64: newerPic.base64, assetId: undefined },
      { base64: galleryPic.base64, assetId: 'asset-pic-1' },
    ],
    'launch-restored draft does not jump ahead of newer Recent entries and keeps its gallery assetId'
  );
  assert.deepEqual(await readStudioRecent(store), [
    { kind: 'image', base64: newerPic.base64, mime: 'image/png' },
    { kind: 'image', base64: galleryPic.base64, mime: 'image/png', assetId: 'asset-pic-1' },
  ]);

  // Attaching a brand-new gallery picture after launch still puts it first with its assetId.
  await act(async () => setSession2Refs((current) => [...current, freshPic]));
  await act(async () => {
    await store.flush();
  });
  assert.deepEqual(
    session2Recent.map((entry) => ({ base64: entry.item.base64, assetId: entry.item.assetId })),
    [
      { base64: freshPic.base64, assetId: 'asset-pic-3' },
      { base64: newerPic.base64, assetId: undefined },
      { base64: galleryPic.base64, assetId: 'asset-pic-1' },
    ]
  );
});

test('clicking an empty frame slot targets that slot and empty frame slots accept reorder drag', async (t) => {
  const controls = { referenceModes: ['first_last_frame'], maxFrames: 5, maxReferences: 5 };
  const ctx = studioSlotContext(controls, 'video', DEFAULT_STUDIO_OPTIONS);
  const pic = (id) => ({ url: `${PIXEL}#${id}`, base64: btoa(id), mime: 'image/png' });
  const clickedTargets = [];

  // 1) Clicking "Last frame · Required" fills Last; clicking "+ Keyframe" adds a keyframe.
  const withMissingLast = {
    pictures: [pic('first'), pic('kf1'), null],
    videos: [],
    audios: [],
    keptPictures: [],
    keptVideos: [],
    keptAudios: [],
  };
  const { host: lastHost } = await mount(
    React.createElement(StudioWaySlots, {
      choice: {
        ways: [{ id: 'first_last_frame', label: 'Frames' }],
        way: 'first_last_frame',
        rework: false,
        required: false,
        onPick() {},
      },
      room: ctx.room,
      references: withMissingLast.pictures,
      clips: [],
      place: 'composer',
      onAttach: (target) => clickedTargets.push(target),
      onOpenReference: async () => {},
      onSlotMove: () => {},
      onSlotRemove: () => {},
    }),
    t
  );
  const lastBtn = [...lastHost.querySelectorAll('button.studio-slot')].find((el) =>
    el.textContent.includes('Last frame · Required')
  );
  await act(async () => lastBtn.click());
  assert.deepEqual(clickedTargets.at(-1), { kind: 'frame', role: 'last' });

  const { addFiles: fillLast, state: lastState } = generationActions(controls, withMissingLast);
  await fillLast([new window.File(['last-pic'], 'last.png', { type: 'image/png' })], false, clickedTargets.at(-1));
  assert.deepEqual(
    lastState.attachments.pictures.map((entry) => entry?.base64 ?? null),
    [btoa('first'), btoa('kf1'), btoa('last-pic')]
  );

  // Clicking "+ Keyframe" targets the new keyframe slot.
  const withPair = studioAttachmentsFrom([pic('first'), pic('last')], [], ctx);
  const { host: kfHost } = await mount(
    React.createElement(StudioWaySlots, {
      choice: {
        ways: [{ id: 'first_last_frame', label: 'Frames' }],
        way: 'first_last_frame',
        rework: false,
        required: false,
        onPick() {},
      },
      room: ctx.room,
      references: withPair.pictures,
      clips: [],
      place: 'composer',
      onAttach: (target) => clickedTargets.push(target),
      onOpenReference: async () => {},
      onSlotMove: () => {},
      onSlotRemove: () => {},
    }),
    t
  );
  const kfBtn = [...kfHost.querySelectorAll('button.studio-slot')].find((el) => el.textContent === 'Keyframe');
  await act(async () => kfBtn.click());
  assert.deepEqual(clickedTargets.at(-1), { kind: 'frame', role: 'keyframe', index: 0 });
  const { addFiles: addKf, state: kfState } = generationActions(controls, withPair);
  await addKf([new window.File(['kf-new'], 'kf.png', { type: 'image/png' })], false, clickedTargets.at(-1));
  assert.deepEqual(
    kfState.attachments.pictures.map((entry) => entry?.base64 ?? null),
    [btoa('first'), btoa('kf-new'), btoa('last')]
  );

  // 2) Dragging Last onto an emptied First frame moves Last into First.
  const twoCtx = { room: { image: 2, video: 0, audio: 0 }, way: 'first_last_frame', rework: false };
  let draggedState = {
    pictures: [null, pic('last')],
    videos: [],
    audios: [],
    keptPictures: [],
    keptVideos: [],
    keptAudios: [],
  };
  const { host: dropHost } = await mount(
    React.createElement(StudioWaySlots, {
      choice: {
        ways: [{ id: 'first_last_frame', label: 'Frames' }],
        way: 'first_last_frame',
        rework: false,
        required: false,
        onPick() {},
      },
      room: twoCtx.room,
      references: draggedState.pictures,
      clips: [],
      place: 'composer',
      onAttach: () => {},
      onOpenReference: async () => {},
      onSlotMove: (from, to, pos) => {
        draggedState = studioSlotMove(draggedState, twoCtx, from, to, pos).state;
      },
      onSlotRemove: () => {},
    }),
    t
  );
  const data = new Map();
  const transfer = {
    effectAllowed: 'move',
    dropEffect: 'move',
    get types() {
      return [...data.keys()];
    },
    setData: (type, value) => data.set(type, value),
    getData: (type) => data.get(type) ?? '',
  };
  const lastTile = dropHost.querySelector('[aria-label="Open image · Last frame"]').closest('.studio-slot');
  const emptyFirst = [...dropHost.querySelectorAll('button.studio-slot')].find((el) =>
    el.textContent.includes('First frame · Required')
  );
  const start = new window.Event('dragstart', { bubbles: true, cancelable: true });
  start.dataTransfer = transfer;
  const drop = new window.Event('drop', { bubbles: true, cancelable: true });
  drop.dataTransfer = transfer;
  await act(async () => lastTile.dispatchEvent(start));
  await act(async () => emptyFirst.dispatchEvent(drop));
  assert.deepEqual(
    draggedState.pictures.map((entry) => entry?.base64 ?? null),
    [btoa('last')]
  );
});

test('clips reorder within their type on both StudioWaySlots and StudioReferenceChips', async (t) => {
  const m2vCtx = { room: { image: 5, video: 3, audio: 3 }, way: 'm2v', rework: false };
  const makeTransfer = () => {
    const data = new Map();
    return {
      effectAllowed: 'move',
      dropEffect: 'move',
      get types() {
        return [...data.keys()];
      },
      setData: (type, value) => data.set(type, value),
      getData: (type) => data.get(type) ?? '',
    };
  };
  const dragOnto = async (source, target) => {
    target.getBoundingClientRect = () => ({ left: 0, width: 100, top: 0, height: 40, right: 100, bottom: 40 });
    const transfer = makeTransfer();
    const start = new window.Event('dragstart', { bubbles: true, cancelable: true });
    start.dataTransfer = transfer;
    const drop = new window.MouseEvent('drop', { bubbles: true, cancelable: true, clientX: 80 });
    drop.dataTransfer = transfer;
    await act(async () => source.dispatchEvent(start));
    await act(async () => target.dispatchEvent(drop));
  };

  // StudioWaySlots surface
  let wayState = studioAttachmentsFrom(
    [],
    [
      { kind: 'video', mime: 'video/mp4', name: 'v1', assetId: 'v1' },
      { kind: 'video', mime: 'video/mp4', name: 'v2', assetId: 'v2' },
      { kind: 'audio', mime: 'audio/mpeg', name: 'a1', assetId: 'a1' },
      { kind: 'audio', mime: 'audio/mpeg', name: 'a2', assetId: 'a2' },
    ],
    m2vCtx
  );
  const { host: wayHost } = await mount(
    React.createElement(StudioWaySlots, {
      choice: { ways: [{ id: 'm2v', label: 'Omni' }], way: 'm2v', rework: false, required: false, onPick() {} },
      room: m2vCtx.room,
      references: [],
      clips: [...wayState.videos, ...wayState.audios],
      place: 'composer',
      onAttach: () => {},
      onOpenReference: async () => {},
      onSlotMove: (from, to, pos) => {
        wayState = studioSlotMove(wayState, m2vCtx, from, to, pos).state;
      },
      onSlotRemove: () => {},
    }),
    t
  );
  await dragOnto(wayHost.querySelector('[title="v1"]'), wayHost.querySelector('[title="v2"]'));
  await dragOnto(wayHost.querySelector('[title="a1"]'), wayHost.querySelector('[title="a2"]'));
  assert.deepEqual(
    [wayState.videos.map((c) => c.assetId), wayState.audios.map((c) => c.assetId)],
    [
      ['v2', 'v1'],
      ['a2', 'a1'],
    ]
  );

  // StudioReferenceChips surface
  let chipState = studioAttachmentsFrom(
    [],
    [
      { kind: 'video', mime: 'video/mp4', name: 'cv1', assetId: 'cv1' },
      { kind: 'video', mime: 'video/mp4', name: 'cv2', assetId: 'cv2' },
    ],
    m2vCtx
  );
  const { host: chipHost } = await mount(
    React.createElement(StudioReferenceChips, {
      references: [],
      clips: chipState.videos,
      onOpenReference: async () => {},
      onSlotMove: (from, to, pos) => {
        chipState = studioSlotMove(chipState, m2vCtx, from, to, pos).state;
      },
      onSlotRemove: () => {},
    }),
    t
  );
  await dragOnto(chipHost.querySelector('[title="cv1"]'), chipHost.querySelector('[title="cv2"]'));
  assert.deepEqual(
    chipState.videos.map((c) => c.assetId),
    ['cv2', 'cv1']
  );
});

test('a picture picked for an empty slot never replaces what filled that slot while it was read', async () => {
  const controls = { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 };
  const ctx = studioSlotContext(controls, 'video', DEFAULT_STUDIO_OPTIONS);
  const pic = (id) => ({ base64: id, mime: 'image/png', url: `data:image/png;base64,${id}` });
  let start = studioAttachmentsFrom([pic('QQ=='), pic('Qg==')], [], ctx);
  start = studioSlotRemove(start, ctx, { kind: 'frame', role: 'last' }).state;
  const live = { attachments: start, controls, kind: 'video', options: DEFAULT_STUDIO_OPTIONS };
  const messages = [];
  const { addFiles } = createStudioGenerationActions({
    activeModel: 'frames',
    api: undefined,
    attachments: live.attachments,
    boardId: '',
    captureVideoPoster: async () => ({ url: PIXEL, duration: 5 }),
    controls,
    getApplyState: () => live,
    kind: 'video',
    lane: null,
    options: DEFAULT_STUDIO_OPTIONS,
    prompt: '',
    setAttachments: (update) => {
      live.attachments = typeof update === 'function' ? update(live.attachments) : update;
    },
    setError: () => {},
    setJobs: () => {},
    setOptions: () => {},
    showNotice: (message) => messages.push(message),
  });
  const pending = addFiles([new window.File(['x'], 'x.png', { type: 'image/png' })], false, {
    kind: 'frame',
    role: 'last',
  });
  // Last is filled another way while the picked file is still being read.
  live.attachments = studioSlotPut(
    live.attachments,
    ctx,
    { kind: 'frame', role: 'last' },
    { kind: 'image', item: pic('RA==') }
  ).state;
  await pending;
  assert.deepEqual(
    live.attachments.pictures.map((entry) => entry?.base64 ?? null),
    ['QQ==', 'RA=='],
    'the picture now in Last stays'
  );
  assert.ok(
    messages.some((message) => /skipped/.test(message)),
    'the picked file is reported left out'
  );
});

test('a rework way takes only the first new video in a batch and refuses a stale aimed add onto a filled source', () => {
  const omni = {
    referenceModes: ['first_last_frame', 'references'],
    maxFrames: 2,
    maxReferences: 6,
    maxVideoReferences: 3,
    videoOperations: ['edit', 'extend'],
  };
  const extendOptions = studioPickWay(DEFAULT_STUDIO_OPTIONS, omni, 'extend');
  const extendCtx = studioSlotContext(omni, 'video', extendOptions);
  const vid = (id) => ({ kind: 'video', mime: 'video/mp4', name: id, assetId: id });

  const start = studioAttachmentsFrom([], [vid('v0')], extendCtx);
  const batch = studioSlotAdd(start, extendCtx, [
    { kind: 'video', item: vid('v0') },
    { kind: 'video', item: vid('v1') },
    { kind: 'video', item: vid('v2') },
  ]);
  assert.deepEqual(
    {
      added: batch.added,
      duplicates: batch.duplicates,
      skipped: batch.skipped,
      shown: batch.state.videos.map((clip) => clip.assetId),
      kept: batch.state.keptVideos.map((clip) => clip.assetId),
    },
    { added: 1, duplicates: 1, skipped: 1, shown: ['v1'], kept: ['v0'] },
    'only the first new video becomes the rework source'
  );

  // Aimed at the rework source when another video already landed there: fills open places only, so it stays out.
  const messages = [];
  const live = {
    attachments: studioAttachmentsFrom([], [vid('other')], extendCtx),
    controls: omni,
    kind: 'video',
    options: extendOptions,
  };
  const { addItems } = createStudioGenerationActions({
    activeModel: 'omni',
    api: undefined,
    attachments: live.attachments,
    boardId: '',
    captureVideoPoster: async () => ({ url: PIXEL, duration: 5 }),
    controls: omni,
    getApplyState: () => live,
    kind: 'video',
    lane: null,
    options: live.options,
    prompt: '',
    setAttachments: (update) => {
      live.attachments = typeof update === 'function' ? update(live.attachments) : update;
    },
    setError: () => {},
    setJobs: () => {},
    setOptions: (update) => {
      live.options = typeof update === 'function' ? update(live.options) : update;
    },
    showNotice: (message) => messages.push(message),
  });
  assert.equal(addItems([{ kind: 'video', item: vid('late') }], { kind: 'video', index: 0 }, false, ''), false);
  assert.deepEqual(
    live.attachments.videos.map((clip) => clip.assetId),
    ['other'],
    'the video already in the source slot is not replaced'
  );
  assert.equal(live.attachments.keptVideos.length, 0);
  assert.ok(messages.some((message) => /skipped/.test(message)));

  // If the previously held source was emptied before the add lands, openOnly still fills the open source slot.
  live.attachments = EMPTY_STUDIO_ATTACHMENTS;
  assert.equal(addItems([{ kind: 'video', item: vid('late') }], { kind: 'video', index: 0 }, false, 'other'), true);
  assert.deepEqual(
    live.attachments.videos.map((clip) => clip.assetId),
    ['late']
  );
});

test('re-picking a kept video hidden by the current way switches to the way that shows it without a notice', async () => {
  const controls = {
    referenceModes: ['first_last_frame', 'm2v'],
    maxFrames: 2,
    maxReferences: 9,
    maxVideoReferences: 3,
  };
  const framesOptions = { ...DEFAULT_STUDIO_OPTIONS, referenceMode: 'first_last_frame' };
  const framesCtx = studioSlotContext(controls, 'video', framesOptions);
  const pickedClip = { kind: 'video', mime: 'video/mp4', name: 'walk.mp4', base64: btoa('walk-bytes') };
  const assetClip = { kind: 'video', mime: 'video/mp4', name: 'Harbor', assetId: 'asset-v1' };
  const live = {
    attachments: studioAttachmentsFrom([], [pickedClip, assetClip], framesCtx),
    controls,
    kind: 'video',
    options: framesOptions,
  };
  const messages = [];
  const makeActions = () =>
    createStudioGenerationActions({
      activeModel: 'seedance',
      api: undefined,
      attachments: live.attachments,
      boardId: '',
      captureVideoPoster: async () => ({ url: PIXEL, duration: 5 }),
      controls,
      getApplyState: () => live,
      kind: 'video',
      lane: null,
      options: live.options,
      prompt: '',
      setAttachments: (update) => {
        live.attachments = typeof update === 'function' ? update(live.attachments) : update;
      },
      setError: () => {},
      setJobs: () => {},
      setOptions: (update) => {
        live.options = typeof update === 'function' ? update(live.options) : update;
      },
      showNotice: (message) => messages.push(message),
    });

  await makeActions().addFiles([new window.File(['walk-bytes'], 'walk.mp4', { type: 'video/mp4' })]);
  assert.equal(studioVideoWay(controls, 'video', live.options), 'm2v');
  assert.equal(
    live.attachments.videos.some((clip) => clip.base64 === btoa('walk-bytes')),
    true
  );
  assert.deepEqual(messages, []);

  // Return to frames so the gallery video is kept again, then re-pick it from the gallery.
  live.options = framesOptions;
  live.attachments = studioFitAttachments(live.attachments, framesCtx);
  const added = makeActions().addAssetClip(
    {
      id: 'asset-v1',
      kind: 'video',
      lane: 'd',
      model: 'seedance',
      prompt: 'Harbor',
      mime: 'video/mp4',
      bytes: 1,
      createdAt: 1,
    },
    {}
  );
  assert.equal(added, true);
  assert.equal(studioVideoWay(controls, 'video', live.options), 'm2v');
  assert.equal(
    live.attachments.videos.some((clip) => clip.assetId === 'asset-v1'),
    true
  );
  assert.deepEqual(messages, []);
});

test('picking files never reads past the model room and lets readable files join when one fails to read', async (t) => {
  const originalRead = FileReader.prototype.readAsDataURL;
  const readNames = [];
  t.after(() => {
    FileReader.prototype.readAsDataURL = originalRead;
  });
  FileReader.prototype.readAsDataURL = function (file) {
    readNames.push(file.name);
    if (file.name === 'broken.png') {
      queueMicrotask(() => this.onerror?.(new window.Event('error')));
      return;
    }
    return originalRead.call(this, file);
  };

  const png = (name) => new window.File([name], name, { type: 'image/png' });
  const { addFiles, state } = generationActions({
    referenceModes: ['first_last_frame'],
    maxFrames: 2,
    maxReferences: 2,
  });
  await addFiles([png('broken.png'), png('good.png'), png('extra.png')]);
  assert.deepEqual(readNames, ['broken.png', 'good.png'], 'files past the model room are never read');
  assert.deepEqual(state.errors, ['broken.png: could not read file.']);
  assert.deepEqual(
    state.attachments.pictures.map((entry) => entry?.base64),
    [btoa('good.png')],
    'the remaining readable file still joins'
  );
  assert.deepEqual(state.notices, ['info']);
});

test('typeless and octet-stream mp4 files probe their poster from a video/mp4 data URL', async () => {
  assert.equal(namedFileType('application/octet-stream'), '');
  assert.equal(namedFileType('APPLICATION/OCTET-STREAM; charset=binary'), '');
  assert.equal(namedFileType('Video/MP4; codecs="avc1.42E01E"'), 'video/mp4');

  const probedUrls = [];
  let attachments = EMPTY_STUDIO_ATTACHMENTS;
  const controls = { referenceModes: ['m2v'], maxReferences: 5, maxVideoReferences: 3 };
  const { addFiles } = createStudioGenerationActions({
    activeModel: 'vid',
    api: undefined,
    attachments,
    boardId: '',
    captureVideoPoster: async (url) => {
      probedUrls.push(url);
      return { url: PIXEL, duration: 9 };
    },
    controls,
    getApplyState: () => ({ attachments, controls, kind: 'video', options: DEFAULT_STUDIO_OPTIONS }),
    kind: 'video',
    lane: null,
    options: DEFAULT_STUDIO_OPTIONS,
    prompt: '',
    setAttachments: (update) => {
      attachments = typeof update === 'function' ? update(attachments) : update;
    },
    setError: () => {},
    setJobs: () => {},
    setOptions: () => {},
    showNotice: () => {},
  });

  await addFiles([
    new window.File(['clip-empty'], 'empty.mp4', { type: '' }),
    new window.File(['clip-oct'], 'oct.mp4', { type: 'APPLICATION/OCTET-STREAM; charset=binary' }),
  ]);
  assert.deepEqual(probedUrls, [
    `data:video/mp4;base64,${btoa('clip-empty')}`,
    `data:video/mp4;base64,${btoa('clip-oct')}`,
  ]);
  assert.deepEqual(
    attachments.videos.map((clip) => ({ name: clip.name, mime: clip.mime, poster: clip.poster })),
    [
      { name: 'empty.mp4', mime: 'video/mp4', poster: PIXEL },
      { name: 'oct.mp4', mime: 'video/mp4', poster: PIXEL },
    ]
  );
});

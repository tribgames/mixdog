import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: [
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'Element',
    'Node',
    'navigator',
    'FileReader',
    'MutationObserver',
  ],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

// After the DOM: react-dom reads the input events it supports when it loads.
const { createRoot } = await import('react-dom/client');
const { StudioDropNote, StudioSlotsProvider, studioDragOut, studioSlotHolding, useStudioDragHub } = await import(
  './studio-attach-drag.tsx'
);
const { StudioRecentRow } = await import('./studio-attach-menu.tsx');
const { StudioWayPicker, StudioWaySlots } = await import('./studio-reference-ways.tsx');
const { StudioRail } = await import('./studio-rail.tsx');
const { StudioComposer, StudioReferenceChips } = await import('./studio-composer.tsx');
const { studioDropHandlers } = await import('./studio-pane-chrome.tsx');
const { studioMediaExtension } = await import('./studio-pane-support.tsx');
const { createStudioGenerationActions } = await import('./studio-pane-generation.ts');
const { EMPTY_STUDIO_ATTACHMENTS, studioAttachmentsFrom, studioSlotContext } = await import('./studio-attachments.ts');
const { DEFAULT_STUDIO_OPTIONS } = await import('./studio-support.ts');
const { hasUnsentInput } = await import('./unsent-input.ts');

const PIXEL =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ' +
  'AAAADUlEQVR42mNk+M/wHwAEAQH/2kGLWQAAAABJRU5ErkJggg==';
const picture = (id) => ({ url: `${PIXEL}#${id}`, base64: id, mime: 'image/png' });
const frames = {
  ways: [
    { id: 'first_last_frame', label: 'First and last frame' },
    { id: 'm2v', label: 'Omni reference' },
  ],
  way: 'first_last_frame',
  rework: false,
  required: false,
  onPick() {},
};
const omni = { ...frames, way: 'm2v' };

function transfer({ types = [], items = [] } = {}) {
  const data = new Map();
  return {
    effectAllowed: '',
    dropEffect: '',
    items,
    files: [],
    get types() {
      return [...types, ...data.keys()];
    },
    setData: (type, value) => data.set(type, value),
    getData: (type) => data.get(type) ?? '',
    clearData: () => data.clear(),
    setDragImage() {},
  };
}

async function fire(target, type, dataTransfer, init = {}) {
  const event = new window.Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
  Object.defineProperty(event, 'clientX', { value: init.clientX ?? 20 });
  Object.defineProperty(event, 'clientY', { value: 20 });
  await act(async () => target.dispatchEvent(event));
  return event;
}

/** The pane's drag hub over a way's slots, its tabs, the drop note and a Recent row, inside a root that takes
 *  files as the Studio's does; `calls` records what letting go asked for. `live`: an item dragged out leaves the
 *  slots, as it does in the Studio. */
async function mountSlots(
  t,
  {
    fit = () => ({ fit: 'here' }),
    choice = frames,
    references,
    clips = [],
    recent = [],
    refusal,
    originalUrl,
    asset,
    workMenu = () => [],
    openFile,
    live = false,
    onDragDone,
  }
) {
  const calls = { place: [], asset: [], files: [], remove: [], move: [], pick: [], forget: [] };
  function Harness() {
    const [shown, setShown] = React.useState(references);
    const [dropping, setDropping] = React.useState(false);
    const { hub, ghost } = useStudioDragHub({
      active: true,
      // The host stands for the whole pane: its root and, around it, where its session panel lies.
      within: (node) => host.contains(node),
      fitOf: fit,
      originalUrl,
      onPlace: (item, target) => calls.place.push({ item, target }),
      onAsset: (work, target) => calls.asset.push({ asset: work, target }),
      onFiles: (_transfer, target) => calls.files.push(target),
      onRemove: (target, item) => {
        calls.remove.push({ target, item });
        if (live) setShown((current) => current.filter((entry) => entry !== item.item));
      },
    });
    return React.createElement(
      StudioSlotsProvider,
      { hub, workMenu, openFile },
      React.createElement(
        'div',
        {
          className: 'studio-root',
          'data-dropping': dropping ? 'true' : undefined,
          ...studioDropHandlers(setDropping, hub),
        },
        ghost,
        asset &&
          React.createElement('span', {
            className: 'tile',
            draggable: true,
            onDragStart: (event) => hub.begin(event, { from: 'asset', asset }),
          }),
        React.createElement(StudioWayPicker, { choice, place: 'rail' }),
        React.createElement(StudioWaySlots, {
          choice,
          room: choice.way === 'm2v' ? { image: 4, video: 2, audio: 0 } : { image: 2, video: 0, audio: 0 },
          references: shown,
          clips,
          place: 'rail',
          onAttach() {},
          onOpenReference: async () => {},
          onSlotMove: (from, to, position) => calls.move.push({ from, to, position }),
          onSlotRemove() {},
        }),
        React.createElement(StudioDropNote),
        React.createElement(StudioRecentRow, {
          items: recent,
          refusal: refusal ?? (() => null),
          onPick: (entry) => calls.pick.push(entry),
          onForget: (entry) => calls.forget.push(entry),
          onDragDone,
        })
      )
    );
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return { host, calls };
}

const slotOf = (host, label) => host.querySelector(`[aria-label="Open image · ${label}"]`).closest('.studio-slot');
const emptySlot = (host, label) =>
  [...host.querySelectorAll('button.studio-slot')].find((slot) => slot.textContent === label);
const fileItem = (type) => ({ kind: 'file', type, getAsFile: () => null });

test('a recent picture over a filled frame lights it as Replace and fills only that frame', async (t) => {
  const recent = { kind: 'image', item: picture('r') };
  const { host, calls } = await mountSlots(t, { references: [picture('1'), picture('2')], recent: [recent] });
  const data = transfer();
  await fire(host.querySelector('.studio-recent-pick'), 'dragstart', data);
  await fire(host.querySelector('[aria-label="Open image · Last frame"]'), 'dragover', data);
  const lit = host.querySelector('.studio-slot[data-target]');
  assert.equal(lit, slotOf(host, 'Last frame'));
  assert.ok(lit.textContent.includes('Replace'));
  assert.ok(document.body.querySelector('.studio-drag-badge'), 'the ghost carries what letting go does');
  const drop = await fire(host.querySelector('[aria-label="Open image · Last frame"]'), 'drop', data);
  assert.equal(drop.defaultPrevented, true);
  assert.deepEqual(calls.place, [{ item: recent, target: { kind: 'frame', role: 'last' } }]);
});

test('a frame dragged onto the other frame shows Swap and swaps them', async (t) => {
  const { host, calls } = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const data = transfer();
  await fire(slotOf(host, 'First frame'), 'dragstart', data);
  await fire(host.querySelector('[aria-label="Open image · Last frame"]'), 'dragover', data);
  assert.ok(slotOf(host, 'Last frame').textContent.includes('Swap'));
  await fire(host.querySelector('[aria-label="Open image · Last frame"]'), 'drop', data);
  assert.deepEqual(
    calls.move.map(({ from, to }) => [from, to]),
    [
      [
        { kind: 'frame', role: 'first' },
        { kind: 'frame', role: 'last' },
      ],
    ]
  );
});

test('an attached picture dragged out of the slots is removed on letting go, and kept when the drag is cancelled', async (t) => {
  const { host, calls } = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const data = transfer();
  const last = slotOf(host, 'Last frame');
  await fire(last, 'dragstart', data);
  await fire(document.body, 'dragover', data);
  assert.ok(document.body.textContent.includes('Drop to remove'));
  await fire(document.body, 'drop', data);
  await fire(last, 'dragend', data);
  assert.deepEqual(calls.remove, [
    { target: { kind: 'frame', role: 'last' }, item: { kind: 'image', item: picture('2') } },
  ]);

  // Escape ends a drag without a drop.
  await fire(last, 'dragstart', transfer());
  await fire(document.body, 'dragover', transfer());
  await fire(last, 'dragend', transfer());
  assert.equal(calls.remove.length, 1);
  assert.ok(!document.body.textContent.includes('Drop to remove'));
});

test('what leaves the app lands as a file: a picture or picked clip by its bytes, a work by its original', () => {
  const lane = (id) => `mixdog-media://asset/${id}?variant=original`;
  const still = picture('cGljdHVyZQ==');
  still.url = 'data:image/png;base64,cGljdHVyZQ==';
  assert.equal(
    studioDragOut({ from: 'slot', target: { kind: 'image', index: 0 }, item: { kind: 'image', item: still } }, lane),
    'image/png:reference.png:data:image/png;base64,cGljdHVyZQ=='
  );
  const picked = { kind: 'audio', mime: 'audio/mpeg', name: 'take: 2.mp3', base64: 'YXVkaW8=' };
  assert.equal(
    studioDragOut({ from: 'recent', item: { kind: 'audio', item: picked } }, lane),
    'audio/mpeg:take_ 2.mp3:data:audio/mpeg;base64,YXVkaW8=',
    'a name cannot carry the separator or a path'
  );
  const work = { kind: 'video', mime: 'video/mp4', name: 'Harbor', assetId: 'abcdef12' };
  assert.equal(
    studioDragOut({ from: 'slot', target: { kind: 'video', index: 0 }, item: { kind: 'video', item: work } }, lane),
    'video/mp4:mixdog-abcdef12.mp4:mixdog-media://asset/abcdef12?variant=original'
  );
  const asset = { id: 'fedcba98', kind: 'audio', mime: 'audio/mpeg', prompt: 'theme' };
  assert.equal(
    studioDragOut({ from: 'asset', asset }, lane),
    'audio/mpeg:mixdog-fedcba98.mp3:mixdog-media://asset/fedcba98?variant=original'
  );
  assert.equal(
    studioDragOut({ from: 'asset', asset }, () => ''),
    '',
    'no lane on this computer, nothing to drop'
  );
});

test('an attached item carries its file out of the app and still moves inside it', async (t) => {
  const still = { ...picture('2'), url: 'data:image/png;base64,Mg==' };
  const { host, calls } = await mountSlots(t, { references: [picture('1'), still] });
  const data = transfer();
  await fire(slotOf(host, 'Last frame'), 'dragstart', data);
  assert.equal(data.getData('DownloadURL'), 'image/png:reference.png:data:image/png;base64,Mg==');
  assert.equal(data.effectAllowed, 'copyMove');
  await fire(host.querySelector('[aria-label="Open image · First frame"]'), 'dragover', data);
  await fire(host.querySelector('[aria-label="Open image · First frame"]'), 'drop', data);
  assert.deepEqual(
    calls.move.map(({ from, to }) => [from.role, to.role]),
    [['last', 'first']]
  );
});

test('a file no way of the model takes shows why while dragged and is not added when let go', async (t) => {
  const reason = 'GPT Image 2 does not take videos';
  const { host, calls } = await mountSlots(t, {
    references: [picture('1')],
    fit: (source) => (source.from === 'files' ? { fit: 'refuse', reason } : { fit: 'here' }),
  });
  const data = transfer({ types: ['Files'], items: [{ kind: 'file', type: 'video/mp4', getAsFile: () => null }] });
  const empty = emptySlot(host, 'Last frame');
  // Refused from its first event: no flash of an accepted drop.
  await fire(empty, 'dragover', data);
  assert.equal(data.dropEffect, 'none');
  assert.equal(host.querySelector('.studio-drop-note')?.textContent, reason);
  assert.ok(host.querySelector('.studio-slots[data-refused]'));
  await fire(empty, 'drop', data);
  assert.deepEqual(calls.files, []);
});

test('a file only another way takes names the way letting go switches to', async (t) => {
  const { host } = await mountSlots(t, {
    references: [picture('1')],
    fit: () => ({ fit: 'switch', way: 'm2v', label: 'Omni reference' }),
  });
  const data = transfer({ types: ['Files'], items: [{ kind: 'file', type: 'video/mp4', getAsFile: () => null }] });
  await fire(host.querySelector('.studio-slots'), 'dragover', data);
  assert.equal(host.querySelector('.studio-drop-note')?.textContent, 'Drop to switch to Omni reference');
  assert.equal(host.querySelector('.studio-ways button[data-next]')?.textContent, 'Omni reference');
});

test('Alt+Arrow moves a picture along its slots', async (t) => {
  const { host, calls } = await mountSlots(t, { choice: omni, references: [picture('1'), picture('2')] });
  const press = (label, key) =>
    act(async () =>
      host
        .querySelector(`[aria-label="Open image · ${label}"]`)
        .dispatchEvent(new window.KeyboardEvent('keydown', { key, altKey: true, bubbles: true }))
    );
  for (const slot of host.querySelectorAll('.studio-slot[draggable="true"]')) {
    assert.equal(slot.getAttribute('data-drag-handle'), '', 'a filled slot is a drag handle');
  }
  assert.equal(host.querySelectorAll('.studio-slot[draggable="true"]').length, 2);
  await press('Image 1', 'ArrowLeft');
  await press('Image 1', 'ArrowRight');
  assert.deepEqual(calls.move, [
    { from: { kind: 'image', index: 0 }, to: { kind: 'image', index: 1 }, position: 'after' },
  ]);
});

test('a recent file of a kind the model does not take is dimmed with the reason, and any can be forgotten', async (t) => {
  const still = { kind: 'image', item: picture('r') };
  const clip = { kind: 'video', item: { kind: 'video', mime: 'video/mp4', name: 'walk', assetId: 'v1', seconds: 4 } };
  const { host, calls } = await mountSlots(t, {
    references: [],
    recent: [still, clip],
    refusal: (input) => (input === 'video' ? 'This model does not take videos' : null),
  });
  const [stillPick, clipPick] = host.querySelectorAll('.studio-recent-pick');
  assert.equal(clipPick.getAttribute('aria-disabled'), 'true');
  assert.equal(clipPick.getAttribute('aria-label'), 'Recent video 1 · This model does not take videos');
  assert.equal(clipPick.draggable, false);
  assert.equal(clipPick.hasAttribute('data-drag-handle'), false);
  assert.equal(stillPick.getAttribute('data-drag-handle'), '');
  await act(async () => clipPick.click());
  await act(async () => stillPick.click());
  assert.deepEqual(calls.pick, [still]);
  await act(async () => host.querySelectorAll('.studio-recent-x')[1].click());
  assert.deepEqual(calls.forget, [clip]);
});

/** Drops `files` on a pane of `kind` whose model takes `controls`, holding `attachments`. */
async function dropFiles({ controls, kind }, attachments, files) {
  const state = { attachments, messages: [] };
  const actions = createStudioGenerationActions({
    activeModel: 'model',
    api: undefined,
    attachments,
    boardId: '',
    captureVideoPoster: async () => ({ url: PIXEL, duration: 1 }),
    controls,
    kind,
    lane: null,
    options: DEFAULT_STUDIO_OPTIONS,
    prompt: '',
    setAttachments: (update) => {
      state.attachments = typeof update === 'function' ? update(state.attachments) : update;
    },
    setError: () => {},
    setJobs: () => {},
    setOptions: () => {},
    showNotice: (message) => state.messages.push(message),
  });
  await actions.addDroppedFiles({ files, items: [], types: ['Files'], getData: () => '' });
  return state;
}

const LEFT_OUT = 'Some files skipped: slots full or unsupported type.';

test('dropped files hold a reload while they are read', async () => {
  const controls = { referenceModes: ['first_last_frame'], maxFrames: 1, maxReferences: 1 };
  assert.equal(hasUnsentInput(), false);
  const dropped = dropFiles({ controls, kind: 'video' }, EMPTY_STUDIO_ATTACHMENTS, [
    new window.File(['a'], 'a.png', { type: 'image/png' }),
  ]);
  assert.equal(hasUnsentInput(), true);
  assert.equal((await dropped).attachments.pictures.length, 1);
  assert.equal(hasUnsentInput(), false);
});

test('dropped copies are left out before the drop is cut to the model’s room', async () => {
  const controls = { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 };
  const drop = (attachments, files) => dropFiles({ controls, kind: 'video' }, attachments, files);
  const file = (text, name) => new window.File([text], name, { type: 'image/png' });
  const twice = await drop(EMPTY_STUDIO_ATTACHMENTS, [file('a', 'a.png'), file('a', 'a-copy.png'), file('b', 'b.png')]);
  assert.deepEqual(
    twice.attachments.pictures.map((entry) => entry && atob(entry.base64)),
    ['a', 'b']
  );
  assert.deepEqual(twice.messages, []);

  const ctx = studioSlotContext(controls, 'video', DEFAULT_STUDIO_OPTIONS);
  const shown = studioAttachmentsFrom([{ url: PIXEL, base64: btoa('a'), mime: 'image/png' }], [], ctx);
  const again = await drop(shown, [file('a', 'a.png'), file('b', 'b.png'), file('c', 'c.png')]);
  assert.deepEqual(
    again.attachments.pictures.map((entry) => entry && atob(entry.base64)),
    ['a', 'b']
  );
  assert.deepEqual(again.messages, ['Already attached.', LEFT_OUT]);
});

test('a dropped kind the model takes none of leaves out only itself, whatever its place in the drop', async () => {
  const pictureOnly = { controls: { maxReferences: 1 }, kind: 'image' };
  const clip = new window.File(['v'], 'walk.mp4', { type: 'video/mp4' });
  const still = new window.File(['a'], 'a.png', { type: 'image/png' });
  const dropped = await dropFiles(pictureOnly, EMPTY_STUDIO_ATTACHMENTS, [clip, still]);
  assert.deepEqual(
    dropped.attachments.pictures.map((entry) => entry && atob(entry.base64)),
    ['a']
  );
  assert.deepEqual(dropped.messages, [LEFT_OUT]);
});

test('files let go where the drop is stopped leave nothing behind for the next drag', async (t) => {
  const { host, calls } = await mountSlots(t, {
    references: [picture('1')],
    fit: (source) =>
      source.from === 'files' && source.inputs.includes('video')
        ? { fit: 'refuse', reason: 'No videos' }
        : { fit: 'here' },
  });
  const video = transfer({ types: ['Files'], items: [fileItem('video/mp4')] });
  await fire(host.querySelector('.studio-slots'), 'dragover', video);
  const elsewhere = document.createElement('div');
  elsewhere.addEventListener('drop', (event) => event.stopPropagation());
  document.body.append(elsewhere);
  t.after(() => elsewhere.remove());
  await fire(elsewhere, 'drop', video);

  const image = transfer({ types: ['Files'], items: [fileItem('image/png')] });
  await fire(emptySlot(host, 'Last frame'), 'dragover', image);
  assert.equal(image.dropEffect, 'copy');
  assert.equal(host.querySelector('.studio-drop-note'), null);
  await fire(emptySlot(host, 'Last frame'), 'drop', image);
  assert.deepEqual(calls.files, [{ kind: 'frame', role: 'last' }]);
});

test('files whose kind shows only once dropped can be aimed at a slot', async (t) => {
  const { host, calls } = await mountSlots(t, { references: [picture('1')] });
  const untyped = transfer({ types: ['Files'], items: [fileItem('')] });
  await fire(emptySlot(host, 'Last frame'), 'dragover', untyped);
  assert.ok(emptySlot(host, 'Last frame').closest('[data-target]'), 'the slot lights as taking it');
  await fire(emptySlot(host, 'Last frame'), 'drop', untyped);

  const projectFiles = transfer({ types: ['application/x-mixdog-project-paths'] });
  await fire(slotOf(host, 'First frame'), 'dragover', projectFiles);
  await fire(slotOf(host, 'First frame'), 'drop', projectFiles);
  assert.deepEqual(calls.files, [
    { kind: 'frame', role: 'last' },
    { kind: 'frame', role: 'first' },
  ]);
});

test('a work the slots have no room for is refused while dragged, and replaces a held one', async (t) => {
  const full = 'No room left for another reference image on this model. Remove one or switch models.';
  const asset = { id: 'w1', kind: 'image', mime: 'image/png', prompt: 'harbor' };
  const { host, calls } = await mountSlots(t, {
    references: [picture('1')],
    asset,
    fit: () => ({ fit: 'here', full }),
  });
  const data = transfer();
  await fire(host.querySelector('.tile'), 'dragstart', data);
  const empty = emptySlot(host, 'Last frame');
  const over = await fire(empty, 'dragover', data);
  assert.equal(over.defaultPrevented, false, 'nothing takes it where it would join');
  assert.equal(document.body.querySelector('.studio-drag-badge')?.dataset.tone, 'danger');
  assert.equal(host.querySelector('.studio-drop-note')?.textContent, full);
  assert.equal(host.querySelector('.studio-slot[data-target]'), null);

  const held = host.querySelector('[aria-label="Open image · First frame"]');
  await fire(held, 'dragover', data);
  assert.ok(slotOf(host, 'First frame').textContent.includes('Replace'));
  await fire(held, 'drop', data);
  assert.deepEqual(calls.asset, [{ asset, target: { kind: 'frame', role: 'first' } }]);
});

test('a slot dragged into another pane attaches a copy there and stays in its own pane', async (t) => {
  const a = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const b = await mountSlots(t, { references: [picture('3')] });
  const data = transfer();
  const from = slotOf(a.host, 'Last frame');
  await fire(from, 'dragstart', data);
  const place = emptySlot(b.host, 'Last frame');
  await fire(place, 'dragover', data);
  assert.ok(!document.body.textContent.includes('Release to remove'), 'the ghost does not say it leaves');
  assert.equal(document.body.querySelectorAll('.studio-drag-ghost').length, 1);
  await fire(place, 'drop', data);
  await fire(from, 'dragend', data);
  assert.deepEqual(b.calls.place, [
    { item: { kind: 'image', item: picture('2') }, target: { kind: 'frame', role: 'last' } },
  ]);
  assert.deepEqual(b.calls.move, []);
  assert.deepEqual(a.calls.remove, []);
  assert.deepEqual(a.calls.move, []);
});

test('a slot let go over another pane that refuses it stays in its own pane', async (t) => {
  const a = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const b = await mountSlots(t, {
    references: [picture('3'), picture('4')],
    fit: () => ({ fit: 'refuse', reason: 'This model does not take images' }),
  });
  const data = transfer();
  const from = slotOf(a.host, 'Last frame');
  await fire(from, 'dragstart', data);
  const place = b.host.querySelector('[aria-label="Open image · First frame"]');
  const over = await fire(place, 'dragover', data);
  assert.equal(over.defaultPrevented, false, 'nothing there takes it');
  assert.ok(!document.body.textContent.includes('Release to remove'));
  await fire(place, 'drop', data);
  await fire(from, 'dragend', data);
  assert.deepEqual(a.calls.remove, []);
  assert.deepEqual(b.calls.place, []);
});

test('a slot let go over another pane outside its slots stays in its own pane', async (t) => {
  const a = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const b = await mountSlots(t, { references: [picture('3')] });
  const data = transfer();
  const from = slotOf(a.host, 'Last frame');
  await fire(from, 'dragstart', data);
  const elsewhere = b.host.querySelector('.studio-root');
  const over = await fire(elsewhere, 'dragover', data);
  assert.equal(over.defaultPrevented, false, 'nothing there takes it');
  assert.ok(!document.body.textContent.includes('Release to remove'));
  await fire(elsewhere, 'drop', data);
  await fire(from, 'dragend', data);
  assert.deepEqual(a.calls.remove, []);
});

test('a slot let go anywhere another pane holds, outside its root too, stays in its own pane', async (t) => {
  const a = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const b = await mountSlots(t, { references: [picture('3')] });
  const data = transfer();
  const from = slotOf(a.host, 'Last frame');
  await fire(from, 'dragstart', data);
  // Where the other pane's session panel has room below its sections.
  await fire(b.host, 'dragover', data);
  assert.ok(!document.body.textContent.includes('Release to remove'));
  await fire(b.host, 'drop', data);
  await fire(from, 'dragend', data);
  assert.deepEqual(a.calls.remove, []);
});

test('another pane’s item that left the window is not taken for the next outside file', async (t) => {
  const a = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const b = await mountSlots(t, { references: [picture('3')] });
  const data = transfer();
  await fire(slotOf(a.host, 'Last frame'), 'dragstart', data);
  const place = emptySlot(b.host, 'Last frame');
  await fire(place, 'dragover', data);
  // Out of the window, where it ends with neither a drop nor a dragend reaching the panes.
  await fire(place, 'dragleave', data);
  const files = transfer({ types: ['Files'], items: [fileItem('image/png')] });
  await fire(place, 'dragover', files);
  await fire(place, 'drop', files);
  assert.deepEqual(b.calls.place, []);
  assert.deepEqual(b.calls.files, [{ kind: 'frame', role: 'last' }]);
});

test('the pane a work is dragged from says nothing of it while the pointer is over another pane', async (t) => {
  const asset = { id: 'w1', kind: 'video', mime: 'video/mp4', prompt: 'harbor' };
  const a = await mountSlots(t, {
    references: [picture('1')],
    asset,
    fit: () => ({ fit: 'refuse', reason: 'No videos here' }),
  });
  const b = await mountSlots(t, { references: [picture('2')] });
  const data = transfer();
  await fire(a.host.querySelector('.tile'), 'dragstart', data);
  await fire(a.host.querySelector('.studio-slots'), 'dragover', data);
  assert.equal(a.host.querySelector('.studio-drop-note')?.textContent, 'No videos here');
  await fire(b.host.querySelector('.studio-slots'), 'dragover', data);
  assert.equal(a.host.querySelector('.studio-drop-note'), null);
});

test('after a slot is dragged out and gone, the next drop on a slot attaches instead of moving slots', async (t) => {
  const recent = { kind: 'image', item: picture('r') };
  const { host, calls } = await mountSlots(t, {
    references: [picture('1'), picture('2')],
    recent: [recent],
    live: true,
  });
  const out = transfer();
  await fire(slotOf(host, 'Last frame'), 'dragstart', out);
  await fire(document.body, 'dragover', out);
  await fire(document.body, 'drop', out);
  // The removed slot has left the page, so its dragend never arrives.
  assert.equal(calls.remove.length, 1);
  assert.equal(host.querySelector('[data-reordering="true"]'), null, 'nothing stays dimmed');
  const data = transfer();
  await fire(host.querySelector('.studio-recent-pick'), 'dragstart', data);
  const first = host.querySelector('[aria-label="Open image · First frame"]');
  await fire(first, 'dragover', data);
  await fire(first, 'drop', data);
  assert.deepEqual(calls.move, []);
  assert.deepEqual(calls.place, [{ item: recent, target: { kind: 'frame', role: 'first' } }]);
});

test('after a dragged slot is gone, another pane takes outside files as files', async (t) => {
  const a = await mountSlots(t, { references: [picture('1'), picture('2')], live: true });
  const b = await mountSlots(t, { references: [picture('3')] });
  const out = transfer();
  await fire(slotOf(a.host, 'Last frame'), 'dragstart', out);
  await fire(document.body, 'dragover', out);
  await fire(document.body, 'drop', out);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const files = transfer({ types: ['Files'], items: [fileItem('image/png')] });
  const place = emptySlot(b.host, 'Last frame');
  await fire(place, 'dragover', files);
  await fire(place, 'drop', files);
  assert.deepEqual(b.calls.place, []);
  assert.deepEqual(b.calls.files, [{ kind: 'frame', role: 'last' }]);
});

test('a recent file dragged from the + menu ends its drag once let go, though it leaves the row', async (t) => {
  let done = 0;
  const recent = { kind: 'image', item: picture('r') };
  const { host } = await mountSlots(t, {
    references: [picture('1')],
    recent: [recent],
    onDragDone: () => {
      done += 1;
    },
  });
  const data = transfer();
  await fire(host.querySelector('.studio-recent-pick'), 'dragstart', data);
  const place = emptySlot(host, 'Last frame');
  await fire(place, 'dragover', data);
  await fire(place, 'drop', data);
  assert.equal(done, 1);
});

test('the cue of another pane lights only that pane’s slot', async (t) => {
  const a = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const b = await mountSlots(t, { references: [picture('3'), picture('4')] });
  const data = transfer();
  await fire(slotOf(a.host, 'First frame'), 'dragstart', data);
  await fire(b.host.querySelector('[aria-label="Open image · Last frame"]'), 'dragover', data);
  assert.equal(b.host.querySelector('.studio-slot[data-target]'), slotOf(b.host, 'Last frame'));
  assert.equal(a.host.querySelector('.studio-slot[data-target]'), null);
});

test('files over a slot that takes them light only that slot, and letting go leaves nothing lit', async (t) => {
  const { host, calls } = await mountSlots(t, { references: [picture('1')] });
  const image = transfer({ types: ['Files'], items: [fileItem('image/png')] });
  const root = host.querySelector('.studio-root');
  await fire(root, 'dragover', image);
  assert.equal(root.dataset.dropping, 'true', 'over the pane the files are taken');
  const place = emptySlot(host, 'Last frame');
  await fire(place, 'dragover', image);
  assert.equal(root.dataset.dropping, undefined, 'the slot alone is lit');
  await fire(place, 'drop', image);
  assert.deepEqual(calls.files, [{ kind: 'frame', role: 'last' }]);
  assert.equal(root.dataset.dropping, undefined);
});

test('a file dragged over one pane leaves another pane as it is', async (t) => {
  const fit = () => ({ fit: 'refuse', reason: 'No videos here' });
  const a = await mountSlots(t, { references: [picture('1')], fit });
  const b = await mountSlots(t, { references: [picture('2')], fit });
  const video = transfer({ types: ['Files'], items: [fileItem('video/mp4')] });
  // In from the window's edge, then over the first pane.
  await fire(document.body, 'dragover', video);
  await fire(a.host.querySelector('.studio-slots'), 'dragover', video);
  assert.equal(a.host.querySelector('.studio-drop-note')?.textContent, 'No videos here');
  assert.equal(b.host.querySelector('.studio-drop-note'), null);
  assert.equal(b.host.querySelector('.studio-slots[data-refused]'), null);
  await fire(b.host.querySelector('.studio-slots'), 'dragover', video);
  assert.equal(a.host.querySelector('.studio-drop-note'), null, 'the pane it left is as it was');
  assert.equal(b.host.querySelector('.studio-drop-note')?.textContent, 'No videos here');
});

test('an outside file drag is never taken for an item another pane started', async (t) => {
  const a = await mountSlots(t, { references: [picture('1'), picture('2')] });
  const b = await mountSlots(t, { references: [picture('3')] });
  // A drag whose source left the page and that ended outside the window: no drop or dragend reached the panes.
  await fire(slotOf(a.host, 'Last frame'), 'dragstart', transfer());
  const files = transfer({ types: ['Files'], items: [fileItem('image/png')] });
  const place = emptySlot(b.host, 'Last frame');
  await fire(place, 'dragover', files);
  await fire(place, 'drop', files);
  assert.deepEqual(b.calls.place, []);
  assert.deepEqual(b.calls.files, [{ kind: 'frame', role: 'last' }]);
});

test('files with no room left are refused beside the slots and still replace a held one', async (t) => {
  const full = 'No room left for another reference image on this model. Remove one or switch models.';
  const { host, calls } = await mountSlots(t, {
    references: [picture('1'), picture('2')],
    fit: () => ({ fit: 'here', full }),
  });
  const image = transfer({ types: ['Files'], items: [fileItem('image/png')] });
  const root = host.querySelector('.studio-root');
  await fire(root, 'dragover', image);
  assert.equal(image.dropEffect, 'none');
  assert.equal(root.dataset.dropping, undefined);
  assert.equal(host.querySelector('.studio-drop-note')?.textContent, full);
  const held = host.querySelector('[aria-label="Open image · First frame"]');
  await fire(held, 'dragover', image);
  assert.equal(image.dropEffect, 'copy');
  assert.ok(slotOf(host, 'First frame').textContent.includes('Replace'));
  await fire(held, 'drop', image);
  assert.deepEqual(calls.files, [{ kind: 'frame', role: 'first' }]);
});

test('the reorder mark leaves a sibling once the slot is dragged off it', async (t) => {
  const { host } = await mountSlots(t, { choice: omni, references: [picture('1'), picture('2')] });
  const data = transfer();
  await fire(slotOf(host, 'Image 1'), 'dragstart', data);
  await fire(host.querySelector('[aria-label="Open image · Image 2"]'), 'dragover', data);
  assert.ok(host.querySelector('[data-drop-position]'), 'the sibling shows where it lands');
  await fire(document.body, 'dragover', data);
  assert.ok(document.body.textContent.includes('Drop to remove'));
  assert.equal(host.querySelector('[data-drop-position]'), null);
});

test('with the session panel open, a refused file says why though the panel shows no references', async (t) => {
  const railHost = document.createElement('aside');
  document.body.append(railHost);
  const reason = 'Speech does not take images';
  function Harness() {
    const { hub } = useStudioDragHub({
      active: true,
      within: (node) => railHost.contains(node),
      fitOf: () => ({ fit: 'refuse', reason }),
      onPlace() {},
      onAsset() {},
      onFiles() {},
      onRemove() {},
    });
    return React.createElement(
      StudioSlotsProvider,
      { hub, workMenu: () => [] },
      React.createElement(StudioRail, {
        host: railHost,
        boards: [],
        boardId: '',
        onSelectBoard() {},
        modelEntries: [],
        lane: 'gemini',
        model: 'tts',
        onSelectModel() {},
        rows: [],
        slider: null,
        references: [],
        clips: [],
        room: { image: 0, video: 0, audio: 0 },
        ways: null,
        onAttach() {},
        recent: [],
        onAddRecent() {},
        onOpenReference: async () => {},
        onSlotMove() {},
        onSlotRemove() {},
        credits: null,
      })
    );
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    railHost.remove();
  });
  const image = transfer({ types: ['Files'], items: [fileItem('image/png')] });
  await fire(railHost.querySelector('.studio-rail'), 'dragover', image);
  assert.equal(railHost.querySelector('.studio-drop-note')?.textContent, reason);
});

test('a file whose type names nothing can be aimed at a slot, and the drop decides', async (t) => {
  const { host } = await mountSlots(t, {
    references: [picture('1')],
    fit: (source) => (source.from === 'files' && !source.unknown ? { fit: 'refuse', reason: 'no' } : { fit: 'here' }),
  });
  const data = transfer({ types: ['Files'], items: [fileItem('application/octet-stream')] });
  const over = await fire(emptySlot(host, 'Last frame'), 'dragover', data);
  assert.equal(over.defaultPrevented, true);
});

test('an item dragged out leaves from wherever it sits now, and nothing else does', () => {
  const [one, two, three] = [picture('1'), picture('2'), picture('3')];
  const state = { ...EMPTY_STUDIO_ATTACHMENTS, pictures: [one, two] };
  const dragged = { kind: 'image', item: two };
  assert.deepEqual(studioSlotHolding(state, { kind: 'image', index: 1 }, dragged), { kind: 'image', index: 1 });
  const shifted = { ...state, pictures: [three, one, two] };
  assert.deepEqual(studioSlotHolding(shifted, { kind: 'image', index: 1 }, dragged), { kind: 'image', index: 2 });
  assert.equal(studioSlotHolding({ ...state, pictures: [one] }, { kind: 'image', index: 1 }, dragged), null);
});

test('every attached clip opens a menu: a picked one opens in the app, a work offers its own items', async (t) => {
  const desktop = window.mixdogDesktop;
  window.mixdogDesktop = {
    ...desktop,
    stageAttachmentFile: async (_url, name) => ({ projectPath: 'C:/staged', relPath: name }),
  };
  t.after(() => {
    window.mixdogDesktop = desktop;
  });
  const opened = [];
  const picked = { kind: 'video', mime: 'video/webm;codecs=vp9', name: '', base64: 'AA==' };
  const work = { kind: 'video', mime: 'video/mp4', name: 'Harbor', assetId: 'w9' };
  const asked = [];
  const { host } = await mountSlots(t, {
    choice: omni,
    references: [],
    clips: [picked, work],
    openFile: (project, rel) => opened.push([project, rel]),
    workMenu: (clip) => {
      asked.push(clip);
      return [{ id: 'save', label: 'Save file as…', onSelect() {} }];
    },
  });
  const menuOn = async (slot) => {
    const event = new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 });
    await act(async () => host.querySelector(`[data-slot="${slot}"]`).dispatchEvent(event));
    return event.defaultPrevented;
  };
  assert.equal(await menuOn('video:0'), true);
  await act(async () => document.body.querySelector('[data-action-id="open-inside"]').click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.equal(opened.length, 1);
  assert.match(opened[0][1], /\.webm$/, 'named by the extension its preview is chosen by');

  assert.equal(await menuOn('video:1'), true);
  assert.deepEqual(asked, [work]);
  assert.ok(document.body.textContent.includes('Save file as…'));
});

test('a file’s extension ignores the parameters of its media type', () => {
  assert.equal(studioMediaExtension('audio/webm;codecs=opus', 'audio'), 'webm');
  assert.equal(studioMediaExtension('audio/mpeg; charset=binary', 'audio'), 'mp3');
});

test('the add slot of the session panel asks for a file without aiming at a slot', async (t) => {
  const asked = [];
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(StudioReferenceChips, {
        references: [],
        clips: [],
        onOpenReference: async () => {},
        onSlotMove() {},
        onSlotRemove() {},
        slots: { max: 4, addLabel: 'Add reference', onAttach: (...args) => asked.push(args) },
      })
    )
  );
  await act(async () => host.querySelector('.studio-ref-add').click());
  assert.deepEqual(asked, [[]]);
});

/** The composer inside a pane's drag hub, its recent files held by the harness; `setRecent` changes them. */
async function mountComposer(t, { fit = () => ({ fit: 'here' }), railTaken = false, references = [], recent = [] }) {
  let setRecentExternal;
  function Harness() {
    const [items, setItems] = React.useState(recent);
    setRecentExternal = setItems;
    const { hub } = useStudioDragHub({
      active: true,
      within: (node) => host.contains(node),
      fitOf: fit,
      onPlace() {},
      onAsset() {},
      onFiles() {},
      onRemove() {},
    });
    return React.createElement(
      StudioSlotsProvider,
      { hub, workMenu: () => [] },
      React.createElement(StudioComposer, {
        boardId: '',
        boards: [],
        dropping: false,
        fileInput: React.createRef(),
        kind: 'image',
        lane: 'lane',
        missing: false,
        model: 'model',
        modelEntries: [],
        price: { credits: null, cutout: false, pending: false, error: '' },
        prompt: '',
        promptRef: React.createRef(),
        railTaken,
        references,
        clips: [],
        room: { image: 4, video: 0, audio: 0 },
        ways: null,
        routeRows: [],
        slider: null,
        recent: items,
        onAddRecent() {},
        onForgetRecent: (entry) => setItems((current) => current.filter((item) => item !== entry)),
        onFiles: async () => {},
        onGenerate() {},
        onOpenReference: async () => {},
        onPromptChange() {},
        onSlotMove() {},
        onSlotRemove() {},
        onSelectBoard() {},
        onSelectModel() {},
      })
    );
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return { host, setRecent: (items) => act(async () => setRecentExternal(items)) };
}

test('the + menu closes with its last recent file and does not come back by itself', async (t) => {
  const first = { kind: 'image', item: picture('r1') };
  const { host, setRecent } = await mountComposer(t, { recent: [first] });
  const plus = host.querySelector('button.studio-attach');
  await act(async () => plus.click());
  assert.equal(plus.getAttribute('aria-expanded'), 'true');
  await act(async () => document.body.querySelector('.studio-recent-x').click());
  await setRecent([{ kind: 'image', item: picture('r2') }]);
  assert.equal(plus.getAttribute('aria-expanded'), 'false');
  assert.equal(document.body.querySelector('.studio-recent-x'), null);
});

test('the drop note shows once, under the slots of the composer or of the session panel', async (t) => {
  const fit = () => ({ fit: 'switch', way: 'm2v', label: 'Omni reference' });
  const video = () => transfer({ types: ['Files'], items: [fileItem('video/mp4')] });
  const own = await mountComposer(t, { fit, references: [picture('1')] });
  await fire(own.host.querySelector('.studio-composer'), 'dragover', video());
  const notes = own.host.querySelectorAll('.studio-drop-note');
  assert.equal(notes.length, 1);
  assert.ok(notes[0].previousElementSibling?.classList.contains('studio-refs'), 'under the slots');

  const panel = await mountComposer(t, { fit, references: [picture('1')], railTaken: true });
  await fire(panel.host.querySelector('.studio-composer'), 'dragover', video());
  assert.equal(panel.host.querySelectorAll('.studio-drop-note').length, 0);
});

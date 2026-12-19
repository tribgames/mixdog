import assert from 'node:assert/strict';
import test from 'node:test';

import { JSDOM } from 'jsdom';

const dom = new JSDOM('<!doctype html><html><body></body></html>', {
  url: 'https://mixdog.test/',
});
globalThis.window = dom.window;

const {
  _studioRecentQueueForTest,
  holdStudioAssetReferences,
  MAX_STUDIO_DRAFT_BASE64_CHARS,
  readStudioAssetMask,
  readStudioAssetReferences,
  readStudioDraftClips,
  readStudioDraftMetadata,
  readStudioDraftReferenceState,
  readStudioRoutePreference,
  forgetStudioRecent,
  readStudioRecent,
  rememberStudioRecent,
  removeStudioAssetReferences,
  writeStudioAssetMask,
  writeStudioAssetReferences,
  writeStudioDraftClips,
  writeStudioDraftMetadata,
  writeStudioDraftReferences,
  writeStudioRoutePreference,
} = await import('./studio-draft-cache.ts');
const { isRemoteContentSurface, purgeRemoteConversationCaches } = await import('./remote-conversation-privacy.ts');
const {
  EMPTY_STUDIO_ATTACHMENTS,
  studioAllAttachments,
  studioAttachmentsFrom,
  studioFitAttachments,
  studioMergeAttachments,
  studioSlotRemove,
} = await import('./studio-attachments.ts');

function memoryReferenceStore() {
  const values = new Map();
  return {
    values,
    async read(key) {
      return values.get(key);
    },
    async write(key, value) {
      values.set(key, structuredClone(value));
    },
    async remove(key) {
      values.delete(key);
    },
  };
}

test('the last Studio route, options, and prompt survive a metadata reload', () => {
  window.localStorage.clear();
  const draft = {
    kind: 'audio',
    laneId: 'gemini',
    model: 'gemini-2.5-flash-preview-tts',
    options: {
      aspectRatio: '16:9',
      resolution: '1080p',
      size: '2K',
      quality: 'high',
      background: 'transparent',
      thinking: 'high',
      audio: 'off',
      duration: 8,
      count: 3,
      referenceMode: 'm2v',
      format: 'webp',
      frames: 12,
      search: 'web',
      voice: 'Kore',
      videoOperation: 'extend',
    },
    prompt: 'A cave entrance glowing at dusk',
  };
  writeStudioDraftMetadata(draft);

  assert.deepEqual(readStudioDraftMetadata(), draft);
});

test('draft and per-asset reference images survive cache round trips independently', async () => {
  const store = memoryReferenceStore();
  const draft = [{ base64: 'ZHJhZnQ=', mime: 'image/png' }];
  const asset = [{ base64: 'YXNzZXQ=', mime: 'image/jpeg' }];

  await writeStudioDraftReferences(draft, store);
  await writeStudioAssetReferences('asset-1', asset, store);

  assert.deepEqual((await readStudioDraftReferenceState(store)).references, draft);
  assert.deepEqual(await readStudioAssetReferences('asset-1', store), asset);

  await removeStudioAssetReferences('asset-1', store);
  assert.deepEqual(await readStudioAssetReferences('asset-1', store), []);
  assert.deepEqual((await readStudioDraftReferenceState(store)).references, draft);
});

test('files used as references come back newest first, a file used again only once', async () => {
  const store = memoryReferenceStore();
  const picture = (name) => ({ kind: 'image', base64: btoa(name), mime: 'image/png' });
  const clip = { kind: 'video', mime: 'video/mp4', name: 'Harbor', assetId: 'asset-v1', seconds: 4 };
  const sound = { kind: 'audio', mime: 'audio/mpeg', name: 'theme.mp3', base64: 'YXVkaW8=', seconds: 12 };

  await rememberStudioRecent([picture('a'), clip], store);
  await rememberStudioRecent([sound, picture('a')], store);
  assert.deepEqual(await readStudioRecent(store), [sound, picture('a'), clip]);

  const batch = Array.from({ length: 9 }, (_, at) => picture(`p${at}`));
  const kept = await rememberStudioRecent(batch, store);
  assert.deepEqual(kept[0], batch[0], 'the files just used lead');
  assert.ok(!kept.some((file) => file.assetId === clip.assetId), 'the oldest file makes room');
  assert.deepEqual(await readStudioRecent(store), kept);
});

test('a forgotten recent file leaves the list and the rest keep their order', async () => {
  const store = memoryReferenceStore();
  const picture = (name) => ({ kind: 'image', base64: btoa(name), mime: 'image/png' });
  const clip = { kind: 'audio', mime: 'audio/mpeg', name: 'theme.mp3', assetId: 'asset-a1' };
  await rememberStudioRecent([picture('a'), clip, picture('b')], store);
  assert.deepEqual(await forgetStudioRecent({ ...clip, name: 'renamed' }, store), [picture('a'), picture('b')]);
  assert.deepEqual(await readStudioRecent(store), [picture('a'), picture('b')]);
});

test('the recent-files queue holds only that the last change ended, never its list, and callers still get it', async () => {
  const store = memoryReferenceStore();
  const file = { kind: 'image', base64: btoa('queued'), mime: 'image/png' };
  assert.deepEqual(await rememberStudioRecent([file], store), [file]);
  assert.equal(await _studioRecentQueueForTest(), undefined, 'the module-wide queue settles to nothing');
});

test('on a remote surface works keep their pictures in memory under one budget, oldest first, while the draft stays', async () => {
  assert.equal(isRemoteContentSurface(), true);
  const picture = (letter) => [
    { base64: letter.repeat(Math.ceil(MAX_STUDIO_DRAFT_BASE64_CHARS * 0.6)), mime: 'image/png' },
  ];
  await writeStudioDraftReferences(picture('D'));
  await writeStudioAssetReferences('remote-older', picture('A'));
  await writeStudioAssetReferences('remote-newer', picture('B'));
  assert.deepEqual(await readStudioAssetReferences('remote-older'), [], 'the oldest work makes room');
  assert.equal((await readStudioAssetReferences('remote-newer'))[0]?.base64[0], 'B');
  assert.equal((await readStudioDraftReferenceState()).references[0]?.base64[0], 'D', 'the draft is not evicted');
  await removeStudioAssetReferences('remote-newer');
  assert.deepEqual(await readStudioAssetReferences('remote-newer'), [], 'a deleted work leaves memory');
  await writeStudioDraftReferences([]);
});

test('on a remote surface the works open now, and a set larger than the budget, stay in memory while held', async () => {
  const filler = 'x'.repeat(Math.ceil(MAX_STUDIO_DRAFT_BASE64_CHARS * 0.6));
  const picture = (letter) => [{ base64: letter + filler, mime: 'image/png' }];
  const mask = 'data:image/png;base64,TUFTSw==';
  const releaseOpen = holdStudioAssetReferences('remote-open');
  await writeStudioAssetReferences('remote-open', picture('O'));
  await writeStudioAssetMask('remote-open', mask);
  await writeStudioAssetReferences('remote-later-1', picture('L'));
  await writeStudioAssetReferences('remote-later-2', picture('M'));
  assert.equal((await readStudioAssetReferences('remote-open'))[0]?.base64[0], 'O', 'the open work keeps its pictures');
  assert.equal(await readStudioAssetMask('remote-open'), mask, 'and its mask');
  assert.deepEqual(await readStudioAssetReferences('remote-later-1'), [], 'an older work not open makes room');
  releaseOpen();

  const releaseLarge = holdStudioAssetReferences('remote-large');
  await writeStudioAssetReferences('remote-large', [...picture('H'), ...picture('I')]);
  assert.equal((await readStudioAssetReferences('remote-large')).length, 2, 'a set over the budget is kept on arrival');
  await writeStudioAssetReferences('remote-after', picture('A'));
  assert.equal((await readStudioAssetReferences('remote-large')).length, 2, 'and stays while held');
  releaseLarge();
  for (const id of ['remote-open', 'remote-later-2', 'remote-large', 'remote-after'])
    await removeStudioAssetReferences(id);
});

test('on a remote surface the work written last is never taken by a trim, the work left open before it is', async () => {
  const filler = 'y'.repeat(Math.ceil(MAX_STUDIO_DRAFT_BASE64_CHARS * 0.6));
  const picture = (letter) => ({ base64: letter + filler, mime: 'image/png' });
  const mask = 'data:image/png;base64,TUFTSw==';
  // The viewer shows work A; work B, larger than the budget alone, is written; the viewer moves straight to B.
  const releaseA = holdStudioAssetReferences('nav-a');
  await writeStudioAssetReferences('nav-a', [picture('A')]);
  await writeStudioAssetReferences('nav-b', [picture('B'), picture('C')]);
  releaseA();
  const releaseB = holdStudioAssetReferences('nav-b');
  assert.equal((await readStudioAssetReferences('nav-b')).length, 2, 'the work being opened keeps its pictures');
  assert.deepEqual(await readStudioAssetReferences('nav-a'), [], 'the work left makes room');
  releaseB();

  // A work's mask written after its pictures belongs to the same work just written.
  await writeStudioAssetReferences('set-d', [picture('D'), picture('E')]);
  await writeStudioAssetMask('set-d', mask);
  assert.equal((await readStudioAssetReferences('set-d')).length, 2, 'its pictures stay with its mask');
  assert.equal(await readStudioAssetMask('set-d'), mask);
  assert.deepEqual(await readStudioAssetReferences('nav-b'), [], 'only the work written last is spared');
  await removeStudioAssetReferences('set-d');
});

test('pictures remembered before clips were kept still come back as recent', async () => {
  const store = memoryReferenceStore();
  store.values.set('recent', { version: 1, references: [{ base64: 'b2xk', mime: 'image/png' }] });
  assert.deepEqual(await readStudioRecent(store), [{ kind: 'image', base64: 'b2xk', mime: 'image/png' }]);
});

test('a draft and a finished run keep every picture the model took', async () => {
  const store = memoryReferenceStore();
  const pictures = Array.from({ length: 9 }, (_, at) => ({ base64: btoa(`p${at}`), mime: 'image/png' }));
  await writeStudioDraftReferences(pictures, store);
  await writeStudioAssetReferences('asset-9', pictures, store);
  assert.deepEqual(
    [(await readStudioDraftReferenceState(store)).references, await readStudioAssetReferences('asset-9', store)],
    [pictures, pictures]
  );
});

test('invalid cached image payloads are ignored instead of breaking Studio', async () => {
  const store = memoryReferenceStore();
  store.values.set('draft:latest', {
    references: [
      { base64: 'valid', mime: 'image/webp' },
      { base64: '', mime: 'image/png' },
      { base64: 'not-an-image', mime: 'text/plain' },
    ],
  });

  assert.deepEqual((await readStudioDraftReferenceState(store)).references, [{ base64: 'valid', mime: 'image/webp' }]);
});

test('per-kind routes survive a metadata reload', () => {
  window.localStorage.clear();
  const draft = {
    kind: 'video',
    laneId: 'dreamina',
    model: 'seedance-2',
    routes: {
      image: { laneId: 'gemini', model: 'imagen-4-ultra' },
      video: { laneId: 'dreamina', model: 'seedance-2' },
      audio: { laneId: 'gemini', model: 'gemini-tts' },
    },
    options: {
      aspectRatio: '16:9',
      resolution: '1080p',
      size: 'auto',
      quality: 'auto',
      background: 'auto',
      thinking: 'auto',
      audio: 'on',
      duration: 5,
      count: 1,
      referenceMode: 'first_last_frame',
      format: '',
      frames: 9,
      search: 'off',
      voice: '',
      videoOperation: '',
    },
    prompt: 'A quiet harbor',
  };
  writeStudioDraftMetadata(draft);

  assert.deepEqual(readStudioDraftMetadata(), draft);
});

test('Studio route preferences persist in localStorage across reload and startup cache purges', () => {
  window.localStorage.clear();
  const route = {
    kind: 'video',
    routes: {
      image: { laneId: 'gemini', model: 'imagen-4' },
      video: { laneId: 'dreamina', model: 'seedance-2-mini' },
    },
  };
  writeStudioRoutePreference(route);
  assert.ok(window.localStorage.length > 0, 'route preference is stored in localStorage even on http/https');

  purgeRemoteConversationCaches(window.localStorage, window.sessionStorage, undefined);
  assert.deepEqual(readStudioRoutePreference(), route, 'startup conversation cache purge keeps Studio route choices');
});

test('draft clips persist studio works by id and picked files within size bounds', async () => {
  const store = memoryReferenceStore();
  const studioVideo = {
    kind: 'video',
    mime: 'video/mp4',
    name: 'Harbor clip',
    assetId: 'asset-v1',
    poster: 'data:image/jpeg;base64,Zmlyc3Q=',
    seconds: 12,
  };
  const studioWithHttpPoster = {
    kind: 'video',
    mime: 'video/mp4',
    name: 'Ephemeral poster clip',
    assetId: 'asset-v2',
    poster: 'http://127.0.0.1:41234/media/asset-v2/thumb',
    seconds: 6,
  };
  const pickedAudio = {
    kind: 'audio',
    mime: 'audio/mpeg',
    name: 'theme.mp3',
    base64: 'YXVkaW8=',
    seconds: 42,
  };
  await writeStudioDraftClips([studioVideo, studioWithHttpPoster, pickedAudio], store);

  assert.deepEqual(await readStudioDraftClips(store), [
    studioVideo,
    { kind: 'video', mime: 'video/mp4', name: 'Ephemeral poster clip', assetId: 'asset-v2', seconds: 6 },
    pickedAudio,
  ]);

  store.values.set('draft:clips', {
    clips: [
      { kind: 'video', mime: 'image/png', name: 'wrong-mime', assetId: 'bad-1' },
      { kind: 'audio', mime: 'audio/wav', name: 'empty' },
      { kind: 'audio', mime: 'audio/wav', name: 'valid', base64: 'd2F2' },
      { kind: 'audio', mime: 'audio/wav', name: 'dup', base64: 'd2F2' },
    ],
  });
  assert.deepEqual(await readStudioDraftClips(store), [
    { kind: 'audio', mime: 'audio/wav', name: 'valid', base64: 'd2F2' },
  ]);

  await writeStudioDraftClips([], store);
  assert.deepEqual(await readStudioDraftClips(store), []);
});

test('draft reference state persists emptied slots and the work each picture came from across restarts', async () => {
  const store = memoryReferenceStore();
  await writeStudioDraftReferences(
    [
      { base64: 'bGFzdA==', mime: 'image/png', assetId: 'asset-last' },
      { base64: 'a2VwdA==', mime: 'image/png' },
    ],
    store,
    { frameLayout: { first: null, keyframes: [null], last: 'bGFzdA==' }, sourceEmptied: true }
  );
  const restored = await readStudioDraftReferenceState(store);
  assert.deepEqual(restored.references, [
    { base64: 'bGFzdA==', mime: 'image/png', assetId: 'asset-last' },
    { base64: 'a2VwdA==', mime: 'image/png' },
  ]);
  assert.deepEqual(restored.frameLayout, { first: null, keyframes: [null], last: 'bGFzdA==' });
  assert.equal(restored.sourceEmptied, true);
});

test('an emptied list slot stays empty through refits and draft restore, returning kept items only for new room', async () => {
  const pic = (id) => ({ base64: btoa(id), mime: 'image/png' });
  const vid = (id) => ({ kind: 'video', mime: 'video/mp4', name: id, assetId: id });
  const room2 = { room: { image: 2, video: 2, audio: 0 }, way: 'm2v', rework: false };
  const noRoom = { room: { image: 0, video: 0, audio: 0 }, way: '', rework: false };
  const room3 = { room: { image: 3, video: 3, audio: 0 }, way: 'm2v', rework: false };
  const snapshot = (state) => ({
    pics: state.pictures.map((p) => p?.base64),
    keptPics: state.keptPictures.map((p) => p.base64),
    vids: state.videos.map((v) => v.assetId),
    keptVids: state.keptVideos.map((v) => v.assetId),
  });

  let state = studioAttachmentsFrom(['p1', 'p2', 'p3', 'p4'].map(pic), ['v1', 'v2', 'v3', 'v4'].map(vid), room2);
  state = studioSlotRemove(state, room2, { kind: 'image', index: 1 }).state;
  state = studioSlotRemove(state, room2, { kind: 'video', index: 1 }).state;
  const expectedEmptied = {
    pics: [btoa('p1')],
    keptPics: [btoa('p3'), btoa('p4')],
    vids: ['v1'],
    keptVids: ['v3', 'v4'],
  };
  assert.deepEqual(snapshot(state), expectedEmptied);

  const sameRoom = studioFitAttachments(state, room2);
  assert.deepEqual(snapshot(sameRoom), expectedEmptied, 'same-room refit keeps emptied list slots empty');

  const throughZero = studioFitAttachments(studioFitAttachments(sameRoom, noRoom), room2);
  assert.deepEqual(snapshot(throughZero), expectedEmptied, 'refit through a zero-room model keeps emptied slots empty');

  const store = memoryReferenceStore();
  const held = studioAllAttachments(throughZero);
  await writeStudioDraftReferences(held.references, store, {
    frameLayout: throughZero.frameLayout,
    sourceEmptied: throughZero.sourceEmptied,
    arranged: throughZero.arranged,
  });
  await writeStudioDraftClips(held.clips, store);
  const savedState = await readStudioDraftReferenceState(store);
  const savedClips = await readStudioDraftClips(store);
  const restored = studioMergeAttachments(
    EMPTY_STUDIO_ATTACHMENTS,
    savedState.references,
    savedClips,
    room2,
    savedState
  );
  assert.deepEqual(snapshot(restored), expectedEmptied, 'draft save and restore keeps emptied list slots empty');

  const wider = studioFitAttachments(restored, room3);
  assert.deepEqual(
    snapshot(wider),
    {
      pics: [btoa('p1'), btoa('p3')],
      keptPics: [btoa('p4')],
      vids: ['v1', 'v3'],
      keptVids: ['v4'],
    },
    'kept items return only for room beyond what the model had at the user’s last arrangement'
  );
});

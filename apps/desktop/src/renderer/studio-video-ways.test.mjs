import assert from 'node:assert/strict';
import test from 'node:test';
import {
  EMPTY_STUDIO_ATTACHMENTS,
  studioAllAttachments,
  studioAttachmentsFrom,
  studioAttachmentsTakeOneMore,
  studioFitAttachments,
  studioKeptCount,
  studioMergeAttachments,
  studioShownAttachments,
  studioSlotAdd,
  studioSlotClearKept,
  studioSlotContext,
  studioSlotMove,
  studioSlotPut,
  studioSlotRemove,
  studioWayMissing,
} from './studio-attachments.ts';
import { studioFrameSlots } from './studio-frame-slots.ts';
import {
  requestOptions,
  studioPickWay,
  studioRestoredOptions,
  studioRoomSize,
  studioVideoWay,
  studioWayFor,
} from './studio-request-options.ts';
import { DEFAULT_STUDIO_OPTIONS } from './studio-support.ts';
import { studioWayLabel } from './studio-pane-support.tsx';

// Dreamina Seedance 2.0 as its catalog publishes it: a first and a last frame, or omni references.
const seedance = {
  referenceModes: ['first_last_frame', 'm2v'],
  maxFrames: 2,
  maxReferences: 9,
  maxVideoReferences: 3,
  maxAudioReferences: 3,
};
// Gemini Omni: frames or references, and an edit or an extension of one video.
const omni = {
  referenceModes: ['first_last_frame', 'references'],
  maxFrames: 2,
  maxReferences: 6,
  maxVideoReferences: 3,
  videoOperations: ['edit', 'extend'],
  extendRange: [3, 10],
  durationRange: [3, 15],
};
const video = (name) => ({ kind: 'video', mime: 'video/mp4', name });
const pic = (id) => ({ base64: id, mime: 'image/png', url: `data:image/png;base64,${id}` });
const clipAsset = (kind, id) => ({
  kind,
  mime: kind === 'video' ? 'video/mp4' : 'audio/mpeg',
  name: id,
  assetId: id,
});

test('a video run sends only what its way takes, and names the way', () => {
  const pictures = [pic('a'), pic('b'), pic('c')];
  const clips = [clipAsset('video', 'dance'), clipAsset('audio', 'song')];
  const sent = (options) => {
    const shown = studioShownAttachments(
      studioAttachmentsFrom(pictures, clips, studioSlotContext(seedance, 'video', options))
    );
    return {
      references: shown.references.map((entry) => entry.base64),
      clips: shown.clips,
      options: requestOptions(seedance, 'video', options),
    };
  };
  assert.deepEqual(
    sent(DEFAULT_STUDIO_OPTIONS),
    { references: ['a', 'b'], clips: [], options: { referenceMode: 'first_last_frame' } },
    'until a way is picked the model’s first one is used'
  );
  assert.deepEqual(sent(studioPickWay(DEFAULT_STUDIO_OPTIONS, seedance, 'm2v')), {
    references: ['a', 'b', 'c'],
    clips,
    options: { referenceMode: 'm2v' },
  });
});

test('an extension sends its one video with the seconds it adds, and waits for one', () => {
  const extend = studioPickWay({ ...DEFAULT_STUDIO_OPTIONS, duration: 12, referenceMode: 'references' }, omni, 'extend');
  const ctx = studioSlotContext(omni, 'video', extend);
  const withoutVideo = studioShownAttachments(studioAttachmentsFrom([pic('a')], [], ctx));
  assert.equal(studioWayMissing(omni, ctx.way, withoutVideo), true, 'no video to extend yet');
  const withVideos = studioShownAttachments(
    studioAttachmentsFrom([pic('a')], [clipAsset('video', 'first'), clipAsset('video', 'second')], ctx)
  );
  assert.deepEqual(
    { references: withVideos.references, clips: withVideos.clips.map((clip) => clip.assetId) },
    { references: [], clips: ['first'] }
  );
  assert.deepEqual(requestOptions(omni, 'video', extend), { videoOperation: 'extend', duration: 10 });
});

test('new frames go between the first and the last once both are pinned', () => {
  const addPictures = (initial, added, way, image) => {
    const ctx = { room: { image, video: 0, audio: 0 }, way, rework: false };
    const start = studioAttachmentsFrom(initial.map(pic), [], ctx);
    const next = studioSlotAdd(
      start,
      ctx,
      added.map((id) => ({ kind: 'image', item: pic(id) }))
    ).state;
    return next.pictures.map((entry) => entry?.base64);
  };
  assert.deepEqual(addPictures(['first'], ['last'], 'first_last_frame', 6), ['first', 'last']);
  assert.deepEqual(addPictures(['first', 'last'], ['k1', 'k2'], 'first_last_frame', 6), ['first', 'k1', 'k2', 'last']);
  assert.deepEqual(addPictures(['first', 'last'], ['k'], 'first_last_frame', 2), ['first', 'last']);
  assert.deepEqual(addPictures(['a', 'b'], ['c'], 'references', 3), ['a', 'b', 'c']);
});

test('a file the way in use cannot take moves to the first way that takes it', () => {
  const frames = { ...DEFAULT_STUDIO_OPTIONS, referenceMode: 'first_last_frame' };
  assert.equal(studioWayFor(seedance, 'video', frames, ['image']), 'first_last_frame');
  assert.equal(
    studioWayFor(seedance, 'video', frames, ['image', 'video']),
    'm2v',
    'files dropped together go where all fit'
  );
  assert.equal(studioWayFor(seedance, 'video', frames, ['video']), 'm2v');
  assert.equal(studioWayFor(omni, 'video', frames, ['video']), 'references', 'a video to follow before one to rework');
  const firstFrameOnly = { referenceModes: ['first_last_frame'], maxFrames: 1, maxReferences: 1 };
  assert.equal(studioWayFor(firstFrameOnly, 'video', frames, ['audio']), null);
});

test('replacing a rework source video keeps the old one for the other ways', () => {
  const extendCtx = studioSlotContext(omni, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, omni, 'extend'));
  const refsCtx = studioSlotContext(omni, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, omni, 'references'));
  let state = studioAttachmentsFrom([], [video('a'), video('b')], extendCtx);
  assert.deepEqual(
    [state.videos.map((clip) => clip.name), state.keptVideos.map((clip) => clip.name)],
    [['a'], ['b']]
  );
  state = studioSlotAdd(state, extendCtx, [{ kind: 'video', item: video('c') }]).state;
  assert.deepEqual(
    [state.videos.map((clip) => clip.name), state.keptVideos.map((clip) => clip.name)],
    [['c'], ['a', 'b']]
  );
  const inRefs = studioFitAttachments(state, refsCtx);
  assert.deepEqual(
    inRefs.videos.map((clip) => clip.name),
    ['c', 'a', 'b'],
    'the references way still receives the replaced source video'
  );
});

test('omni reference within a total sends and takes no more than that total', () => {
  const capped = { ...seedance, maxTotalReferences: 12 };
  const omniWay = studioPickWay(DEFAULT_STUDIO_OPTIONS, capped, 'm2v');
  const ctx = studioSlotContext(capped, 'video', omniWay);
  const pictures = Array.from({ length: 9 }, (_, at) => pic(`p${at}`));
  const held = [
    clipAsset('video', 'v1'),
    clipAsset('video', 'v2'),
    clipAsset('video', 'v3'),
    clipAsset('audio', 's1'),
  ];
  const state = studioAttachmentsFrom(pictures, held, ctx);
  const sent = studioShownAttachments(state);
  assert.equal(studioRoomSize(ctx.room), 12);
  assert.deepEqual([sent.references.length, sent.clips.map((clip) => clip.assetId)], [9, ['v1', 'v2', 'v3']]);
  assert.equal(studioAttachmentsTakeOneMore(capped, 'video', omniWay, 'audio', state), false);
});

test('a reused run comes back in its own way, not in a rework left from before', () => {
  const extending = studioPickWay({ ...DEFAULT_STUDIO_OPTIONS, referenceMode: 'references' }, omni, 'extend');
  const reused = studioRestoredOptions(extending, { referenceMode: 'first_last_frame', duration: 5 });
  assert.equal(studioVideoWay(omni, 'video', reused), 'first_last_frame');
});

test('a way that pins one frame is named for that frame alone', () => {
  const oneFrame = { referenceModes: ['first_last_frame', 'm2v'], maxFrames: 1, maxReferences: 7 };
  assert.deepEqual(
    [studioWayLabel(oneFrame, 'first_last_frame'), studioWayLabel(seedance, 'first_last_frame')],
    ['First frame', 'First and last frame']
  );
});

test('switching kind, model or way never drops attachments; hidden items stay kept and return', () => {
  const m2vCtx = studioSlotContext(seedance, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, seedance, 'm2v'));
  const framesCtx = studioSlotContext(seedance, 'video', DEFAULT_STUDIO_OPTIONS);
  const audioOnlyCtx = { room: { image: 0, video: 0, audio: 0 }, way: '', rework: false };

  let state = studioAttachmentsFrom(
    [pic('p1'), pic('p2'), pic('p3')],
    [clipAsset('video', 'v1'), clipAsset('audio', 'a1')],
    m2vCtx
  );
  assert.equal(studioKeptCount(state), 0);

  state = studioFitAttachments(state, framesCtx);
  assert.deepEqual(
    studioShownAttachments(state).references.map((p) => p.base64),
    ['p1', 'p2']
  );
  assert.equal(studioKeptCount(state), 3, 'p3, v1, a1 stay kept');

  state = studioFitAttachments(state, audioOnlyCtx);
  assert.equal(studioShownAttachments(state).count, 0);
  assert.equal(studioKeptCount(state), 5, 'nothing is lost when switching to a kind taking no attachments');

  state = studioFitAttachments(state, m2vCtx);
  assert.equal(studioKeptCount(state), 0);
  assert.deepEqual(
    [
      studioAllAttachments(state).references.map((p) => p.base64),
      studioAllAttachments(state).clips.map((c) => c.assetId),
    ],
    [
      ['p1', 'p2', 'p3'],
      ['v1', 'a1'],
    ]
  );
});

test('removing First frame leaves First empty and required, Last in place, and hidden items out of sight', () => {
  const framesCtx = studioSlotContext(seedance, 'video', DEFAULT_STUDIO_OPTIONS);
  const initial = studioAttachmentsFrom([pic('p1'), pic('p2'), pic('p3')], [clipAsset('video', 'v1')], framesCtx);
  const removed = studioSlotRemove(initial, framesCtx, { kind: 'frame', role: 'first' });
  assert.equal(removed.outcome, 'ok');
  assert.deepEqual(
    removed.state.pictures.map((p) => p?.base64 ?? null),
    [null, 'p2']
  );
  assert.equal(studioKeptCount(removed.state), 2, 'p3 and v1 do not pop into view on removal');
  const frames = studioFrameSlots(removed.state.pictures, seedance, framesCtx.room);
  assert.equal(frames.firstRequired, true);
  assert.equal(frames.valid, false);
  assert.equal(studioWayMissing(seedance, 'first_last_frame', { references: removed.state.pictures, clips: [] }), true);

  // Room counts only what is shown: adding a new picture fills the empty visible First slot.
  assert.equal(studioAttachmentsTakeOneMore(seedance, 'video', DEFAULT_STUDIO_OPTIONS, 'image', removed.state), true);
  const added = studioSlotAdd(removed.state, framesCtx, [{ kind: 'image', item: pic('p4') }]);
  assert.equal(added.added, 1);
  assert.deepEqual(
    added.state.pictures.map((p) => p?.base64 ?? null),
    ['p4', 'p2']
  );
  assert.equal(studioKeptCount(added.state), 2, 'kept items stay kept');
  assert.equal(studioWayMissing(seedance, 'first_last_frame', { references: added.state.pictures, clips: [] }), false);
});

test('slot operations put, swap frames on either half, reorder clips within type, reject duplicates, and clear kept', () => {
  const sixFrames = { referenceModes: ['first_last_frame'], maxFrames: 6, maxReferences: 6 };
  const frameCtx = studioSlotContext(sixFrames, 'video', DEFAULT_STUDIO_OPTIONS);
  let state = studioAttachmentsFrom([pic('p1'), pic('k1'), pic('k2'), pic('p2')], [], frameCtx);

  // Removing middle keyframe leaves it empty and required without sliding k2.
  state = studioSlotRemove(state, frameCtx, { kind: 'frame', role: 'keyframe', index: 0 }).state;
  assert.deepEqual(
    state.pictures.map((p) => p?.base64 ?? null),
    ['p1', null, 'k2', 'p2']
  );
  assert.deepEqual(studioFrameSlots(state.pictures, sixFrames, frameCtx.room).requiredKeyframes, [0]);

  // Put fills empty keyframe, then replaces filled Last.
  state = studioSlotPut(
    state,
    frameCtx,
    { kind: 'frame', role: 'keyframe', index: 0 },
    { kind: 'image', item: pic('k3') }
  ).state;
  state = studioSlotPut(state, frameCtx, { kind: 'frame', role: 'last' }, { kind: 'image', item: pic('p5') }).state;
  assert.deepEqual(
    state.pictures.map((p) => p?.base64 ?? null),
    ['p1', 'k3', 'k2', 'p5']
  );

  // Frame dropped on another frame swaps them regardless of before/after half.
  const swappedBefore = studioSlotMove(
    state,
    frameCtx,
    { kind: 'frame', role: 'first' },
    { kind: 'frame', role: 'last' },
    'before'
  );
  assert.deepEqual(
    swappedBefore.state.pictures.map((p) => p?.base64 ?? null),
    ['p5', 'k3', 'k2', 'p1']
  );
  const swappedAfter = studioSlotMove(
    swappedBefore.state,
    frameCtx,
    { kind: 'frame', role: 'first' },
    { kind: 'frame', role: 'last' },
    'after'
  );
  assert.deepEqual(
    swappedAfter.state.pictures.map((p) => p?.base64 ?? null),
    ['p1', 'k3', 'k2', 'p5']
  );

  // A picture or studio clip already shown is refused.
  const m2vCtx = studioSlotContext(seedance, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, seedance, 'm2v'));
  let m2v = studioAttachmentsFrom(
    [pic('p1')],
    [clipAsset('video', 'v1'), clipAsset('video', 'v2'), clipAsset('audio', 'a1'), clipAsset('audio', 'a2')],
    m2vCtx
  );
  assert.equal(
    studioSlotPut(m2v, m2vCtx, { kind: 'image', index: 1 }, { kind: 'image', item: pic('p1') }).outcome,
    'duplicate'
  );
  assert.equal(
    studioSlotPut(m2v, m2vCtx, { kind: 'video', index: 2 }, { kind: 'video', item: clipAsset('video', 'v1') }).outcome,
    'duplicate'
  );

  // Reorder clips within their own type; cross-type move is invalid.
  m2v = studioSlotMove(m2v, m2vCtx, { kind: 'video', index: 0 }, { kind: 'video', index: 1 }, 'after').state;
  m2v = studioSlotMove(m2v, m2vCtx, { kind: 'audio', index: 1 }, { kind: 'audio', index: 0 }, 'before').state;
  assert.deepEqual(
    [m2v.videos.map((c) => c.assetId), m2v.audios.map((c) => c.assetId)],
    [
      ['v2', 'v1'],
      ['a2', 'a1'],
    ]
  );
  assert.equal(
    studioSlotMove(m2v, m2vCtx, { kind: 'video', index: 0 }, { kind: 'audio', index: 0 }).outcome,
    'invalid'
  );

  // Clear kept drops only hidden items.
  const fitted = studioFitAttachments(m2v, studioSlotContext(seedance, 'video', DEFAULT_STUDIO_OPTIONS));
  assert.equal(studioKeptCount(fitted), 4);
  const cleared = studioSlotClearKept(fitted);
  assert.equal(studioKeptCount(cleared), 0);
  assert.deepEqual(
    cleared.pictures.map((p) => p?.base64),
    ['p1']
  );
  assert.equal(studioKeptCount(EMPTY_STUDIO_ATTACHMENTS), 0);
});

test('emptied frame slots and First/Keyframe/Last roles survive kind and frame-cap switches', () => {
  const pic = (id) => ({ base64: id, mime: 'image/png', url: `data:image/png;base64,${id}` });
  const twoFrameCtx = studioSlotContext(
    { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 },
    'video',
    DEFAULT_STUDIO_OPTIONS
  );
  const fiveFrameCtx = studioSlotContext(
    { referenceModes: ['first_last_frame'], maxFrames: 5, maxReferences: 5 },
    'video',
    DEFAULT_STUDIO_OPTIONS
  );
  const imageCtx = { room: { image: 5, video: 0, audio: 0 }, way: '', rework: false };

  // [null, B] with C kept stays [null, B] with C kept across Image -> Video.
  let state = studioAttachmentsFrom([pic('a'), pic('b'), pic('c')], [], twoFrameCtx);
  state = studioSlotRemove(state, twoFrameCtx, { kind: 'frame', role: 'first' }).state;
  const inImage = studioFitAttachments(state, imageCtx);
  assert.deepEqual(
    inImage.pictures.map((entry) => entry?.base64),
    ['b', 'c']
  );
  const backInVideo = studioFitAttachments(inImage, twoFrameCtx);
  assert.deepEqual(
    backInVideo.pictures.map((entry) => entry?.base64 ?? null),
    [null, 'b']
  );
  assert.deepEqual(
    backInVideo.keptPictures.map((entry) => entry.base64),
    ['c']
  );

  // [First, Keyframe, Last] on a 2-frame model keeps First and Last (the keyframe is kept) and restores on 5-frame.
  const threeFrames = studioAttachmentsFrom([pic('first'), pic('kf1'), pic('last')], [], fiveFrameCtx);
  const narrowed = studioFitAttachments(threeFrames, twoFrameCtx);
  assert.deepEqual(
    narrowed.pictures.map((entry) => entry?.base64 ?? null),
    ['first', 'last']
  );
  assert.deepEqual(
    narrowed.keptPictures.map((entry) => entry.base64),
    ['kf1']
  );
  const widened = studioFitAttachments(narrowed, fiveFrameCtx);
  assert.deepEqual(
    widened.pictures.map((entry) => entry?.base64 ?? null),
    ['first', 'kf1', 'last']
  );
});

const framesOf = (maxFrames) =>
  studioSlotContext(
    { referenceModes: ['first_last_frame'], maxFrames, maxReferences: maxFrames },
    'video',
    DEFAULT_STUDIO_OPTIONS
  );
const shownIds = (state) => state.pictures.map((entry) => entry?.base64 ?? null);
const keptIds = (state) => state.keptPictures.map((entry) => entry.base64);
const restart = (state, context) => {
  const held = studioAllAttachments(state);
  return studioMergeAttachments(EMPTY_STUDIO_ATTACHMENTS, held.references, held.clips, context, {
    frameLayout: state.frameLayout,
    sourceEmptied: state.sourceEmptied,
  });
};

test('a slot the user emptied stays empty across switches and restarts until the user fills it', () => {
  const imageCtx = { room: { image: 5, video: 0, audio: 0 }, way: '', rework: false };
  const pairCtx = framesOf(2);
  let pair = studioAttachmentsFrom([pic('a'), pic('b'), pic('c')], [], pairCtx);
  pair = studioSlotRemove(pair, pairCtx, { kind: 'frame', role: 'last' }).state;
  const pairBack = restart(studioFitAttachments(studioFitAttachments(pair, imageCtx), pairCtx), pairCtx);
  assert.deepEqual([shownIds(pairBack), keptIds(pairBack)], [['a'], ['c']], 'the kept picture is never sent as Last');
  const refilled = studioSlotAdd(pairBack, pairCtx, [{ kind: 'image', item: pic('c') }]);
  assert.deepEqual(
    [refilled.added, shownIds(refilled.state), keptIds(refilled.state)],
    [1, ['a', 'c'], []],
    'adding the kept picture again fills the emptied slot'
  );

  const fourCtx = framesOf(4);
  let four = studioAttachmentsFrom(['a', 'b', 'c', 'd', 'e'].map(pic), [], fourCtx);
  four = studioSlotRemove(four, fourCtx, { kind: 'frame', role: 'keyframe', index: 0 }).state;
  four = studioSlotRemove(four, fourCtx, { kind: 'frame', role: 'keyframe', index: 1 }).state;
  const fourBack = restart(studioFitAttachments(studioFitAttachments(four, imageCtx), fourCtx), fourCtx);
  assert.deepEqual([shownIds(fourBack), keptIds(fourBack)], [['a', 'd'], ['e']]);

  const extendCtx = studioSlotContext(omni, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, omni, 'extend'));
  const refsCtx = studioSlotContext(omni, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, omni, 'references'));
  let rework = studioAttachmentsFrom([], [clipAsset('video', 'v1'), clipAsset('video', 'v2')], extendCtx);
  rework = studioSlotRemove(rework, extendCtx, { kind: 'video', index: 0 }).state;
  const reworkBack = restart(studioFitAttachments(studioFitAttachments(rework, refsCtx), extendCtx), extendCtx);
  assert.deepEqual(
    [reworkBack.videos.map((clip) => clip.assetId), reworkBack.keptVideos.map((clip) => clip.assetId)],
    [[], ['v2']]
  );
  assert.equal(
    studioWayMissing(omni, 'extend', { references: reworkBack.pictures, clips: reworkBack.videos }),
    true,
    'the run still waits for its source video'
  );
});

test('slots never filled take held pictures once the room shows them', () => {
  const sixCtx = framesOf(6);
  const imageCtx = { room: { image: 6, video: 0, audio: 0 }, way: '', rework: false };
  const placed = studioAttachmentsFrom([pic('first'), pic('k1'), pic('last')], [], sixCtx);
  const inImage = studioSlotAdd(studioFitAttachments(placed, imageCtx), imageCtx, [{ kind: 'image', item: pic('c') }]);
  const back = studioFitAttachments(inImage.state, sixCtx);
  assert.deepEqual(shownIds(back), ['first', 'k1', 'c', 'last']);
  assert.equal(studioKeptCount(back), 0);
});

test('a draft restored after early attachments keeps its frame places and takes them as fresh adds', () => {
  const framesCtx = studioSlotContext(seedance, 'video', DEFAULT_STUDIO_OPTIONS);
  const m2vCtx = studioSlotContext(seedance, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, seedance, 'm2v'));
  let saved = studioAttachmentsFrom([pic('a'), pic('b'), pic('c')], [], framesCtx);
  saved = studioSlotRemove(saved, framesCtx, { kind: 'frame', role: 'first' }).state;
  const held = studioAllAttachments(saved);
  const early = studioSlotAdd(EMPTY_STUDIO_ATTACHMENTS, m2vCtx, [{ kind: 'video', item: clipAsset('video', 'v1') }]);
  const merged = studioMergeAttachments(early.state, held.references, held.clips, m2vCtx, {
    frameLayout: saved.frameLayout,
  });
  assert.deepEqual(
    merged.videos.map((clip) => clip.assetId),
    ['v1']
  );
  const frames = studioFitAttachments(merged, framesCtx);
  assert.deepEqual([shownIds(frames), keptIds(frames)], [[null, 'b'], ['c']]);
});

test('an emptied First frame or Extend source keeps its emptied mark after the last attachment is removed', () => {
  const framesCtx = framesOf(2);
  const imageCtx = { room: { image: 5, video: 0, audio: 0 }, way: '', rework: false };
  let frames = studioAttachmentsFrom([pic('a')], [], framesCtx);
  frames = studioSlotRemove(frames, framesCtx, { kind: 'frame', role: 'first' }).state;
  let withNewPic = studioFitAttachments(frames, imageCtx);
  withNewPic = studioSlotAdd(withNewPic, imageCtx, [{ kind: 'image', item: pic('b') }]).state;
  const backFrames = studioFitAttachments(withNewPic, framesCtx);
  assert.deepEqual(
    [shownIds(backFrames), keptIds(backFrames)],
    [[], ['b']],
    'removing the last picture keeps First frame emptied so kept pictures do not refill it'
  );
  const filledFirst = studioSlotAdd(backFrames, framesCtx, [{ kind: 'image', item: pic('b') }]);
  assert.deepEqual([filledFirst.added, shownIds(filledFirst.state), keptIds(filledFirst.state)], [1, ['b'], []]);

  const extendCtx = studioSlotContext(omni, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, omni, 'extend'));
  const refsCtx = studioSlotContext(omni, 'video', studioPickWay(DEFAULT_STUDIO_OPTIONS, omni, 'references'));
  let rework = studioAttachmentsFrom([], [clipAsset('video', 'v1')], extendCtx);
  rework = studioSlotRemove(rework, extendCtx, { kind: 'video', index: 0 }).state;
  let withNewVid = studioFitAttachments(rework, refsCtx);
  withNewVid = studioSlotAdd(withNewVid, refsCtx, [{ kind: 'video', item: clipAsset('video', 'v2') }]).state;
  const backExtend = studioFitAttachments(withNewVid, extendCtx);
  assert.deepEqual(
    [backExtend.videos.map((clip) => clip.assetId), backExtend.keptVideos.map((clip) => clip.assetId)],
    [[], ['v2']],
    'removing the last video keeps the Extend source emptied so kept videos do not refill it'
  );
  const extendAfterRestart = restart(backExtend, extendCtx);
  assert.deepEqual(
    [extendAfterRestart.videos.map((clip) => clip.assetId), extendAfterRestart.keptVideos.map((clip) => clip.assetId)],
    [[], ['v2']]
  );
  const filledExtend = studioSlotAdd(extendAfterRestart, extendCtx, [{ kind: 'video', item: clipAsset('video', 'v2') }]);
  assert.deepEqual(
    [
      filledExtend.added,
      filledExtend.state.videos.map((clip) => clip.assetId),
      filledExtend.state.keptVideos.map((clip) => clip.assetId),
    ],
    [1, ['v2'], []]
  );
  const roundTrip = studioFitAttachments(studioFitAttachments(filledExtend.state, refsCtx), extendCtx);
  assert.deepEqual(
    [roundTrip.videos.map((clip) => clip.assetId), roundTrip.keptVideos.map((clip) => clip.assetId)],
    [['v2'], []],
    'putting a video into Extend clears the emptied mark'
  );
});

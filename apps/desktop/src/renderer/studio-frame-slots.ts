import type { MediaControls, StudioRoom } from './studio-support';

/** A picture with base64 content identity. */
export interface StudioPictureLike {
  base64: string;
}

/** Remembered frame slots by picture base64 key. `null` is a slot the user emptied, which held pictures never
 *  refill; an absent `first` or `last`, or a keyframe past the list's end, was never filled and takes a held
 *  picture once the room shows it. */
export interface StudioFrameLayout {
  first?: string | null;
  keyframes: (string | null)[];
  last?: string | null;
}

export type StudioFrameSlot =
  | { kind: 'frame'; role: 'first' }
  | { kind: 'frame'; role: 'last' }
  | { kind: 'frame'; role: 'keyframe'; index: number };

/** The pinned-frame slots read from `pictures`, and which empty slots must be filled before Generate runs. */
export interface StudioFrameSlots<R = unknown> {
  first: R | null;
  keyframes: (R | null)[];
  last: R | null;
  firstRequired: boolean;
  lastRequired: boolean;
  requiredKeyframes: number[];
  canAddKeyframe: boolean;
  valid: boolean;
}

export function decomposeFrameSlots<R>(pictures: readonly (R | null)[]): {
  first: R | null;
  keyframes: (R | null)[];
  last: R | null;
} {
  if (!pictures.length) return { first: null, keyframes: [], last: null };
  if (pictures.length === 1) return { first: pictures[0] ?? null, keyframes: [], last: null };
  return {
    first: pictures[0] ?? null,
    keyframes: pictures.slice(1, -1).map((item) => item ?? null),
    last: pictures[pictures.length - 1] ?? null,
  };
}

export function packFrameSlots<R>(first: R | null, keyframes: readonly (R | null)[], last: R | null): (R | null)[] {
  const trimmed = [...keyframes];
  while (trimmed.length > 0 && trimmed[trimmed.length - 1] === null) trimmed.pop();
  if (trimmed.length > 0) return [first, ...trimmed, last];
  if (last !== null) return [first, last];
  if (first !== null) return [first];
  return [];
}

/** Frame slots and validity for `first_last_frame`: an empty First before Last, an empty Last after
 *  keyframes, or an empty keyframe before a later keyframe cannot be sent as shown. */
export function studioFrameSlots<R>(
  pictures: readonly (R | null)[],
  controls: Pick<MediaControls, 'minReferences'>,
  room: Pick<StudioRoom, 'image'>
): StudioFrameSlots<R> {
  const maxFrames = Math.max(0, room.image);
  const minRefs = controls.minReferences ?? 0;
  if (maxFrames === 0) {
    return {
      first: null,
      keyframes: [],
      last: null,
      firstRequired: false,
      lastRequired: false,
      requiredKeyframes: [],
      canAddKeyframe: false,
      valid: minRefs === 0,
    };
  }
  if (maxFrames === 1) {
    const first = pictures[0] ?? null;
    const firstRequired = !first && minRefs > 0;
    return {
      first,
      keyframes: [],
      last: null,
      firstRequired,
      lastRequired: false,
      requiredKeyframes: [],
      canAddKeyframe: false,
      valid: !firstRequired && (first ? 1 : 0) >= minRefs,
    };
  }
  const { first, keyframes, last } = decomposeFrameSlots(pictures.slice(0, maxFrames));
  const shownKeyframes = maxFrames === 2 ? [] : keyframes;
  const hasKeyframes = shownKeyframes.some((entry) => entry !== null);
  const firstRequired = first === null && (minRefs > 0 || last !== null || hasKeyframes);
  const lastRequired = last === null && (hasKeyframes || minRefs >= 2);
  const requiredKeyframes = shownKeyframes.flatMap((entry, index) => (entry === null ? [index] : []));
  const filled =
    (first !== null ? 1 : 0) + (last !== null ? 1 : 0) + shownKeyframes.filter((entry) => entry !== null).length;
  const canAddKeyframe = maxFrames > 2 && (last !== null || hasKeyframes) && 2 + shownKeyframes.length < maxFrames;
  const valid = !firstRequired && !lastRequired && requiredKeyframes.length === 0 && filled >= minRefs;
  return {
    first,
    keyframes: shownKeyframes,
    last,
    firstRequired,
    lastRequired,
    requiredKeyframes,
    canAddKeyframe,
    valid,
  };
}

function frameLayoutOf(
  first: string | null | undefined,
  keyframes: (string | null)[],
  last: string | null | undefined
): StudioFrameLayout | undefined {
  if (first === undefined && last === undefined && !keyframes.length) return undefined;
  return {
    ...(first !== undefined ? { first } : {}),
    keyframes,
    ...(last !== undefined ? { last } : {}),
  };
}

function heldPictureKeys<R extends StudioPictureLike>(held: readonly (R | null)[]): Set<string> {
  const keys = new Set<string>();
  for (const picture of held) {
    if (picture?.base64) keys.add(picture.base64);
  }
  return keys;
}

/** The layout `pictures` shows, where a `null` inside the shown slots is a slot the user emptied. */
export function layoutFromPictures<R extends StudioPictureLike>(
  pictures: readonly (R | null)[]
): StudioFrameLayout | undefined {
  if (!pictures.some((entry) => entry !== null)) return undefined;
  const { first, keyframes, last } = decomposeFrameSlots(pictures);
  return frameLayoutOf(
    first?.base64 ?? null,
    keyframes.map((entry) => entry?.base64 ?? null),
    pictures.length > 1 ? (last?.base64 ?? null) : undefined
  );
}

/** `layout` against the pictures still held: a slot whose picture is gone stays emptied, the last one's too. */
export function pruneFrameLayout<R extends StudioPictureLike>(
  layout: StudioFrameLayout | undefined,
  heldPictures: readonly (R | null)[]
): StudioFrameLayout | undefined {
  if (!layout) return undefined;
  const keys = heldPictureKeys(heldPictures);
  const keep = (key: string | null): string | null => (key !== null && keys.has(key) ? key : null);
  return frameLayoutOf(
    layout.first === undefined ? undefined : keep(layout.first),
    layout.keyframes.map(keep),
    layout.last === undefined ? undefined : keep(layout.last)
  );
}

/** The layout once a room of `maxFrames` shows `frames`: a shown picture takes its slot, a slot keeps a
 *  picture still held and shown nowhere else, and a slot whose picture was removed or moved stays emptied. */
export function mergeFrameLayout<R extends StudioPictureLike>(
  prev: StudioFrameLayout | undefined,
  frames: { first: R | null; keyframes: readonly (R | null)[]; last: R | null },
  maxFrames: number,
  held: readonly (R | null)[]
): StudioFrameLayout | undefined {
  const keys = heldPictureKeys(held);
  const shownKeyframes = Math.min(frames.keyframes.length, Math.max(0, maxFrames - 2));
  const placed = new Set<string>();
  if (maxFrames >= 1 && frames.first) placed.add(frames.first.base64);
  if (maxFrames >= 2 && frames.last) placed.add(frames.last.base64);
  for (const entry of frames.keyframes.slice(0, shownKeyframes)) {
    if (entry) placed.add(entry.base64);
  }
  const kept = (before: string | null | undefined): string | null | undefined => {
    if (before === undefined) return undefined;
    return before !== null && keys.has(before) && !placed.has(before) ? before : null;
  };
  const prevKeyframes = prev?.keyframes ?? [];
  const keyframes: (string | null)[] = [];
  for (let index = 0; index < Math.max(prevKeyframes.length, shownKeyframes); index += 1) {
    const shown = index < shownKeyframes ? frames.keyframes[index] : null;
    keyframes.push(shown ? shown.base64 : (kept(prevKeyframes[index]) ?? null));
  }
  const first = maxFrames >= 1 && frames.first ? frames.first.base64 : kept(prev?.first);
  const last = maxFrames >= 2 && frames.last ? frames.last.base64 : kept(prev?.last);
  return frameLayoutOf(first, keyframes, last);
}

export function projectFramePictures<R extends StudioPictureLike>(
  allPictures: readonly R[],
  cap: number,
  savedLayout: StudioFrameLayout | undefined
): { pictures: (R | null)[]; keptPictures: R[]; frameLayout: StudioFrameLayout | undefined } {
  const layout = pruneFrameLayout(savedLayout, allPictures);
  if (cap <= 0) {
    return { pictures: [], keptPictures: [...allPictures], frameLayout: layout };
  }
  if (!layout) {
    const shown = allPictures.slice(0, cap);
    return { pictures: shown, keptPictures: allPictures.slice(cap), frameLayout: layoutFromPictures(shown) };
  }
  const byKey = new Map(allPictures.map((picture) => [picture.base64, picture]));
  const used = new Set<string>();
  const place = (key: string | null | undefined): R | null => {
    const picture = key ? byKey.get(key) : undefined;
    if (!picture || used.has(picture.base64)) return null;
    used.add(picture.base64);
    return picture;
  };
  let first = place(layout.first);
  let last = cap >= 2 ? place(layout.last) : null;
  const keyframes = cap > 2 ? layout.keyframes.slice(0, cap - 2).map((key) => place(key)) : [];
  // Slots never filled take held pictures in the order an add fills them; an emptied slot stays empty.
  const rest = allPictures.filter((picture) => !used.has(picture.base64));
  const next = (): R | null => {
    if (used.size >= cap) return null;
    const picture = rest.shift() ?? null;
    if (picture) used.add(picture.base64);
    return picture;
  };
  if (layout.first === undefined) first = next();
  if (cap >= 2 && layout.last === undefined && first !== null) last = next();
  // Keyframes the user emptied at the end mean no more keyframes, so held pictures add none after them.
  if (cap > 2 && last !== null && layout.keyframes[layout.keyframes.length - 1] !== null) {
    while (keyframes.length < cap - 2) {
      const picture = next();
      if (!picture) break;
      keyframes.push(picture);
    }
  }
  return {
    pictures: packFrameSlots(first, keyframes, last),
    keptPictures: allPictures.filter((picture) => !used.has(picture.base64)),
    frameLayout: mergeFrameLayout(layout, { first, keyframes, last }, cap, allPictures),
  };
}

export function validFrameTarget(target: StudioFrameSlot, maxFrames: number, keyframeCount: number): boolean {
  if (target.role === 'first') return maxFrames >= 1;
  if (target.role === 'last') return maxFrames >= 2;
  return (
    maxFrames > 2 &&
    Number.isInteger(target.index) &&
    target.index >= 0 &&
    target.index < maxFrames - 2 &&
    target.index <= keyframeCount
  );
}

export function readFrameSlot<R>(
  frames: { first: R | null; keyframes: (R | null)[]; last: R | null },
  target: StudioFrameSlot
): R | null {
  if (target.role === 'first') return frames.first;
  if (target.role === 'last') return frames.last;
  return frames.keyframes[target.index] ?? null;
}

export function writeFrameSlot<R>(
  frames: { first: R | null; keyframes: (R | null)[]; last: R | null },
  target: StudioFrameSlot,
  value: R | null
): { first: R | null; keyframes: (R | null)[]; last: R | null } {
  if (target.role === 'first') return { ...frames, first: value };
  if (target.role === 'last') return { ...frames, last: value };
  const keyframes = [...frames.keyframes];
  while (keyframes.length < target.index) keyframes.push(null);
  keyframes[target.index] = value;
  return { ...frames, keyframes };
}

export function sameFrameTarget(a: StudioFrameSlot, b: StudioFrameSlot): boolean {
  if (a.role !== b.role) return false;
  return a.role !== 'keyframe' || b.role !== 'keyframe' || a.index === b.index;
}

/** `layout` with `incoming` taking the frame slot of the picture it replaced in a list, so it keeps that place. */
export function replaceFrameLayoutKey<R extends StudioPictureLike>(
  layout: StudioFrameLayout | undefined,
  replaced: R | null | undefined,
  incoming: R,
  held: readonly (R | null)[]
): StudioFrameLayout | undefined {
  if (!layout || !replaced) return pruneFrameLayout(layout, held);
  const swap = (key: string | null): string | null => {
    if (key === replaced.base64) return incoming.base64;
    return key === incoming.base64 ? null : key;
  };
  const swapped = frameLayoutOf(
    layout.first === undefined ? undefined : swap(layout.first),
    layout.keyframes.map(swap),
    layout.last === undefined ? undefined : swap(layout.last)
  );
  return pruneFrameLayout(swapped, held);
}

/** Next open frame slot to land a newly added picture: First, then any empty keyframe, then Last, then a
 *  new keyframe before Last. */
export function nextFrameTarget<R extends StudioPictureLike>(
  pictures: readonly (R | null)[],
  maxFrames: number
): StudioFrameSlot | null {
  if (maxFrames <= 0) return null;
  const frames = decomposeFrameSlots(pictures);
  if (frames.first === null) return { kind: 'frame', role: 'first' };
  const emptyKeyframe = frames.keyframes.indexOf(null);
  if (emptyKeyframe >= 0) return { kind: 'frame', role: 'keyframe', index: emptyKeyframe };
  if (maxFrames >= 2 && frames.last === null) return { kind: 'frame', role: 'last' };
  if (maxFrames > 2 && 2 + frames.keyframes.length < maxFrames) {
    return { kind: 'frame', role: 'keyframe', index: frames.keyframes.length };
  }
  return null;
}

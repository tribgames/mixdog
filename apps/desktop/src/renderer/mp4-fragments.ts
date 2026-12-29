// An MP4 file as a page can play it while it is still coming: MediaSource takes only a fragmented one, so the file's own index is
// read first and each stretch of samples is wrapped in a fragment as its bytes come. Nothing is encoded again.
import type { PageMediaStream } from '../shared/visualize';
import { type MediaBytes, rawMediaStream } from './remote-media-stream';

const HEAD_BYTES = 256 * 1024;
const INDEX_MAX_BYTES = 32 * 1024 * 1024;
const TOP_BOXES_MAX = 64;
const SAMPLES_MAX = 4_000_000;
/** The first fragments are short, so the first picture shows early; the later ones make fewer round trips. */
const FIRST_FRAGMENT_BYTES = 192 * 1024;
const FRAGMENT_BYTES = 768 * 1024;
/** How far (seconds) a track may start from the movie's start, or its edit end before its own end: less than a player waits for. */
const EDGE_SECONDS = 0.15;
const SYNC_FLAGS = 0x02000000;
const DEPENDENT_FLAGS = 0x01010000;
/** Pictures are decoded at most so many ahead of the one shown first. */
const REORDERED_MAX = 32;

interface Box {
  type: string;
  /** The whole box, and what follows its header. */
  bytes: Uint8Array;
  body: Uint8Array;
}

interface Track {
  id: number;
  video: boolean;
  codec: string;
  timescale: number;
  /** Boxes of the initialization segment, as the file has them. */
  header: Uint8Array;
  offsets: Float64Array;
  sizes: Uint32Array;
  times: Float64Array;
  durations: Uint32Array;
  /** Composition offsets, the edit list's shift in them. */
  shifts: Int32Array;
  /** When its first sample is shown: how far what it shows lies behind `times`. */
  start: number;
  sync: Uint8Array;
}

const view = (bytes: Uint8Array): DataView => new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
const latin = (bytes: Uint8Array, at: number, length: number): string =>
  String.fromCharCode(...bytes.subarray(at, at + length));
const hex = (value: number): string => value.toString(16).padStart(2, '0');

/** The size and type of the box at `at`, or null when its header is not whole there. `size` 0: to the end of the file. */
function boxHeader(bytes: Uint8Array, at: number): { type: string; size: number; header: number } | null {
  if (at + 8 > bytes.length) return null;
  const data = view(bytes);
  const size = data.getUint32(at);
  const type = latin(bytes, at + 4, 4);
  if (size !== 1) return { type, size, header: 8 };
  if (at + 16 > bytes.length) return null;
  return { type, size: Number(data.getBigUint64(at + 8)), header: 16 };
}

function boxes(bytes: Uint8Array): Box[] {
  const found: Box[] = [];
  let at = 0;
  for (;;) {
    const box = boxHeader(bytes, at);
    if (!box) return found;
    const end = box.size === 0 ? bytes.length : at + box.size;
    if (box.size !== 0 && box.size < box.header) throw new Error('Invalid MP4 box.');
    if (end > bytes.length) return found;
    found.push({ type: box.type, bytes: bytes.subarray(at, end), body: bytes.subarray(at + box.header, end) });
    at = end;
  }
}

const child = (parent: Uint8Array, ...path: string[]): Uint8Array | null => {
  let body: Uint8Array | null = parent;
  for (const type of path) body = body && (boxes(body).find((box) => box.type === type)?.body ?? null);
  return body;
};

function joined(parts: readonly Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

function box(type: string, ...parts: Uint8Array[]): Uint8Array {
  const out = joined([new Uint8Array(8), ...parts]);
  view(out).setUint32(0, out.length);
  for (let index = 0; index < 4; index += 1) out[4 + index] = type.charCodeAt(index);
  return out;
}

function words(...values: number[]): Uint8Array {
  const out = new Uint8Array(values.length * 4);
  const data = view(out);
  for (const [index, value] of values.entries()) data.setUint32(index * 4, value >>> 0);
  return out;
}

/** `mp4a.40.2` and the like, from the descriptors of an `esds`. */
function esdsCodec(esds: Uint8Array): string {
  let at = 4;
  const descriptor = (): { tag: number; end: number } => {
    const tag = esds[at];
    at += 1;
    let length = 0;
    for (let index = 0; index < 4; index += 1) {
      const byte = esds[at];
      at += 1;
      length = (length << 7) | (byte & 0x7f);
      if (!(byte & 0x80)) break;
    }
    return { tag, end: at + length };
  };
  if (descriptor().tag !== 3) return '';
  const flags = esds[at + 2];
  at += 3 + (flags & 0x80 ? 2 : 0) + (flags & 0x40 ? 1 + esds[at + 3] : 0) + (flags & 0x20 ? 2 : 0);
  if (descriptor().tag !== 4) return '';
  const kind = esds[at];
  if (kind !== 0x40) return `mp4a.${hex(kind).toUpperCase()}`;
  at += 13;
  if (at >= esds.length || descriptor().tag !== 5) return 'mp4a.40.2';
  const type = esds[at] >> 3;
  return `mp4a.40.${type === 31 ? 32 + (((esds[at] & 7) << 3) | (esds[at + 1] >> 5)) : type}`;
}

function hevcCodec(type: string, config: Uint8Array): string {
  const profile = `${['', 'A', 'B', 'C'][config[1] >> 6]}${config[1] & 31}`;
  let compatible = 0;
  for (let bit = 0; bit < 32; bit += 1)
    if (view(config).getUint32(2) & (1 << bit)) compatible = (compatible | (1 << (31 - bit))) >>> 0;
  const constraints = Array.from(config.subarray(6, 12));
  while (constraints.length && constraints[constraints.length - 1] === 0) constraints.pop();
  return [
    type,
    profile,
    compatible.toString(16),
    `${config[1] & 32 ? 'H' : 'L'}${config[12]}`,
    ...constraints.map((byte) => byte.toString(16)),
  ].join('.');
}

/** The `stsd` of a track: a QuickTime file's description of AAC as an MP4 file has it, any other as it is. */
function sampleDescription(description: Uint8Array, video: boolean): Uint8Array {
  const [entry] = boxes(description.subarray(8));
  const esds =
    !video && entry?.type === 'mp4a' && view(entry.body).getUint16(8) === 1
      ? (child(entry.body.subarray(44), 'esds') ?? child(entry.body.subarray(44), 'wave', 'esds'))
      : null;
  if (!esds) return box('stsd', description);
  const { body } = entry;
  return box(
    'stsd',
    words(0, 1),
    box('mp4a', body.subarray(0, 8), new Uint8Array(8), body.subarray(16, 28), box('esds', esds))
  );
}

/** The codec of a track's sample description as MediaSource names it; '' for one no browser plays. */
function sampleCodec(description: Uint8Array, video: boolean): string {
  const [entry, another] = boxes(description.subarray(8));
  if (!entry || another) return '';
  const version = video ? 0 : view(entry.body).getUint16(8);
  if (version > 1) return '';
  const config = (type: string): Uint8Array | null => child(entry.body.subarray(video ? 78 : 28 + version * 16), type);
  const two = (value: number): string => String(value).padStart(2, '0');
  switch (entry.type) {
    case 'avc1':
    case 'avc3': {
      const avc = config('avcC');
      return avc ? `${entry.type}.${hex(avc[1])}${hex(avc[2])}${hex(avc[3])}` : '';
    }
    case 'hvc1':
    case 'hev1': {
      const hevc = config('hvcC');
      return hevc ? hevcCodec(entry.type, hevc) : '';
    }
    case 'av01': {
      const av1 = config('av1C');
      if (!av1) return '';
      const depth = av1[2] & 0x40 ? (av1[2] & 0x20 ? 12 : 10) : 8;
      return `av01.${av1[1] >> 5}.${two(av1[1] & 31)}${av1[2] & 0x80 ? 'H' : 'M'}.${two(depth)}`;
    }
    case 'vp09': {
      const vp9 = config('vpcC');
      return vp9 ? `vp09.${two(vp9[4])}.${two(vp9[5])}.${two(vp9[6] >> 4)}` : '';
    }
    case 'mp4a': {
      const esds = config('esds') ?? (version ? child(entry.body.subarray(44), 'wave', 'esds') : null);
      return esds ? esdsCodec(esds) : '';
    }
    case 'Opus':
      return 'opus';
    case 'fLaC':
      return 'flac';
    case 'ac-3':
    case 'ec-3':
      return entry.type;
    default:
      return '';
  }
}

/** Where the track of `length` starts on the movie's clock, against its own first sample, and where what it shows ends there, in its
 *  own timescale; null when its edits do more than cut it. */
function readEdit(
  trak: Uint8Array,
  movieScale: number,
  timescale: number,
  length: number
): { shift: number; end: number } | null {
  const list = child(trak, 'edts', 'elst');
  const count = list ? view(list).getUint32(4) : 0;
  if (!list || !count) return { shift: 0, end: Number.POSITIVE_INFINITY };
  const data = view(list);
  const wide = list[0] === 1;
  const toOwn = timescale / movieScale;
  let delay = 0;
  for (let index = 0; ; index += 1) {
    const at = 8 + index * (wide ? 20 : 12);
    const shown = (wide ? Number(data.getBigUint64(at)) : data.getUint32(at)) * toOwn;
    const start = wide ? Number(data.getBigInt64(at + 8)) : data.getInt32(at + 4);
    if (index < count - 1) {
      if (start !== -1) return null;
      delay += shown;
      continue;
    }
    if (start < 0 || data.getUint32(at + (wide ? 16 : 8)) !== 0x10000) return null;
    const isCut = length - start - shown > EDGE_SECONDS * timescale;
    return { shift: Math.round(delay) - start, end: isCut ? delay + shown : Number.POSITIVE_INFINITY };
  }
}

/** Runs `each` over a run-length table of `width` words an entry. */
function entries(table: Uint8Array | null, width: number, each: (...values: number[]) => void): void {
  if (!table) return;
  const data = view(table);
  const count = Math.min(data.getUint32(4), Math.floor((table.length - 8) / (width * 4)));
  for (let index = 0; index < count; index += 1)
    each(...Array.from({ length: width }, (_, word) => data.getUint32(8 + (index * width + word) * 4)));
}

function chunkOffsets(table: Uint8Array): number[] {
  const offsets: number[] = [];
  const near = child(table, 'stco');
  entries(near, 1, (offset) => offsets.push(offset));
  if (!near) entries(child(table, 'co64'), 2, (high, low) => offsets.push(high * 2 ** 32 + low));
  return offsets;
}

/** The kind of a track, as its handler names it: `vide`, `soun` or one no player here shows. */
const trackKind = (trak: Uint8Array): string => {
  const handler = child(trak, 'mdia', 'hdlr');
  return handler ? latin(handler, 8, 4) : '';
};

/** What of a cut video, read from `from` on, comes before its first picture shown is still decoded for it: each picture is shown for a
 *  tick at the start. False when they are too many for that, `frame` being the length of one. */
function hurryUnseen(from: number, times: Float64Array, shifts: Int32Array, frame: number): boolean {
  const unseen: number[] = [];
  const first: number[] = [];
  for (let index = from; index < times.length; index += 1) {
    const shown = times[index] + shifts[index];
    if (shown >= frame * REORDERED_MAX) break;
    if (shown < 0) unseen.push(index);
    else first.push(index);
  }
  if (unseen.length > frame / 2) return false;
  unseen.sort((one, other) => times[one] + shifts[one] - times[other] - shifts[other]);
  for (const [tick, index] of unseen.entries()) shifts[index] = tick - times[index];
  for (const index of first) shifts[index] = Math.max(shifts[index], unseen.length - times[index]);
  return true;
}

/** A track of a file of `fileSize` bytes; null for one that is not plainly a run of samples shown one after another:
 *  its file is played the way of any other. */
function readTrack(trak: Uint8Array, movieScale: number, fileSize: number): Track | null {
  const mdia = child(trak, 'mdia');
  const mdhd = mdia && child(mdia, 'mdhd');
  const tkhd = child(trak, 'tkhd');
  const table = mdia && child(mdia, 'minf', 'stbl');
  if (!mdia || !mdhd || !tkhd || !table) return null;
  const video = trackKind(trak) === 'vide';
  const description = child(table, 'stsd');
  const sizeTable = child(table, 'stsz');
  if (!description || !sizeTable) return null;
  const count = view(sizeTable).getUint32(8);
  const fixed = view(sizeTable).getUint32(4);
  if (!count || count > SAMPLES_MAX) return null;
  const timescale = view(mdhd).getUint32(mdhd[0] === 1 ? 20 : 12);
  if (!timescale || !movieScale) return null;

  const sizes = new Uint32Array(count);
  for (let index = 0; index < count; index += 1) sizes[index] = fixed || view(sizeTable).getUint32(12 + index * 4);
  const times = new Float64Array(count);
  const durations = new Uint32Array(count);
  let at = 0;
  let time = 0;
  let still = false;
  entries(child(table, 'stts'), 2, (run, duration) => {
    // One of no length, or of a negative one.
    if (at < count && run && (!duration || duration > 0x7fffffff)) still = true;
    for (const end = Math.min(count, at + run); at < end; at += 1) {
      times[at] = time;
      durations[at] = duration;
      time += duration;
    }
  });
  if (at < count || still) return null;
  const edit = readEdit(trak, movieScale, timescale, time);
  if (!edit) return null;
  const shifts = new Int32Array(count).fill(edit.shift);
  const composition = child(table, 'ctts');
  at = composition ? 0 : count;
  entries(composition, 2, (run, offset) => {
    for (const end = Math.min(count, at + run); at < end; at += 1) shifts[at] += offset | 0;
  });
  if (at < count) return null;
  const syncTable = child(table, 'stss');
  const sync = new Uint8Array(count).fill(syncTable ? 0 : 1);
  entries(syncTable, 1, (number) => {
    if (number <= count) sync[number - 1] = 1;
  });
  if (!sync[0]) return null;
  const shown = (index: number): number => times[index] + shifts[index];
  const firstShown = (index: number): number => {
    let first = Number.POSITIVE_INFINITY;
    for (const end = Math.min(count, index + REORDERED_MAX); index < end; index += 1)
      first = Math.min(first, shown(index));
    return first;
  };
  const edge = EDGE_SECONDS * timescale;
  if (firstShown(0) > edge) return null;
  // What a cut leaves to be decoded: from the last sample before it that needs no other.
  let from = 0;
  if (firstShown(0) < -edge)
    for (let index = 0; index < count && times[index] + edit.shift <= 0; index += 1)
      if (sync[index] && shown(index) <= 0) from = index;
  const passed = times[from];
  for (let index = from; passed && index < count; index += 1) {
    times[index] -= passed;
    shifts[index] += passed;
  }
  const start = firstShown(from);
  if (start < -edge && !(video && hurryUnseen(from, times, shifts, durations[from]))) return null;
  let to = count;
  while (to > from + 1 && shown(to - 1) >= edit.end) to -= 1;
  const offsets = new Float64Array(count);
  const chunks = chunkOffsets(table);
  const runs: Array<{ first: number; samples: number }> = [];
  entries(child(table, 'stsc'), 3, (first, samples) => runs.push({ first, samples }));
  at = 0;
  let run = 0;
  let beyond = false;
  chunks.forEach((start, index) => {
    while (run + 1 < runs.length && runs[run + 1].first <= index + 1) run += 1;
    let offset = start;
    for (let left = runs[run]?.samples ?? 0; left > 0 && at < count; left -= 1) {
      offsets[at] = offset;
      offset += sizes[at];
      at += 1;
    }
    if (offset > fileSize) beyond = true;
  });
  if (at < count || beyond) return null;

  const stored = (parent: Uint8Array, type: string): Uint8Array[] =>
    boxes(parent)
      .filter((entry) => entry.type === type)
      .map((entry) => entry.bytes);
  const minf = child(mdia, 'minf') as Uint8Array;
  const header = box(
    'trak',
    ...stored(trak, 'tkhd'),
    box(
      'mdia',
      ...stored(mdia, 'mdhd'),
      ...stored(mdia, 'hdlr'),
      box(
        'minf',
        ...stored(minf, video ? 'vmhd' : 'smhd'),
        ...stored(minf, 'dinf'),
        box(
          'stbl',
          sampleDescription(description, video),
          box('stts', words(0, 0)),
          box('stsc', words(0, 0)),
          box('stsz', words(0, 0, 0)),
          box('stco', words(0, 0))
        )
      )
    )
  );
  const id = view(tkhd).getUint32(tkhd[0] === 1 ? 20 : 12);
  return {
    id,
    video,
    codec: sampleCodec(description, video),
    timescale,
    header,
    offsets: offsets.subarray(from, to),
    sizes: sizes.subarray(from, to),
    times: times.subarray(from, to),
    durations: durations.subarray(from, to),
    shifts: shifts.subarray(from, to),
    start,
    sync: sync.subarray(from, to),
  };
}

/** The file's index (`moov`), wherever it stands; null when there is none within reason. */
async function readIndex(file: MediaBytes, signal: AbortSignal): Promise<Uint8Array | null> {
  let held = await file.read(0, Math.min(HEAD_BYTES, file.size), signal);
  let heldAt = 0;
  let at = 0;
  for (let count = 0; count < TOP_BOXES_MAX && at + 8 <= file.size; count += 1) {
    let header = at >= heldAt ? boxHeader(held, at - heldAt) : null;
    if (!header) {
      heldAt = at;
      held = await file.read(at, Math.min(HEAD_BYTES, file.size - at), signal);
      header = boxHeader(held, 0);
      if (!header) return null;
    }
    const size = header.size || file.size - at;
    if (size < header.header) return null;
    if (header.type === 'moov') {
      if (size > INDEX_MAX_BYTES || at + size > file.size) return null;
      const have = held.subarray(at - heldAt, at - heldAt + size);
      const moov =
        have.length === size ? have : joined([have, await file.read(at + have.length, size - have.length, signal)]);
      return moov.subarray(header.header);
    }
    at += size;
  }
  return null;
}

/** The samples `[from, to)` of each track a fragment holds, by its place. */
type Fragment = Array<{ track: Track; from: number; to: number }>;

/** Seconds on the movie's clock, which all tracks are cut by, of what is `time` on the track's own. */
const shownAt = (track: Track, time: number): number => (time + track.start) / track.timescale;

/** The first sample of `track` whose turn comes at `seconds` or later. */
function sampleAt(track: Track, seconds: number): number {
  let low = 0;
  let high = track.times.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (shownAt(track, track.times[middle]) < seconds) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** The fragments' first samples of the track that leads. */
function fragmentStarts({ sizes, sync }: Track): number[] {
  const starts = [0];
  let bytes = 0;
  for (let index = 0; index < sizes.length; index += 1) {
    const limit = starts.length <= 2 ? FIRST_FRAGMENT_BYTES : FRAGMENT_BYTES;
    if (bytes >= limit || (bytes >= limit / 2 && sync[index])) {
      starts.push(index);
      bytes = 0;
    }
    bytes += sizes[index];
  }
  return starts;
}

/** A stretch of the file, from `start` on. */
interface Stretch {
  start: number;
  bytes: Uint8Array;
}

/** The bytes `fragment`'s samples lie in, track by track, read as one stretch unless its tracks lie apart in the file. */
async function readSamples(file: MediaBytes, fragment: Fragment, signal: AbortSignal): Promise<Stretch[]> {
  const spans = fragment.map(({ track, from, to }) => {
    let start = Number.POSITIVE_INFINITY;
    let end = 0;
    for (let index = from; index < to; index += 1) {
      start = Math.min(start, track.offsets[index]);
      end = Math.max(end, track.offsets[index] + track.sizes[index]);
    }
    return { start, end };
  });
  const start = Math.min(...spans.map((span) => span.start));
  const end = Math.max(...spans.map((span) => span.end));
  const apart = spans.reduce((sum, span) => sum + span.end - span.start, 0);
  if (end - start <= apart * 1.5 + 64 * 1024) {
    const all = await file.read(start, end - start, signal);
    return spans.map((span) => ({ start: span.start, bytes: all.subarray(span.start - start, span.end - start) }));
  }
  return Promise.all(
    spans.map(async (span) => ({
      start: span.start,
      bytes: await file.read(span.start, span.end - span.start, signal),
    }))
  );
}

function fragmentBytes(sequence: number, fragment: Fragment, read: readonly Stretch[]): Uint8Array {
  const samples = fragment.map(({ track, from, to }, index) => {
    const stretch = read[index];
    const parts: Uint8Array[] = [];
    for (let at = from; at < to; at += 1) {
      const start = track.offsets[at] - stretch.start;
      parts.push(stretch.bytes.subarray(start, start + track.sizes[at]));
    }
    return joined(parts);
  });
  const build = (moofLength: number): Uint8Array => {
    let dataAt = moofLength + 8;
    const trafs = fragment.map(({ track, from, to }, index) => {
      const runs = new Uint8Array((to - from) * 16);
      const data = view(runs);
      for (let at = from; at < to; at += 1) {
        const row = (at - from) * 16;
        data.setUint32(row, track.durations[at]);
        data.setUint32(row + 4, track.sizes[at]);
        data.setUint32(row + 8, track.sync[at] ? SYNC_FLAGS : DEPENDENT_FLAGS);
        data.setInt32(row + 12, track.shifts[at]);
      }
      const start = track.times[from];
      const traf = box(
        'traf',
        box('tfhd', words(0x020000, track.id)),
        box('tfdt', words(0x01000000, Math.floor(start / 2 ** 32), start % 2 ** 32)),
        box('trun', words(0x01000f01, to - from, dataAt), runs)
      );
      dataAt += samples[index].length;
      return traf;
    });
    return box('moof', box('mfhd', words(0, sequence)), ...trafs);
  };
  const moof = build(build(0).length);
  return joined([moof, box('mdat', ...samples)]);
}

/** `file` as a page plays it from its first stretch on, any place of it a round trip away; null for one it has to have whole. */
export async function openMp4(file: MediaBytes, signal: AbortSignal): Promise<PageMediaStream | null> {
  const moov = await readIndex(file, signal);
  const mvhd = moov && child(moov, 'mvhd');
  if (!moov || !mvhd) return null;
  const movieScale = view(mvhd).getUint32(mvhd[0] === 1 ? 20 : 12);
  const traks = boxes(moov).filter((entry) => entry.type === 'trak');
  if (child(moov, 'mvex')) {
    const codecs = traks.map(({ body }) => {
      const description = child(body, 'mdia', 'minf', 'stbl', 'stsd');
      const video = trackKind(body) === 'vide';
      return { video, codec: description ? sampleCodec(description, video) : '' };
    });
    if (!codecs.length || codecs.some(({ codec }) => !codec)) return null;
    const kind = codecs.some(({ video }) => video) ? 'video' : 'audio';
    return rawMediaStream(file, `${kind}/mp4; codecs="${codecs.map(({ codec }) => codec).join(',')}"`);
  }
  const first = (kind: string): Track | null | undefined => {
    const trak = traks.find(({ body }) => trackKind(body) === kind);
    return trak && readTrack(trak.body, movieScale, file.size);
  };
  const video = first('vide');
  const audio = first('soun');
  // One track the maker is not sure of leaves the whole file to the other way: never a picture without its sound.
  if (video === null || audio === null) return null;
  const tracks = [video, audio].filter((track) => track !== undefined);
  const lead = tracks[0];
  if (!lead || tracks.some((track) => !track.codec)) return null;

  const starts = fragmentStarts(lead);
  const fragment = (at: number): Fragment => {
    const seconds = (start: number | undefined): number =>
      start === undefined ? Number.POSITIVE_INFINITY : shownAt(lead, lead.times[start]);
    return tracks
      .map((track) =>
        track === lead
          ? { track, from: starts[at], to: starts[at + 1] ?? track.sizes.length }
          : { track, from: at ? sampleAt(track, seconds(starts[at])) : 0, to: sampleAt(track, seconds(starts[at + 1])) }
      )
      .filter(({ from, to }) => to > from);
  };
  /** The fragment a play from `seconds` starts in: the one of the last sample before it that needs no other. */
  const placeOf = (seconds: number): number => {
    let sample = Math.min(sampleAt(lead, seconds), lead.sizes.length - 1);
    while (sample > 0 && (!lead.sync[sample] || (lead.times[sample] + lead.shifts[sample]) / lead.timescale > seconds))
      sample -= 1;
    let place = starts.length - 1;
    while (starts[place] > sample) place -= 1;
    return place;
  };
  const end = Math.max(
    ...tracks.map((track) => {
      const last = track.times.length - 1;
      return shownAt(track, track.times[last] + track.durations[last]);
    })
  );
  return {
    mime: `${video ? 'video' : 'audio'}/mp4; codecs="${tracks.map((track) => track.codec).join(',')}"`,
    duration: end,
    init: joined([
      box('ftyp', new TextEncoder().encode('iso5\0\0\u0002\0iso5iso6mp41')),
      box(
        'moov',
        ...boxes(moov)
          .filter((entry) => entry.type === 'mvhd')
          .map((entry) => entry.bytes),
        ...tracks.map((track) => track.header),
        box('mvex', ...tracks.map((track) => box('trex', words(0, track.id, 1, 0, 0, 0))))
      ),
    ]),
    async segment(at, stop) {
      const place = 'time' in at ? placeOf(at.time) : at.cursor;
      if (place >= starts.length) throw new Error('No such piece.');
      const wanted = fragment(place);
      const bytes = fragmentBytes(place + 1, wanted, await readSamples(file, wanted, stop));
      const last = (starts[place + 1] ?? lead.times.length) - 1;
      const to = Math.max(0, shownAt(lead, lead.times[last] + lead.durations[last]));
      return { bytes, next: place + 1 < starts.length ? place + 1 : null, to };
    },
  };
}

import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import test from 'node:test';
import { openMp4 } from './mp4-fragments.ts';
import { blockBytes } from './remote-media-stream.ts';

const u32 = (...values) => {
  const out = Buffer.alloc(values.length * 4);
  values.forEach((value, index) => void out.writeUInt32BE(value >>> 0, index * 4));
  return out;
};
const box = (type, ...parts) => {
  const body = Buffer.concat(parts);
  return Buffer.concat([u32(body.length + 8), Buffer.from(type), body]);
};

const SAMPLES = 300;
const SYNC_EVERY = 50;
const SCALE = 3000;
const chunkRuns = (perChunk) => box('stsc', u32(0, 1, 1, perChunk, 1));
const avc1 = box('avc1', Buffer.alloc(78), box('avcC', Buffer.from([1, 0x64, 0, 0x1f])));
const opus = (version = 0) =>
  box('Opus', Buffer.alloc(8), Buffer.from([0, version]), Buffer.alloc(18 + version * 16), box('dOps'));

function trackBox({ id, kind, scale, length, edits = [], tables }) {
  return box(
    'trak',
    box('tkhd', u32(0, 0, 0, id), Buffer.alloc(68)),
    ...(edits.length ? [box('edts', box('elst', u32(0, edits.length, ...edits.flat())))] : []),
    box(
      'mdia',
      box('mdhd', u32(0, 0, 0, scale, length, 0)),
      box('hdlr', u32(0, 0), Buffer.from(kind), u32(0, 0, 0)),
      box('minf', box(kind === 'vide' ? 'vmhd' : 'smhd', u32(0, 0, 0)), box('dinf'), box('stbl', ...tables))
    )
  );
}

/** A video of 10 seconds whose index stands behind its pictures, as a camera writes it: 30 pictures a second, each shown one
 *  picture later than it is decoded, which its edit list takes back. `sound`: a second track, of so many samples a second. */
function camera({ edits = [[10_000, 100, 0x10000]], times = [[SAMPLES, 100]], beyond = 0, sound } = {}) {
  const samples = Array.from({ length: SAMPLES }, (_, index) => randomBytes(3000 + index));
  const ftyp = box('ftyp', Buffer.from('isom'), u32(0));
  const first = ftyp.length + 8;
  const chunks = Array.from({ length: SAMPLES / 10 }, (_, chunk) => chunk * 10);
  const at = (sample) => first + beyond + samples.slice(0, sample).reduce((sum, { length }) => sum + length, 0);
  const video = trackBox({
    id: 1,
    kind: 'vide',
    scale: SCALE,
    length: SAMPLES * 100,
    edits,
    tables: [
      box('stsd', u32(0, 1), avc1),
      box('stts', u32(0, times.length, ...times.flat())),
      box('ctts', u32(0, 1, SAMPLES, 100)),
      chunkRuns(10),
      box('stsz', u32(0, 0, SAMPLES, ...samples.map(({ length }) => length))),
      box('stco', u32(0, chunks.length, ...chunks.map(at))),
      box(
        'stss',
        u32(
          0,
          SAMPLES / SYNC_EVERY,
          ...Array.from({ length: SAMPLES / SYNC_EVERY }, (_, index) => index * SYNC_EVERY + 1)
        )
      ),
    ],
  });
  const data = [...samples];
  const tracks = [video];
  if (sound) {
    const count = sound.rate * 10;
    tracks.push(
      trackBox({
        id: 2,
        kind: 'soun',
        scale: sound.rate,
        length: count,
        edits: sound.edits,
        tables: [
          box('stsd', u32(0, 1), opus(sound.version)),
          box('stts', u32(0, 1, count, 1)),
          chunkRuns(count),
          box('stsz', u32(0, 1, count)),
          box('stco', u32(0, 1, at(SAMPLES))),
        ],
      })
    );
    data.push(Buffer.alloc(count, 7));
  }
  const moov = box('moov', box('mvhd', u32(0, 0, 0, 1000, 10_000), Buffer.alloc(80)), ...tracks);
  return { samples, bytes: Buffer.concat([ftyp, box('mdat', ...data), moov]) };
}

const opened = ({ bytes }, { signal } = new AbortController()) =>
  openMp4(
    blockBytes(bytes.length, async (offset, length) => new Uint8Array(bytes.subarray(offset, offset + length))),
    signal
  );
const mdatOf = (fragment) => {
  const moof = Buffer.from(fragment.buffer, fragment.byteOffset, 4).readUInt32BE();
  return Buffer.from(fragment).subarray(moof + 8);
};

test('an MP4 with its index at the end is played from its first stretch and from any place, each read on its own', async () => {
  const { samples, bytes } = camera();
  const asked = [];
  const file = blockBytes(bytes.length, async (offset, length) => {
    asked.push([offset, length]);
    return new Uint8Array(bytes.subarray(offset, offset + length));
  });
  const { signal } = new AbortController();
  const stream = await openMp4(file, signal);
  assert.deepEqual([stream.mime, stream.duration], ['video/mp4; codecs="avc1.64001f"', 10]);
  assert.ok(asked.reduce((sum, [, length]) => sum + length, 0) <= 768 * 1024, 'its start and its index alone');

  const pieces = [];
  for (let at = { cursor: 0 }; at; ) {
    const { bytes: piece, next, to } = await stream.segment(at, signal);
    pieces.push({ data: mdatOf(piece), to });
    at = next === null ? null : { cursor: next };
  }
  assert.ok(pieces.length > 2);
  assert.equal(Buffer.compare(Buffer.concat(pieces.map(({ data }) => data)), Buffer.concat(samples)), 0);
  assert.equal(pieces.at(-1).to, 10);

  // From 5.2 s on: the place holds the last picture before it that needs no other.
  const { bytes: piece, to } = await stream.segment({ time: 5.2 }, signal);
  const data = mdatOf(piece);
  assert.ok(data.includes(samples[150]) && to > 5.2, `${to}`);
});

test('an MP4 the maker is not sure of is turned down before anything of it plays', async () => {
  const plain = { rate: 50 };
  assert.ok(await opened(camera({ sound: plain })));
  assert.ok(
    await opened(
      camera({
        sound: {
          ...plain,
          edits: [
            [50, -1, 0x10000],
            [10_000, 0, 0x10000],
          ],
        },
      })
    ),
    'in step'
  );
  const odd = {
    'cut out of the middle': {
      edits: [
        [2_000, 100, 0x10000],
        [4_000, 12_100, 0x10000],
      ],
    },
    'played at half speed': { edits: [[10_000, 100, 0x8000]] },
    'sound that starts a second later': {
      sound: {
        ...plain,
        edits: [
          [1_000, -1, 0x10000],
          [10_000, 0, 0x10000],
        ],
      },
    },
    'samples beyond the file': { beyond: 3_000_000 },
    'too few times': { times: [[SAMPLES - 50, 100]] },
    'no length': { times: [[SAMPLES, 0]] },
    'a negative length': {
      times: [
        [SAMPLES - 1, 100],
        [1, 0xffffff9c],
      ],
    },
    'a sound description of version 2': { sound: { ...plain, version: 2 } },
  };
  for (const [name, options] of Object.entries(odd)) assert.equal(await opened(camera(options)), null, name);
});

/** How long after the start each picture in `fragment` is shown, in ticks: its first track. */
function shownIn(fragment) {
  const bytes = Buffer.from(fragment);
  const run = bytes.indexOf('trun');
  let time = Number(bytes.readBigUInt64BE(bytes.indexOf('tfdt') + 8));
  return Array.from({ length: bytes.readUInt32BE(run + 8) }, (_, index) => {
    const row = run + 16 + index * 16;
    const shown = time + bytes.readInt32BE(row + 12);
    time += bytes.readUInt32BE(row);
    return shown;
  });
}

test('a video cut without encoding it again starts at its cut, what is decoded for it passing in an instant, and ends at its end', async () => {
  const { signal } = new AbortController();
  // From 3.6 s on for 4 s: the last picture before it that needs no other is the one at 3 1/3 s.
  const file = camera({ edits: [[4_000, 10_900, 0x10000]], sound: { rate: 50, edits: [[4_000, 182, 0x10000]] } });
  const stream = await opened(file);
  assert.ok(Math.abs(stream.duration - 4) < 0.05, `${stream.duration}`);
  const { bytes } = await stream.segment({ cursor: 0 }, signal);
  assert.equal(mdatOf(bytes).indexOf(file.samples[100]), 0);
  assert.deepEqual(shownIn(bytes).slice(0, 11), [0, 1, 2, 3, 4, 5, 6, 7, 8, 100, 200]);
  assert.equal(soundOf(bytes, 50)[0], 0);
});

/** When the sound in `fragment` starts and ends, in seconds: its second track, of samples one tick of `rate` long. */
function soundOf(fragment, rate) {
  const bytes = Buffer.from(fragment);
  const traf = bytes.lastIndexOf('traf');
  const run = bytes.indexOf('trun', traf);
  const decoded = Number(bytes.readBigUInt64BE(bytes.indexOf('tfdt', traf) + 8));
  const from = decoded + bytes.readInt32BE(run + 16 + 12);
  return [from / rate, (from + bytes.readUInt32BE(run + 8)) / rate];
}

test('sound that starts a little late comes with the pictures it is heard at, to its own end', async () => {
  const { signal } = new AbortController();
  const rate = 50;
  const late = [
    [120, -1, 0x10000],
    [10_000, 0, 0x10000],
  ];
  // Pictures from the start, and pictures of which the first tenth of a second is cut off.
  for (const [start, shown] of [
    [100, 0],
    [400, 0.1],
  ]) {
    const file = camera({ edits: [[10_000, start, 0x10000]], sound: { rate, edits: late } });
    const stream = await opened(file);
    assert.equal(stream.duration, 10.12);
    const { bytes, next } = await stream.segment({ time: 5.2 }, signal);
    const pictures = 100 / 30 - shown;
    assert.equal(mdatOf(bytes).indexOf(file.samples[100]), 0);
    const [from, to] = soundOf(bytes, rate);
    assert.ok(from >= pictures && from <= pictures + 1 / rate, `${from} for ${pictures}`);
    const last = soundOf((await stream.segment({ cursor: next }, signal)).bytes, rate);
    assert.deepEqual(last, [to, 10.12]);
  }
});

test('sound of very many samples is wrapped like any other', async () => {
  const { signal } = new AbortController();
  const stream = await opened(camera({ sound: { rate: 200_000 } }));
  const { bytes } = await stream.segment({ cursor: 1 }, signal);
  assert.ok(
    mdatOf(bytes)
      .subarray(-150_000)
      .every((byte) => byte === 7)
  );
});

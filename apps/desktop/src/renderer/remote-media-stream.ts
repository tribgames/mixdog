// A sound or video of a remote page, played while it comes. The page's frame has an opaque origin and can load neither the media
// lane nor a file of the PC, so it is handed the pieces its player asks for (page-media-player.ts) and never waits for the whole.
import type { PageMediaStream } from '../shared/visualize';

declare global {
  /** What iPhones have in place of `MediaSource`. */
  var ManagedMediaSource: typeof MediaSource | undefined;
}

/** A file of the PC, read by range. */
export interface MediaBytes {
  size: number;
  read(offset: number, length: number, signal: AbortSignal): Promise<Uint8Array>;
}

/** What the service worker keeps files in (public/sw-media.js `HELD_BLOCK_BYTES`): a block asked for whole is kept. */
const BLOCK_BYTES = 256 * 1024;
/** Blocks at hand: one piece ends and the next starts in the middle of one. */
const BLOCKS_AT_HAND = 8;

/** A file of `size` bytes read in whole blocks through `range`. */
export function blockBytes(
  size: number,
  range: (offset: number, length: number, signal: AbortSignal) => Promise<Uint8Array>
): MediaBytes {
  const blocks = new Map<number, Uint8Array>();
  return {
    size,
    async read(offset, length, signal) {
      const out = new Uint8Array(length);
      const last = Math.floor((offset + length - 1) / BLOCK_BYTES);
      const put = (index: number, block: Uint8Array): void => {
        const start = index * BLOCK_BYTES;
        const from = Math.max(offset, start);
        out.set(block.subarray(from - start, offset + length - start), from - offset);
        blocks.delete(index);
        blocks.set(index, block);
      };
      let index = Math.floor(offset / BLOCK_BYTES);
      while (index <= last) {
        const held = blocks.get(index);
        if (held) {
          put(index, held);
          index += 1;
          continue;
        }
        const first = index;
        while (index <= last && !blocks.has(index)) index += 1;
        const start = first * BLOCK_BYTES;
        const bytes = await range(start, Math.min(size, index * BLOCK_BYTES) - start, signal);
        for (let each = first; each < index; each += 1) {
          const at = (each - first) * BLOCK_BYTES;
          put(each, bytes.slice(at, at + BLOCK_BYTES));
        }
      }
      for (const oldest of blocks.keys()) {
        if (blocks.size <= BLOCKS_AT_HAND) break;
        blocks.delete(oldest);
      }
      return out;
    },
  };
}

/** Smaller files are read whole: that is one round trip, a stream two. */
const STREAMED_MIN_BYTES = 256 * 1024;
const FIRST_PIECE_BYTES = 256 * 1024;
const PIECE_BYTES = 1024 * 1024;

/** `file`, already in a form a player takes as it comes. */
export function rawMediaStream(file: MediaBytes, mime: string): PageMediaStream {
  return {
    mime,
    async segment(at, signal) {
      const offset = 'cursor' in at ? at.cursor : 0;
      if (offset >= file.size) throw new Error('No such piece.');
      const length = Math.min(offset ? PIECE_BYTES : FIRST_PIECE_BYTES, file.size - offset);
      const next = offset + length;
      return { bytes: await file.read(offset, length, signal), next: next < file.size ? next : null };
    },
  };
}

const WEBM_CODECS: ReadonlyArray<[id: string, codec: string]> = [
  ['V_VP8', 'vp8'],
  ['V_VP9', 'vp9'],
  ['V_AV1', 'av01.0.08M.08'],
  ['A_OPUS', 'opus'],
  ['A_VORBIS', 'vorbis'],
];

async function openWebm(file: MediaBytes, signal: AbortSignal): Promise<PageMediaStream | null> {
  const head = new TextDecoder('latin1').decode(await file.read(0, Math.min(FIRST_PIECE_BYTES, file.size), signal));
  const codecs = WEBM_CODECS.filter(([id]) => head.includes(id));
  if (!codecs.length) return null;
  const kind = codecs.some(([id]) => id.startsWith('V_')) ? 'video' : 'audio';
  return rawMediaStream(file, `${kind}/webm; codecs="${codecs.map(([, codec]) => codec).join(',')}"`);
}

/** `file` of the type `mime` as a stream this browser's player takes, or null when it has to be read whole. */
export async function openMediaStream(
  file: MediaBytes,
  mime: string,
  signal: AbortSignal
): Promise<PageMediaStream | null> {
  const Source = typeof MediaSource === 'undefined' ? globalThis.ManagedMediaSource : MediaSource;
  if (!Source || file.size < STREAMED_MIN_BYTES) return null;
  const type = mime.split(';')[0].trim().toLowerCase();
  let stream: PageMediaStream | null = null;
  if (type === 'audio/mpeg' || type === 'audio/aac') stream = rawMediaStream(file, type);
  else if (type.endsWith('/webm')) stream = await openWebm(file, signal);
  else if (/^(?:video\/(?:mp4|x-m4v|quicktime)|audio\/mp4)$/.test(type))
    stream = await (await import('./mp4-fragments')).openMp4(file, signal);
  return stream && Source.isTypeSupported(stream.mime) ? stream : null;
}

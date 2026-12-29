import { t } from './i18n';
import { translateRangeError } from './page-fetch-bridge';
import type { MediaBytes } from './remote-media-stream';
import type { RemotePageCache, RemotePageParts } from './remote-page-cache';
import {
  bytesFromBase64,
  type Call,
  rangeBytes,
  type RangeResult,
  readRangesAhead,
  REMOTE_PREVIEW_CHUNK_BYTES,
  REMOTE_PREVIEW_MAX_BYTES,
  RemoteFileChangedError,
  RemoteFileTooLargeError,
} from './remote-file-range';

/** Page text between two parts read along with them rather than asked for around. */
const NEIGHBOUR_GAP_BYTES = 64 * 1024;

const decoder = new TextDecoder();

const changed = (): Error => new RemoteFileChangedError(t('This file changed while it was being read.'));

/** Pieces of a page's file, one after another, and the version of it they are of. */
type AskPieces = (
  pieces: Array<[offset: number, length: number]>
) => Promise<{ version?: string; data?: string | Uint8Array }>;

/** The text of a page's file of `size` bytes from `next` on without its large inline data, as long as the file is still the
 *  `version` that what `utf8` decoded of it is of. */
export async function readTextFrom(
  next: number,
  { size, version }: { size: number; version?: string },
  { token, parts }: RemotePageParts,
  utf8: TextDecoder,
  ask: AskPieces
): Promise<string> {
  // What lies between the parts, `at` as if it lay end to end; a part's `mark` follows each piece but the last.
  const pieces: Array<{ at: number; from: number; length: number; mark: string }> = [];
  let total = 0;
  let from = next;
  const add = (to: number, mark: string): void => {
    pieces.push({ at: total, from, length: to - from, mark });
    total += to - from;
  };
  parts.forEach(({ offset, length }, index) => {
    if (offset < from) return;
    add(offset, `${token}${index}z`);
    from = offset + length;
  });
  add(size, '');
  const within = (offset: number, length: number) =>
    pieces
      .filter((piece) => piece.at < offset + length && piece.at + piece.length > offset)
      .map((piece) => {
        const start = Math.max(piece.at, offset);
        const end = Math.min(piece.at + piece.length, offset + length);
        const mark = end === piece.at + piece.length ? piece.mark : '';
        return { from: piece.from + start - piece.at, length: end - start, mark };
      });

  /** Answers that came before one that goes before them. */
  const early = new Map<number, Uint8Array>();
  let read = '';
  let at = 0;
  const whole = await readRangesAhead(
    0,
    total,
    REMOTE_PREVIEW_CHUNK_BYTES,
    (offset, length) => ask(within(offset, length).map((piece) => [piece.from, piece.length])),
    (answer, offset, length) => {
      const data = rangeBytes(answer.data ?? '');
      if (answer.version !== version || data.length !== length) return false;
      early.set(offset, data);
      for (let bytes = early.get(at); bytes; bytes = early.get(at)) {
        early.delete(at);
        let taken = 0;
        for (const piece of within(at, bytes.length)) {
          read += utf8.decode(bytes.subarray(taken, taken + piece.length), { stream: true }) + piece.mark;
          taken += piece.length;
        }
        at += bytes.length;
      }
      return true;
    }
  );
  if (!whole) throw changed();
  return read + utf8.decode();
}

/** The large inline data the host left out of a page's text (`RemotePageParts`), read from the page's file at `rel` as long
 *  as that is still the `version` the text was made of. */
export function createPageParts(
  paneCall: Call,
  rel: string,
  version: string | undefined,
  { token, parts }: RemotePageParts,
  cache: RemotePageCache | undefined
) {
  const texts = new Map<number, Promise<string>>();
  const end = (index: number): number => parts[index].offset + parts[index].length;

  const piece = async (offset: number, length: number, signal?: AbortSignal): Promise<Uint8Array> => {
    const answer = await paneCall<RangeResult>('previewProjectFileRange', ['', rel, null, offset, length], signal);
    const data = rangeBytes(answer.data);
    if (answer.version !== version || data.length !== length) throw changed();
    return data;
  };
  const range = async (from: number, to: number): Promise<Uint8Array> => {
    const out = new Uint8Array(to - from);
    await readRangesAhead(from, to, REMOTE_PREVIEW_CHUNK_BYTES, piece, (data, offset) => {
      out.set(data, offset - from);
      return true;
    }).catch(translateRangeError);
    return out;
  };
  /** Reads `group`, parts that lie close together, in one piece. */
  const readTogether = (group: readonly number[]): void => {
    const start = parts[group[0]].offset;
    const read = range(start, end(group[group.length - 1]));
    for (const index of group) {
      const text = read.then((bytes) => {
        const own = bytes.slice(parts[index].offset - start, end(index) - start);
        cache?.keepFile(`text:${parts[index].id}`, { bytes: own, mime: '' });
        return decoder.decode(own);
      });
      text.catch(() => undefined);
      texts.set(index, text);
    }
  };
  /** Starts reading the texts of `indexes` (in order) not read yet. */
  const want = (indexes: readonly number[]): void => {
    let group: number[] = [];
    for (const index of indexes) {
      if (texts.has(index)) continue;
      const held = cache?.file(`text:${parts[index].id}`);
      if (held) {
        texts.set(index, Promise.resolve(decoder.decode(held.bytes)));
        continue;
      }
      const near =
        !group.length ||
        (parts[index].offset - end(group[group.length - 1]) <= NEIGHBOUR_GAP_BYTES &&
          end(index) - parts[group[0]].offset <= REMOTE_PREVIEW_CHUNK_BYTES);
      if (!near) {
        readTogether(group);
        group = [];
      }
      group.push(index);
    }
    if (group.length) readTogether(group);
  };

  /** Reads the parts `indexes`, which are held whole; not more than a page may hold. Answers how many bytes they are. */
  const wantAll = (indexes: readonly number[]): number => {
    const bytes = indexes.reduce((sum, index) => sum + parts[index].length, 0);
    if (bytes > REMOTE_PREVIEW_MAX_BYTES)
      throw new RemoteFileTooLargeError(t('This file is too large to preview over remote access.'));
    want(indexes);
    return bytes;
  };

  const namedIn = (text: string): number[] =>
    [...new Set(Array.from(text.matchAll(new RegExp(`${token}(\\d+)z`, 'g')), (match) => Number(match[1])))].sort(
      (one, other) => one - other
    );
  /** The part that is the whole of `address`, a `data:` URL, and its type, if one is. */
  const named = (address: string): { index: number; mime: string } | null => {
    const [, mime = '', index] = new RegExp(`^data:([^,]*);base64,${token}(\\d+)z$`).exec(address) ?? [];
    return index !== undefined && Number(index) < parts.length ? { index: Number(index), mime } : null;
  };
  return {
    named,
    /** Starts reading every part `text` of the page cannot be built without: all but those of `late`, its pictures'
     *  addresses. Answers how many bytes they are. */
    wantAllBut(late: readonly string[], text: string): number {
      const left = new Set(late.map((address) => named(address)?.index));
      return wantAll(namedIn(text).filter((index) => !left.has(index)));
    },
    /** The bytes of the file part `index` encodes. */
    async file(index: number): Promise<Uint8Array> {
      return bytesFromBase64(decoder.decode(await range(parts[index].offset, end(index))));
    },
    /** The file part `index` encodes, to be read piece by piece. */
    async bytes(index: number): Promise<MediaBytes> {
      const { offset, length } = parts[index];
      const end = decoder.decode(await piece(offset + length - 2, 2));
      const coded = length - (end.length - end.replace(/=+$/, '').length);
      return {
        size: Math.floor((coded * 3) / 4),
        async read(from, count, signal) {
          const start = Math.floor(from / 3);
          const text = await piece(
            offset + start * 4,
            Math.min(length, Math.ceil((from + count) / 3) * 4) - start * 4,
            signal
          );
          return bytesFromBase64(decoder.decode(text)).subarray(from - start * 3, from - start * 3 + count);
        },
      };
    },
    /** Lets go of the texts read so far. */
    letGo: (): void => texts.clear(),
    /** `html` with every part still named in it (a script's, a style's, a nested page's) put back. */
    async restore(html: string): Promise<string> {
      const left = namedIn(html);
      if (!left.length) return html;
      wantAll(left);
      const read = new Map(await Promise.all(left.map(async (index) => [index, await texts.get(index)] as const)));
      return html.replace(new RegExp(`${token}(\\d+)z`, 'g'), (_, index) => read.get(Number(index)) ?? '');
    },
  };
}

import { t } from './i18n';
import { translateRangeError } from './page-fetch-bridge';
import type { RemotePageCache, RemotePageText } from './remote-page-cache';
import {
  bytesFromBase64,
  type Call,
  rangeBytes,
  type RangeResult,
  readRangesAhead,
  REMOTE_PREVIEW_CHUNK_BYTES,
  RemoteFileChangedError,
} from './remote-file-range';

/** Page text between two parts read along with them rather than asked for around. */
const NEIGHBOUR_GAP_BYTES = 64 * 1024;

const decoder = new TextDecoder();

/** The large inline data the host left out of a page's text (`RemotePageText`), read from the page's file at `rel` as long
 *  as that is still the `version` the text was made of. */
export function createPageParts(
  paneCall: Call,
  rel: string,
  version: string | undefined,
  { text: page, token, parts }: RemotePageText,
  cache: RemotePageCache | undefined
) {
  const texts = new Map<number, Promise<string>>();
  const end = (index: number): number => parts[index].offset + parts[index].length;

  const range = async (from: number, to: number): Promise<Uint8Array> => {
    const out = new Uint8Array(to - from);
    const whole = await readRangesAhead(
      from,
      to,
      REMOTE_PREVIEW_CHUNK_BYTES,
      (offset, length) => paneCall<RangeResult>('previewProjectFileRange', ['', rel, null, offset, length]),
      (answer, offset, length) => {
        const data = rangeBytes(answer.data);
        if (answer.version !== version || data.length !== length) return false;
        out.set(data, offset - from);
        return true;
      }
    ).catch(translateRangeError);
    if (!whole) throw new RemoteFileChangedError(t('This file changed while it was being read.'));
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

  /** The part that is the whole of `address`, a `data:` URL, if one is. */
  const named = (address: string): number | null => {
    const index = new RegExp(`^data:[^,]*;base64,${token}(\\d+)z$`).exec(address)?.[1];
    return index !== undefined && Number(index) < parts.length ? Number(index) : null;
  };
  return {
    bytes: parts.reduce((sum, part) => sum + part.length, 0),
    named,
    /** Starts reading every part the page cannot be built without: all but those of `late`, its pictures' addresses. */
    wantAllBut(late: readonly string[]): void {
      const pictures = new Set(late.map(named));
      want(parts.map((_, index) => index).filter((index) => !pictures.has(index)));
    },
    /** The file part `index` encodes. */
    async file(index: number): Promise<{ bytes: Uint8Array; mime: string }> {
      const mime = new RegExp(`data:([^,"']*);base64,${token}${index}z`).exec(page)?.[1] ?? '';
      return { bytes: bytesFromBase64(decoder.decode(await range(parts[index].offset, end(index)))), mime };
    },
    /** `html` with every part still named in it (a script's, a style's, a nested page's) put back. */
    async restore(html: string): Promise<string> {
      const names = new RegExp(`${token}(\\d+)z`, 'g');
      const left = [...new Set(Array.from(html.matchAll(names), (match) => Number(match[1])))];
      if (!left.length) return html;
      want(left.sort((one, other) => one - other));
      const read = new Map(await Promise.all(left.map(async (index) => [index, await texts.get(index)] as const)));
      return html.replace(names, (_, index) => read.get(Number(index)) ?? '');
    },
  };
}

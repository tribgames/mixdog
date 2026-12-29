// A file of the PC read by this page itself: over the encrypted media lane where it is leased there (its worker keeps what comes,
// and goes on where a stream was cut off), else by the ranges of an ordinary call.
import type { PageFileBytes } from '../shared/visualize';
import { t } from './i18n';
import { onceConnected } from './remote-connection-state';
import type { LaneUrl } from './remote-media-lane';
import {
  concat,
  rangeBytes,
  type RangeResult,
  readRangesAhead,
  REMOTE_PREVIEW_CHUNK_BYTES,
  RemoteFileChangedError,
} from './remote-file-range';
import { blockBytes, type MediaBytes } from './remote-media-stream';

/** A file as the host described it: `version` is what its ranges name it by. */
export interface LeasedFile {
  size: number;
  version?: string;
  mtimeMs?: number;
  mediaAssetId?: string;
  mediaVersion?: string;
}

/** The URL of `file` on the lane, or '' where it is not leased there. */
export const laneOf = (file: Pick<LeasedFile, 'mediaAssetId' | 'mediaVersion'>, laneUrl?: LaneUrl): string =>
  (file.mediaAssetId && laneUrl?.(file.mediaAssetId, 'original', file.mediaVersion)) || '';

/** The whole of `file` over the lane, or null when that does not serve it. */
export async function laneFile(
  file: LeasedFile,
  laneUrl: LaneUrl | undefined,
  signal?: AbortSignal
): Promise<Uint8Array | null> {
  const lane = laneOf(file, laneUrl);
  if (!lane) return null;
  try {
    const response = await fetch(lane, { cache: 'no-store', signal });
    const bytes = response.ok ? new Uint8Array(await response.arrayBuffer()) : null;
    return bytes?.length === file.size ? bytes : null;
  } catch (error) {
    if (signal?.aborted) throw error;
    return null;
  }
}

async function readPiece(
  file: MediaBytes,
  offset: number,
  length: number,
  signal: AbortSignal,
  onBytes?: (count: number) => void
): Promise<Uint8Array> {
  const out = new Uint8Array(length);
  await readRangesAhead(
    offset,
    offset + length,
    REMOTE_PREVIEW_CHUNK_BYTES,
    (at, size) => onceConnected(() => file.read(at, size, signal), signal),
    (bytes, at) => {
      out.set(bytes, at - offset);
      onBytes?.(bytes.length);
      return true;
    }
  );
  return out;
}

/** What a page is handed of a large file at once. */
const PAGE_PIECE_BYTES = 4 * 1024 * 1024;

/** The file of `size` bytes that `open` opens, for a page that asks for it piece by piece; opened anew for each, so nothing of it
 *  is held between two. */
export async function pagePieces(
  size: number,
  open: () => MediaBytes,
  mime: string,
  signal: AbortSignal
): Promise<PageFileBytes> {
  const read = (offset: number, stop: AbortSignal): Promise<Uint8Array> =>
    readPiece(open(), offset, Math.min(PAGE_PIECE_BYTES, size - offset), stop);
  return { bytes: await read(0, signal), mime, rest: { size, read } };
}

/** What of a file read as a Blob is in memory at once: the browser may put down what it was given. */
const BLOB_PIECE_BYTES = 8 * 1024 * 1024;

/** `file` of any size as a Blob; a connection lost meanwhile is waited for. */
export async function fileBlob(
  file: MediaBytes,
  mime: string,
  { signal, onProgress }: { signal: AbortSignal; onProgress?(received: number, total: number): void }
): Promise<Blob> {
  const pieces: Blob[] = [];
  let received = 0;
  const onBytes = (count: number): void => {
    received += count;
    onProgress?.(received, file.size);
  };
  for (let at = 0; at < file.size; at += BLOB_PIECE_BYTES) {
    const length = Math.min(BLOB_PIECE_BYTES, file.size - at);
    pieces.push(new Blob([(await readPiece(file, at, length, signal, onBytes)) as BlobPart]));
  }
  return new Blob(pieces, { type: mime });
}

/** The bytes of `file` as its player asks for them; `range`: the ordinary call for a range of it. The lane takes part only for a file
 *  whose version its URL names: each piece is a request of its own. */
export function laneBytes(
  file: LeasedFile,
  laneUrl: LaneUrl | undefined,
  range: (offset: number, length: number, signal: AbortSignal) => Promise<RangeResult>
): MediaBytes {
  /** The lane URL that did not serve it: another session's is another. */
  let refused = '';
  return blockBytes(file.size, async (offset, length, signal) => {
    const lane = file.mediaVersion ? laneOf(file, laneUrl) : '';
    if (lane && lane !== refused) {
      try {
        const response = await fetch(lane, {
          headers: { Range: `bytes=${offset}-${offset + length - 1}` },
          cache: 'no-store',
          signal,
        });
        const bytes = response.status === 206 ? new Uint8Array(await response.arrayBuffer()) : null;
        if (bytes?.length === length) return bytes;
      } catch (error) {
        if (signal.aborted) throw error;
      }
      refused = lane;
    }
    const parts: Uint8Array[] = [];
    for (let at = offset; at < offset + length; ) {
      const answer = await range(at, offset + length - at, signal);
      const bytes = rangeBytes(answer.data);
      // A host before 1.5.6 names no version.
      const isSame = file.version ? answer.version === file.version : answer.mtimeMs === file.mtimeMs;
      if (!isSame || answer.size !== file.size || !bytes.length)
        throw new RemoteFileChangedError(t('This file changed while it was being read.'));
      parts.push(bytes);
      at += bytes.length;
    }
    return concat(parts);
  });
}

// A file of the PC read by this page itself: over the encrypted media lane where it is leased there (its worker keeps what comes,
// and goes on where a stream was cut off), else by the ranges of an ordinary call.
import { t } from './i18n';
import type { LaneUrl } from './remote-media-lane';
import { concat, rangeBytes, type RangeResult, RemoteFileChangedError } from './remote-file-range';
import { blockBytes, type MediaBytes } from './remote-media-stream';

/** A file as the host described it: `version` is what its ranges name it by. */
export interface LeasedFile {
  size: number;
  version?: string;
  mediaAssetId?: string;
  mediaVersion?: string;
}

const laneOf = (file: LeasedFile, laneUrl?: LaneUrl): string =>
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
      if (answer.version !== file.version || answer.size !== file.size || !bytes.length)
        throw new RemoteFileChangedError(t('This file changed while it was being read.'));
      parts.push(bytes);
      at += bytes.length;
    }
    return concat(parts);
  });
}

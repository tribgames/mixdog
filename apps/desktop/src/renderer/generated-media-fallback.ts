import { useEffect, useState } from 'react';
import type { MediaAssetRead, MediaKind } from './studio-support';
import { callCapability, type StudioApi } from './studio-support';
import { base64Bytes } from './studio-pane-support';

export type ReadMediaAsset = (assetId: string, options: Record<string, unknown>) => Promise<MediaAssetRead | null>;

async function readStillAsset(
  read: ReadMediaAsset,
  assetId: string,
  kind: MediaKind
): Promise<{ base64: string; mime: string } | null> {
  // A sound has no still.
  if (kind === 'audio') return null;
  const result = await read(
    assetId,
    kind === 'video' ? { variant: 'thumb', allowOriginal: false } : { variant: 'display', allowOriginal: true }
  );
  if (!result?.base64 || (kind === 'video' && result.downgraded)) return null;
  const mime = result.mime || 'image/png';
  return mime.startsWith('video/') || mime.startsWith('audio/') ? null : { base64: result.base64, mime };
}

/** A still: the display rendition of an image, the thumbnail of a clip.
 *  '' when the host returned none or a clip instead of a still. */
export async function readMediaStill(read: ReadMediaAsset, assetId: string, kind: MediaKind): Promise<string> {
  const still = await readStillAsset(read, assetId, kind);
  return still ? `data:${still.mime};base64,${still.base64}` : '';
}

/** The same still as an object URL ('' when none; the caller revokes it). */
async function readMediaStillObjectUrl(read: ReadMediaAsset, assetId: string, kind: MediaKind): Promise<string> {
  const still = await readStillAsset(read, assetId, kind);
  return still ? URL.createObjectURL(new Blob([base64Bytes(still.base64)], { type: still.mime })) : '';
}

export interface GeneratedMediaFallback {
  /** Object URL of the still ('' until read, or when unavailable); revoked
   *  when the asset changes or the card unmounts. Whole clips never ride RPC. */
  still: string;
}

/** The RPC-read still of an asset, active only while `enabled` (no lane URL).
 *  Video and audio clips never fall back to an inline-original RPC read. */
export function useGeneratedMediaFallback(
  api: StudioApi | undefined,
  assetId: string,
  kind: MediaKind,
  enabled: boolean
): GeneratedMediaFallback {
  const [still, setStill] = useState('');
  const read: ReadMediaAsset = (id, options) =>
    callCapability(api, 'readMediaAsset', [id, options]) as Promise<MediaAssetRead | null>;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the read closes over api, which only changes with the connection; the still is per asset.
  useEffect(() => {
    if (!enabled) return;
    let active = true;
    let owned = '';
    readMediaStillObjectUrl(read, assetId, kind).then(
      (url) => {
        if (!url) return;
        if (!active) {
          URL.revokeObjectURL(url);
          return;
        }
        owned = url;
        setStill(url);
      },
      () => undefined
    );
    return () => {
      active = false;
      if (!owned) return;
      const revoked = owned;
      owned = '';
      setStill((current) => (current === revoked ? '' : current));
      URL.revokeObjectURL(revoked);
    };
  }, [enabled, assetId, kind]);
  return { still: enabled ? still : '' };
}

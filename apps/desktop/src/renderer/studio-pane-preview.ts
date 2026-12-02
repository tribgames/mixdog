import { useEffect, useRef, useState } from 'react';
import { callCapability, type MediaAsset, type MediaAssetRead, type StudioApi } from './studio-support';
import { rawNotice, type ScreenNotice } from './ErrorNotice';
import type { useStudioMediaUrls } from './studio-media-state';

type StudioMediaUrls = ReturnType<typeof useStudioMediaUrls>;

/** The RPC preview of one work: its data URL once read, or that the read failed. */
export interface StudioPreview {
  assetId: string;
  url: string;
  failed: boolean;
}

const NO_PREVIEW: StudioPreview = { assetId: '', url: '', failed: false };

/** `preview`'s picture when it belongs to `assetId`: another work's pixels never stand in for it. */
export function studioPreviewFor(preview: StudioPreview, assetId: string): StudioPreview {
  return preview.assetId === assetId ? preview : { ...NO_PREVIEW, assetId };
}

/** Selected asset preview. With a byte-lane URL the DOM loads it directly;
 *  this RPC payload is only the fallback for a host without that lane (no
 *  asset id while the DOM loads it or nothing is selected). */
export function useStudioSelectedPreview(
  api: StudioApi,
  assetUrl: StudioMediaUrls['assetUrl'],
  laneReady: StudioMediaUrls['laneReady'],
  selected: MediaAsset | null,
  setError: (error: ScreenNotice) => void
): StudioPreview {
  const [preview, setPreview] = useState<StudioPreview>(NO_PREVIEW);
  const previewToken = useRef(0);
  useEffect(() => {
    const token = ++previewToken.current;
    // While the lane probe is in flight the RPC fallback would race it and
    // pull a payload the DOM is about to fetch itself.
    if (!selected || laneReady === null || assetUrl(selected.id, selected.kind === 'image' ? 'display' : 'original')) {
      setPreview(NO_PREVIEW);
      return;
    }
    void (async () => {
      try {
        const result = (await callCapability(api, 'readMediaAsset', [
          selected.id,
          {
            variant: selected.kind === 'image' ? 'display' : 'original',
            allowOriginal: true,
          },
        ])) as MediaAssetRead | null;
        if (token !== previewToken.current) return;
        setPreview(
          result?.base64
            ? { assetId: selected.id, url: `data:${result.mime || 'image/png'};base64,${result.base64}`, failed: false }
            : { assetId: selected.id, url: '', failed: true }
        );
      } catch (reason) {
        if (token !== previewToken.current) return;
        setPreview({ assetId: selected.id, url: '', failed: true });
        setError(rawNotice(reason));
      }
    })();
  }, [api, assetUrl, laneReady, selected, setError]);
  return preview;
}

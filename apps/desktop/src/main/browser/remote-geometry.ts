import type { RemoteWebrtcGeometry } from '../../shared/remote-webrtc';
import type { BrowserGuestCdp } from './cdp';
import { CDP_ANSWERED_LATE } from './host-types';

/** What the page lays out at, from Page.getLayoutMetrics. */
export interface RemotePageMetrics {
  cssWidth: number;
  cssHeight: number;
  /** Device pixels per CSS pixel: display scale × zoom, or the emulated one. */
  devicePixelRatio: number;
}

export interface RemoteLockedGeometry {
  geometry: RemoteWebrtcGeometry;
  /** Changes exactly when the capture must restart. */
  key: string;
}

const evenFloor = (value: number): number => Math.max(2, Math.floor(value / 2) * 2);

/** Lock `metrics` as generation `generation`, as its `pictures` show it: at the video's even size. */
export function lockRemoteGeometry(
  metrics: RemotePageMetrics,
  pictures: { width: number; height: number },
  generation: number
): RemoteLockedGeometry {
  const cssWidth = Math.max(1, Math.round(metrics.cssWidth));
  const cssHeight = Math.max(1, Math.round(metrics.cssHeight));
  const ratio = metrics.devicePixelRatio > 0 ? metrics.devicePixelRatio : 1;
  const pixelWidth = evenFloor(pictures.width);
  const pixelHeight = evenFloor(pictures.height);
  return {
    geometry: { generation, cssWidth, cssHeight, deviceScaleFactor: ratio, pixelWidth, pixelHeight },
    key: `${cssWidth}x${cssHeight}@${ratio}:${pixelWidth}x${pixelHeight}`,
  };
}

/** `visualViewport` is in device pixels, `cssVisualViewport` in CSS pixels, both without scrollbars. Null when unreadable. */
export async function readRemotePagePixelRatio(
  cdp: Pick<BrowserGuestCdp, 'call'>,
  guest: Electron.WebContents
): Promise<number | null> {
  const metrics = await cdp.call<{
    cssVisualViewport?: { clientWidth: number };
    visualViewport?: { clientWidth: number };
  }>(guest, 'Page.getLayoutMetrics', {}, undefined, CDP_ANSWERED_LATE);
  const css = metrics.cssVisualViewport?.clientWidth;
  const device = metrics.visualViewport?.clientWidth;
  if (!css || !device || css <= 0 || device <= 0) return null;
  // Rounded to the thousandth, as the drive viewport rounds its scale.
  return Math.round((device / css) * 1_000) / 1_000;
}

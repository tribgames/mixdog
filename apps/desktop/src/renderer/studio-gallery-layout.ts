import type { MediaAsset, MediaJob } from './studio-support';

/** An audio tile is a wide strip: no picture sets its shape. */
const AUDIO_TILE_RATIO = 2;

export function mediaFrameRatio(
  media: Pick<MediaAsset, 'kind' | 'options'> | Pick<MediaJob, 'kind' | 'options'>
): number {
  if (media.kind === 'audio') return AUDIO_TILE_RATIO;
  return parseAspect(String(media.options?.aspectRatio || '')) || (media.kind === 'video' ? 16 / 9 : 1);
}

/** '16:9' → 1.78; 'auto' or anything unparsable → 0 (caller picks a default). */
function parseAspect(value: string): number {
  const match = /^(\d+)\s*:\s*(\d+)$/.exec(String(value || '').trim());
  if (!match) return 0;
  const width = Number(match[1]);
  const height = Number(match[2]);
  return width > 0 && height > 0 ? width / height : 0;
}

export interface JustifiedTile {
  asset: MediaAsset;
  width: number;
  height: number;
}

// Task uses an 800px outer column with a 32px composer inset on each side.
// Studio tiles occupy that same inner line, rather than protruding to the
// outer column edges.
export const STUDIO_GRID_MAX_WIDTH = 736;
export const STUDIO_GRID_GAP = 12;

/** The columns a density step stands for: as many on a PC, two fewer across a phone. */
export function studioGridColumns(step: number, phone: boolean): number {
  return phone ? Math.max(1, step - 2) : step;
}

/** Exact target height for a gallery density step. Keeping the fractional
 *  pixel is important: rounding 3-up down by one third made three square
 *  tiles total 735px, so the row solver incorrectly admitted a fourth tile. */
export function studioTargetRowHeight(columns: number, width = STUDIO_GRID_MAX_WIDTH, gap = STUDIO_GRID_GAP): number {
  const count = Math.max(1, Math.trunc(columns) || 1);
  return Math.max(1, (Math.max(1, width) - gap * (count - 1)) / count);
}

/** `nearest`: a row breaks where its height comes closest to the target, before or after the work that fills it. Few
 *  columns need it: one more work in a row of two would halve every picture in it. */
export function justifiedRows(
  assets: MediaAsset[],
  ratios: Record<string, number>,
  containerWidth: number,
  targetHeight: number,
  gap = 12,
  packingWidth = containerWidth,
  nearest = false
): JustifiedTile[][] {
  const width = Math.max(1, containerWidth);
  const packWidth = Math.max(1, packingWidth);
  const rows: JustifiedTile[][] = [];
  let current: MediaAsset[] = [];
  let ratioSum = 0;
  // Height of the last SOLVED row: the trailing row matches it instead of the
  // raw target, otherwise a short last row towers over the rows above it.
  let solvedHeight = 0;

  const flush = (isLast: boolean) => {
    if (!current.length) return;
    const gaps = gap * (current.length - 1);
    let height = (width - gaps) / ratioSum;
    if (isLast) {
      const cap = (nearest ? 0 : solvedHeight) || targetHeight;
      if (height > cap) height = cap;
    } else {
      solvedHeight = height;
    }
    rows.push(
      current.map((asset) => ({
        asset,
        width: (ratios[asset.id] || 1) * height,
        height,
      }))
    );
    current = [];
    ratioSum = 0;
  };

  // A target as high as the line is wide is one column: every work fills it, whatever its shape.
  const single = nearest && targetHeight >= packWidth;
  const heightOf = (count: number, ratio: number) => (width - gap * (count - 1)) / ratio;
  for (const asset of assets) {
    const ratio = ratios[asset.id] || 1;
    if (nearest && current.length && (ratioSum + ratio) * targetHeight + gap * current.length >= packWidth) {
      const without = heightOf(current.length, ratioSum) / targetHeight;
      const withIt = heightOf(current.length + 1, ratioSum + ratio) / targetHeight;
      if (Math.abs(Math.log(without)) < Math.abs(Math.log(withIt))) flush(false);
    }
    current.push(asset);
    ratioSum += ratio;
    const gaps = gap * (current.length - 1);
    // A dock animation changes the solved width every frame. Packing against
    // a stable width keeps the same assets in each row while their dimensions
    // interpolate, instead of throwing a tile between rows mid-transition.
    if (single || ratioSum * targetHeight + gaps >= packWidth) flush(false);
  }
  flush(true);
  return rows;
}

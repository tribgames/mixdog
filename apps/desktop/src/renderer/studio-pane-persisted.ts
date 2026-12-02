import { useState } from 'react';
import { mediaFrameRatio } from './studio-gallery-layout';
import type { MediaAsset } from './studio-support';
import { DISMISSED_JOBS_KEY, RATIO_CACHE_KEY, TILE_SIZE_KEY, TILE_SIZES } from './studio-pane-support';

const MAX_DISMISSED_JOBS = 200;

/** Failed/recovered job tiles the user dismissed, kept across Studio reopens and reloads. */
export function readDismissedStudioJobs(): Set<string> {
  try {
    const raw = JSON.parse(window.localStorage.getItem(DISMISSED_JOBS_KEY) || '[]');
    if (!Array.isArray(raw)) return new Set();
    return new Set(raw.filter((entry): entry is string => typeof entry === 'string' && entry.length > 0));
  } catch {
    return new Set();
  }
}

export function updateDismissedStudioJobs(add: readonly string[], remove: readonly string[] = []): void {
  if (!add.length && !remove.length) return;
  try {
    const stored = readDismissedStudioJobs();
    for (const id of remove) stored.delete(id);
    for (const id of add) {
      stored.delete(id);
      stored.add(id);
    }
    const list = [...stored];
    const bounded = list.length > MAX_DISMISSED_JOBS ? list.slice(list.length - MAX_DISMISSED_JOBS) : list;
    window.localStorage.setItem(DISMISSED_JOBS_KEY, JSON.stringify(bounded));
  } catch {
    // Dismissed job persistence is a convenience.
  }
}

/** Gallery density (top-right control), remembered across sessions. */
export function useStudioTileSize(): [number, (next: number) => void] {
  const [tileSize, setTileSize] = useState<number>(() => {
    const stored = Number(window.localStorage.getItem(TILE_SIZE_KEY));
    return TILE_SIZES.includes(stored as (typeof TILE_SIZES)[number]) ? stored : TILE_SIZES[1];
  });
  const updateTileSize = (next: number) => {
    setTileSize(next);
    try {
      window.localStorage.setItem(TILE_SIZE_KEY, String(next));
    } catch {
      // Density is a convenience.
    }
  };
  return [tileSize, updateTileSize];
}

export function useStudioThumbRatios(): [Record<string, number>, (asset: MediaAsset) => void] {
  const [ratios, setRatios] = useState<Record<string, number>>(() => {
    try {
      const raw = JSON.parse(window.localStorage.getItem(RATIO_CACHE_KEY) || '{}');
      return raw && typeof raw === 'object' ? (raw as Record<string, number>) : {};
    } catch {
      return {};
    }
  });
  const rememberRatio = (asset: MediaAsset) => {
    setRatios((current) => {
      if (current[asset.id]) return current;
      const next = { ...current, [asset.id]: mediaFrameRatio(asset) };
      try {
        window.localStorage.setItem(RATIO_CACHE_KEY, JSON.stringify(next));
      } catch {
        // Ratio cache is a convenience.
      }
      return next;
    });
  };
  return [ratios, rememberRatio];
}

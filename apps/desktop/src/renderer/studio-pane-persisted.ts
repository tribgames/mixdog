import { useState } from 'react';
import { catalogStorageKey } from './catalog-storage-scope';
import { mediaFrameRatio } from './studio-gallery-layout';
import type { MediaAsset } from './studio-support';
import { DISMISSED_JOBS_KEY, RATIO_CACHE_KEY, TILE_SIZE_KEY, TILE_SIZES } from './studio-pane-support';

const MAX_DISMISSED_JOBS = 200;

function dismissedJobsStorageKey(): string {
  return catalogStorageKey(DISMISSED_JOBS_KEY);
}

/** Failed/recovered job tiles the user dismissed, kept across Studio reopens and reloads. */
export function readDismissedStudioJobs(): Set<string> {
  try {
    const raw = JSON.parse(window.localStorage.getItem(dismissedJobsStorageKey()) || '[]');
    if (!Array.isArray(raw)) return new Set();
    return new Set(raw.filter((entry): entry is string => typeof entry === 'string' && entry.length > 0));
  } catch {
    return new Set();
  }
}

export function updateDismissedStudioJobs(add: readonly string[], remove: readonly string[] = []): void {
  if (!add.length && !remove.length) return;
  try {
    const key = dismissedJobsStorageKey();
    const stored = readDismissedStudioJobs();
    let changed = false;
    for (const id of remove) {
      if (stored.delete(id)) changed = true;
    }
    for (const id of add) {
      stored.delete(id);
      stored.add(id);
      changed = true;
    }
    if (!changed) return;
    const list = [...stored];
    const bounded = list.length > MAX_DISMISSED_JOBS ? list.slice(list.length - MAX_DISMISSED_JOBS) : list;
    window.localStorage.setItem(key, JSON.stringify(bounded));
  } catch {
    // Dismissed job persistence is a convenience.
  }
}

/** Drops dismissed IDs that the core no longer reports in a full mediaJobs snapshot. */
export function pruneDismissedStudioJobs(liveIds: ReadonlySet<string>): void {
  try {
    const key = dismissedJobsStorageKey();
    const stored = readDismissedStudioJobs();
    if (!stored.size) return;
    const kept = [...stored].filter((id) => liveIds.has(id));
    if (kept.length === stored.size) return;
    window.localStorage.setItem(key, JSON.stringify(kept));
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

function storedThumbRatios(): Record<string, number> {
  try {
    const raw = JSON.parse(window.localStorage.getItem(RATIO_CACHE_KEY) || '{}');
    return raw && typeof raw === 'object' ? (raw as Record<string, number>) : {};
  } catch {
    return {};
  }
}

export function useStudioThumbRatios(): [Record<string, number>, (asset: MediaAsset) => void] {
  const [ratios, setRatios] = useState<Record<string, number>>(storedThumbRatios);
  const rememberRatio = (asset: MediaAsset) => {
    setRatios((current) => {
      if (current[asset.id]) return current;
      // Another window's Studio keeps its ratios in the same place.
      const next = { ...storedThumbRatios(), ...current, [asset.id]: mediaFrameRatio(asset) };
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

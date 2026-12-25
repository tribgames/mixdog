import { catalogStorageKey } from './catalog-storage-scope';

const DISMISSED_JOBS_KEY = 'mixdog.studio-dismissed-jobs';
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

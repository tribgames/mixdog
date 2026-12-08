import { isActiveResize, onActiveResizeEnd } from './resize-gesture';

type TranscriptWidthSyncOptions = { dockInset?: boolean };

/** Every mounted transcript's width re-measure. */
const transcriptWidthSyncs = new Set<(options?: TranscriptWidthSyncOptions) => void>();

/** Re-measures, in the caller's task, every mounted transcript whose viewport
 *  width changed (and optionally forces a pre-paint dock inset check). */
export function syncTranscriptWidths(options?: TranscriptWidthSyncOptions): void {
  for (const sync of transcriptWidthSyncs) sync(options);
}

/** Adds one list's re-measure to syncTranscriptWidths; returns its removal. */
export function registerTranscriptWidthSync(sync: (options?: TranscriptWidthSyncOptions) => void): () => void {
  transcriptWidthSyncs.add(sync);
  return () => {
    transcriptWidthSyncs.delete(sync);
  };
}

/** Runs `sync` whenever the box of `viewport` is laid out at another size (the sync itself passes over a size whose
 *  width it already holds); returns the end of the watch. */
export function observeTranscriptWidth(viewport: Element | null, sync: () => void): () => void {
  if (!viewport || typeof ResizeObserver !== 'function') return () => {};
  let deferred = false;
  const observer = new ResizeObserver(() => {
    if (isActiveResize()) {
      deferred = true;
      return;
    }
    sync();
  });
  const stopResizeWatch = onActiveResizeEnd(() => {
    if (!deferred) return;
    deferred = false;
    sync();
  });
  observer.observe(viewport);
  return () => {
    stopResizeWatch();
    observer.disconnect();
  };
}

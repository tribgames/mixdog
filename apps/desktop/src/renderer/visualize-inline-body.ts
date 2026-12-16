import { useEffect, useState } from 'react';

import type { VisualizeInlineContent, VisualizePaneView, VisualizeTabView } from '../shared/visualize';
import { registerIdleReclaim } from './idle-reclaim';
import { enforceRendererCacheBudget, registerBudgetedCache } from './renderer-cache-budget';

type ReadInline = (sessionId: string, tabId: string, index: number) => Promise<VisualizeInlineContent>;

/** Reads kept per session/tab/revision/pane; a failed read is dropped so the
 *  next showing asks again. */
const MAX_KEPT = 32;
const reads = new Map<string, Promise<VisualizeInlineContent>>();
/** Source length of each settled read, in chars. */
const sourceChars = new Map<string, number>();
let keptChars = 0;

function forget(key: string): void {
  keptChars -= sourceChars.get(key) ?? 0;
  sourceChars.delete(key);
  reads.delete(key);
}

/** Drop settled reads, oldest first, until at most `targetChars` remain; a read in flight stays. */
function trimInlineReads(targetChars: number): void {
  for (const key of [...sourceChars.keys()]) {
    if (keptChars <= targetChars) return;
    forget(key);
  }
}

registerBudgetedCache({ name: 'visualize-inline-bodies', chars: () => keptChars, trim: trimInlineReads });
registerIdleReclaim(() => trimInlineReads(0));

export function pruneVisualizeInlineBodies(sessionId: string, tabs: readonly VisualizeTabView[]): void {
  const prefix = `${sessionId}\0`;
  for (const key of reads.keys()) {
    if (key.startsWith(prefix) && !tabs.some((tab) => key.startsWith(`${prefix}${tab.id}\0${tab.revision}\0`))) {
      forget(key);
    }
  }
}

export function visualizeInlineDeferred(pane: Pick<VisualizePaneView, 'inline'>): boolean {
  return pane.inline?.deferred === true;
}

/** The pane's inline content with its source, read from the host when the
 *  snapshot left it out. */
export function readVisualizeInlineBody(
  pane: VisualizePaneView,
  at: { sessionId: string; tabId: string; revision: number; index: number },
  read: ReadInline | undefined = globalThis.window?.mixdogDesktop?.visualizePaneInline
): Promise<VisualizeInlineContent> {
  if (!pane.inline) return Promise.reject(new Error('This visualize pane has no inline content.'));
  if (!visualizeInlineDeferred(pane)) return Promise.resolve(pane.inline);
  if (!read) return Promise.reject(new Error('Source unavailable'));
  const key = [at.sessionId, at.tabId, at.revision, at.index].join('\0');
  const kept = reads.get(key);
  if (kept) return kept;
  const next = read(at.sessionId, at.tabId, at.index);
  reads.set(key, next);
  next.then(
    (inline) => {
      if (reads.get(key) !== next) return;
      const chars = inline.source?.length ?? 0;
      sourceChars.set(key, chars);
      keptChars += chars;
      enforceRendererCacheBudget();
    },
    () => {
      if (reads.get(key) === next) forget(key);
    }
  );
  while (reads.size > MAX_KEPT) forget(reads.keys().next().value as string);
  return next;
}

/** `pane` with its inline source in place: the pane itself when nothing was
 *  left out, null while the read runs, or the read's error. */
export function useVisualizeInlinePane(
  pane: VisualizePaneView,
  at: { sessionId: string; tabId: string; revision: number; index: number }
): { pane: VisualizePaneView | null; error: string } {
  const deferred = visualizeInlineDeferred(pane);
  const [loaded, setLoaded] = useState<{ key: string; pane: VisualizePaneView | null; error: string }>({
    key: '',
    pane: null,
    error: '',
  });
  const key = [at.sessionId, at.tabId, at.revision, at.index].join('\0');
  // biome-ignore lint/correctness/useExhaustiveDependencies: keyed on the pane's identity (key) and whether it was left out
  useEffect(() => {
    if (!deferred) return undefined;
    let alive = true;
    readVisualizeInlineBody(pane, at).then(
      (inline) => alive && setLoaded({ key, pane: { ...pane, inline }, error: '' }),
      (reason: unknown) =>
        alive && setLoaded({ key, pane: null, error: reason instanceof Error ? reason.message : String(reason) })
    );
    return () => {
      alive = false;
    };
  }, [key, deferred]);
  if (!deferred) return { pane, error: '' };
  return loaded.key === key ? { pane: loaded.pane, error: loaded.error } : { pane: null, error: '' };
}

/** Test seam: forget every read. */
export function resetVisualizeInlineBodies(): void {
  reads.clear();
  sourceChars.clear();
  keptChars = 0;
}

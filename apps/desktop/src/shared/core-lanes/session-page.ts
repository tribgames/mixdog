import type { ProtocolClient, SessionFold } from '../../../../../packages/protocol-client/src/index.ts';

/** The folds a page's own snapshot brought with fewer core items than the page asked for, by `origin` (it goes with the fold):
 *  the core's view of the thread ends where such a fold begins. Only `pageLanded` adds one, for a caller that names what was
 *  asked. */
const cameShort = new WeakSet<object>();

/** The window, in core items, a page of `limit` rows asks of a fold that shows `shown` rows: the rows asked beyond those shown, past
 *  the items the fold holds (`SessionFold.coreItems`: thinking with no word folds to no row, a run of tool calls to one card). 0: the
 *  fold answers as it is, holding the thread's start or showing that many rows already; there is nothing to ask the core. null:
 *  nothing older can join it (`cameShort`); older rows are read by position. */
export function pageWindow(fold: SessionFold, shown: number, limit: number): number | null {
  if (limit <= shown || fold.history !== 'older') return 0;
  if (fold.origin && cameShort.has(fold.origin)) return null;
  return (fold.coreItems?.length ?? 0) + limit - shown;
}

/** Whether `after` holds history older than `before` did: the item `before`'s window began at lies inside `after`'s, past its
 *  first, or `after` holds the thread's start. Read from the two folds alone: a window that moved toward newer history, was cut
 *  back, or belongs to the thread opened again is no page.
 *
 *  `asked` is the window the page asked for, and is given only by a caller for which `after` is the fold that page's own snapshot
 *  brought, as it was folded: such a fold holding fewer items is where the core's view ends (`cameShort`). A caller that cannot
 *  tell its snapshot from another fold of the thread gives none. */
export function pageLanded(before: SessionFold, after: SessionFold | undefined, asked?: number): boolean {
  if (!after) return false;
  if (asked !== undefined && after.origin && after.origin !== before.origin && (after.coreItems?.length ?? 0) < asked)
    cameShort.add(after.origin);
  if (after.history !== 'older') return true;
  const start = before.coreItems?.[0];
  // A window that held nothing (a rewind above it took all it had) gains history with any item.
  if (start === undefined) return (after.coreItems?.length ?? 0) > 0;
  return (after.coreItems?.indexOf(start) ?? -1) > 0;
}

/** The core's `hostState` key `remoteSession` as this client's section store holds it. */
export const remoteSession = (scoped: object): unknown =>
  (scoped as ProtocolClient<SessionFold>).store.section('hostState', 'remoteSession')?.value;

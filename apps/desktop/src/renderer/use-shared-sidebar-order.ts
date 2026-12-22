import { useEffect, useMemo } from 'react';
import { setSharedSidebarOrder, shareSidebarOrderIfNone, sharedSidebarOrder, useBotOrder } from './bot-order-store';
import { useKeptOrder } from './session-sidebar-motion';
import { mergeNewAtDefault, usePersistedListOrder } from './use-persisted-list-order';

/** A Sessions sidebar order (`prefix`: its sections or its project folders)
 *  that the desktop and every paired phone share through the host's stored
 *  list. Until one is shared, the device shows the order it kept itself
 *  (`storageKey`); a drop shares the order shown, and the device keeps it too
 *  for a host that stores none. */
export function useSharedSidebarOrder(
  prefix: string,
  storageKey: string,
  ids: readonly string[],
  options: {
    dropAnchor?: string;
    placeNewAtDefault?: boolean;
    /** usePersistedListOrder's `accepts`: here, which ids are shown to drop on or step past. */
    accepts?(sourceId: string, targetId: string): boolean;
  } = {}
) {
  const { dropAnchor, placeNewAtDefault, accepts } = options;
  const stored = useBotOrder();
  const own = usePersistedListOrder(storageKey, ids, { placeNewAtDefault });
  // `stored` holds every shared order in one list, so it is new for a bot's move too.
  const shown = useKeptOrder(
    useMemo(() => {
      const shared = sharedSidebarOrder(prefix, own.orderedIds, stored);
      if (!shared) return own.orderedIds;
      // An id the shared order does not name (a new project, a section another
      // device never showed) takes the place this device gives it.
      if (placeNewAtDefault) return mergeNewAtDefault(shared, own.orderedIds);
      const named = new Set(shared);
      return [...shared, ...own.orderedIds.filter((id) => !named.has(id))];
    }, [prefix, own.orderedIds, stored, placeNewAtDefault])
  );
  // A device brings the order it kept before orders were shared to a host that
  // holds none; once the host holds one, every device follows it.
  useEffect(() => {
    if (window.localStorage.getItem(storageKey) === null) return;
    void shareSidebarOrderIfNone(prefix, own.orderedIds);
  }, [prefix, storageKey, own.orderedIds]);
  return usePersistedListOrder(storageKey, shown, {
    dropAnchor,
    accepts,
    onCommit: (next) => {
      try {
        window.localStorage.setItem(storageKey, JSON.stringify(next));
      } catch {
        /* list order is a convenience only */
      }
      setSharedSidebarOrder(prefix, next);
    },
  });
}

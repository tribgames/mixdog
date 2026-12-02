import { navigationKey } from './text-format';
import type { PaneLeaf } from './pane-layout';

/** The Studio tab a rail click brings forward: the focused pane's active
 *  Studio tab, else a pane's active one, else the focused pane's newest, else
 *  any pane's newest. Null when no Studio tab is open. */
export function findStudioTab(
  leaves: readonly PaneLeaf[],
  focusedLeafId: string
): { leafId: string; key: string } | null {
  const studioKeys = (leaf: PaneLeaf) =>
    leaf.tabs.filter((tab) => tab.kind === 'studio').map((tab) => navigationKey(tab));
  const ordered = [
    ...leaves.filter((leaf) => leaf.id === focusedLeafId),
    ...leaves.filter((leaf) => leaf.id !== focusedLeafId),
  ];
  for (const leaf of ordered) {
    if (studioKeys(leaf).includes(leaf.activeKey)) return { leafId: leaf.id, key: leaf.activeKey };
  }
  for (const leaf of ordered) {
    const newest = studioKeys(leaf).at(-1);
    if (newest) return { leafId: leaf.id, key: newest };
  }
  return null;
}

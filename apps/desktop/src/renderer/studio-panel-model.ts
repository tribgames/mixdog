import { navigationKey } from './text-format';
import type { PaneLeaf } from './pane-layout';

/** The conversation the focused pane holds behind the Studio tab in front of it: its session, else its draft.
 *  Null when Studio is not in front there or the pane holds no conversation. */
export function conversationBehindStudio(
  leaves: readonly PaneLeaf[],
  focusedLeafId: string
): { leafId: string; key: string; sessionId: string } | null {
  const leaf = leaves.find((candidate) => candidate.id === focusedLeafId);
  if (!leaf?.tabs.some((tab) => tab.kind === 'studio' && navigationKey(tab) === leaf.activeKey)) return null;
  const behind = leaf.tabs.findLast((tab) => tab.kind === 'session') ?? leaf.tabs.findLast((tab) => tab.kind === 'new');
  if (!behind) return null;
  return { leafId: leaf.id, key: navigationKey(behind), sessionId: behind.kind === 'session' ? behind.id : '' };
}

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

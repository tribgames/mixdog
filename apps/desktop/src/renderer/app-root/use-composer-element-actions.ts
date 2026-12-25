import { useMemo } from 'react';
import type { ComposerElementActions, ComposerOpenView } from '../composer-element-actions';
import { useStableEvent } from '../use-stable-event';
import type { AppWorkbenchHubs } from './use-app-workbench-hubs';
import type { AppWorkspaceShell } from './use-app-workspace-shell';

export function useComposerElementActionValues(
  { shellPanels, sideDocks, paneWorkspace }: AppWorkspaceShell,
  { selectWorkbenchSideView, sideViewDescriptors: descriptors }: AppWorkbenchHubs
): ComposerElementActions {
  const { paneSideDocks, sideViewPlaces } = sideDocks;
  const views = sideDocks.workbenchSideLayout.layout.right;
  const openView = useStableEvent((view: ComposerOpenView, leafId: string, projectPath: string) => {
    paneWorkspace.focusLeaf(leafId);
    if (view !== 'files') {
      selectWorkbenchSideView(view, leafId);
      return;
    }
    if (sideViewPlaces.showInSidePanel('files', leafId)) return;
    const { folder } = paneSideDocks.entryFor(leafId);
    paneSideDocks.openFolder(leafId, projectPath, folder?.project === projectPath ? folder.rel : '');
  });
  const openSessions = useStableEvent(() => {
    shellPanels.closeSidebarPanels();
    sideViewPlaces.showSideView('sessions');
  });
  const openUsage = useStableEvent(() => shellPanels.openConversationCommandSurface('stats'));
  return useMemo(
    () => ({ openView, openSessions, openUsage, views, descriptors }),
    [openView, openSessions, openUsage, views, descriptors]
  );
}

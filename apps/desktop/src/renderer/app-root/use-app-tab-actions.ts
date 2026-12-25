import type React from 'react';
import { useEffect } from 'react';
import type { PullRequestOpenHandler } from '../PullRequestsPane';
import type { SourceControlDiffRequest } from '../SourceControlDock';
import type { WorkspaceSelection, WorkspaceTab } from '../navigation';
import { showLocalizedErrorToast } from '../desktop-toasts';
import { t } from '../i18n';
import { isStoredViewShown } from '../remote-connection-state';
import { isRemoteHostRenderer } from '../remote-ui-projection';
import { storedViewRefusal } from '../stored-view-refusal';
import { isSshConnectionWindow } from '../desktop-connection';
import { navigationKey, newBrowserSelection, newStudioSelection, newTerminalSelection } from '../text-format';
import { onBrowserMainRequested, type BrowserMainRequest } from '../browser-main-request';
import { canSplitPaneSize, paneActiveSelection, type PaneLeaf } from '../pane-layout';
import type { usePaneWorkspace } from '../pane-workspace-state';
import { beginStudioLoad, reportStudioLoadStage } from '../renderer-load-metrics';
import { loadStudioViewModule } from '../studio-loader';
import { prefetchBrowserPane, prefetchDiffView, prefetchEditorPane, prefetchTerminalPane } from '../lazy-widgets';
import { conversationBehindStudio, findStudioTab } from '../studio-panel-model';
import { focusPanelWindow, focusTabWindow } from '../separate/out-parts';
import { getSessionTabMode } from '../session-tab-mode';
import { useAgentBrowserSurfaceRequests } from '../use-agent-browser-surface-requests';
import { browserSurfaceRevealPlan, type SurfaceOwnerSources } from '../session-browser-policy';
import { agentPoolStore } from '../agent-activity-model';
import { openSessionTerminalTab } from '../session-terminal-tabs';
import type { DesktopSessionSummary } from '../../shared/contract';
import { requestTerminalFocus } from '../terminal-command-request';
import { useStableEvent } from '../use-stable-event';
import { useShownView, viewLabel } from '../view-change-log';
import { desktopFeatureEnabled } from '../desktop-feature-config';
import type { useAppSideDocks } from '../use-app-side-docks';
import type { useSessionPaneSurfaces } from '../use-session-pane-surfaces';
import { useSessionSurfaceReveals } from './use-session-surface-reveals';
import { cleanDiffTarget, paneSize } from './workspace-targets';

interface UseAppTabActionsOptions {
  paneWorkspace: ReturnType<typeof usePaneWorkspace>;
  setTabs: React.Dispatch<React.SetStateAction<WorkspaceTab[]>>;
  closeSidebarPanels: () => void;
  setSessionSideSurface: (sessionId: string, surface: 'terminal' | 'browser') => void;
  paneSideDocks: ReturnType<typeof useAppSideDocks>['paneSideDocks'];
  closePaneRightRegion: ReturnType<typeof useAppSideDocks>['closePaneRightRegion'];
  /** Terminal attached in the side panel opens there while the pane's panel can show it. */
  showTerminalInSidePanel?: ReturnType<typeof useAppSideDocks>['sideViewPlaces']['showTerminalInSidePanel'];
  sessionPaneSurfaces: ReturnType<typeof useSessionPaneSurfaces>;
  openFileTab: (
    project: string,
    rel: string,
    line?: number,
    accessToken?: string,
    preview?: boolean,
    mode?: 'preview' | 'pinned'
  ) => void;
  openSession: (sessionId: string, force?: boolean, title?: string, replaceKey?: string) => Promise<void>;
  /** Single-tab mode: the pane whose side dock diffs open in ('' or absent:
   *  main tabs). */
  singleTabLeaf?: () => string;
  activeProjectPath: string;
  /** Opens the project file search (quick open). */
  openQuickOpen: () => void;
  /** The session catalog: a bot's task sessions name the bot that made them. */
  sessions?: readonly DesktopSessionSummary[];
}

export function useAppTabActions({
  paneWorkspace,
  setTabs,
  closeSidebarPanels,
  setSessionSideSurface,
  paneSideDocks,
  closePaneRightRegion,
  showTerminalInSidePanel,
  sessionPaneSurfaces,
  openFileTab,
  openSession,
  singleTabLeaf,
  activeProjectPath,
  openQuickOpen,
  sessions = [],
}: UseAppTabActionsOptions) {
  const { openInFocused: openSelectionInFocusedPane, splitFocused: splitFocusedPane } = paneWorkspace;
  // Read when a reveal runs: the agent pool names a sub-agent's owner, the
  // catalog a task session's bot (session-browser-policy surfaceOwnerChain).
  const ownerSources = (): SurfaceOwnerSources => ({
    sessions,
    pool: agentPoolStore(window.mixdogDesktop).getSnapshot() ?? [],
  });

  const openUtilityTab = (
    utilitySelection: Extract<WorkspaceSelection, { kind: 'studio' | 'terminal' }>,
    title: string,
    leafId = paneWorkspace.focusedLeafId
  ) => {
    paneWorkspace.focusLeaf(leafId);
    const key = navigationKey(utilitySelection);
    setTabs((current) =>
      current.some((tab) => tab.key === key) ? current : [...current, { key, title, selection: utilitySelection }]
    );
    openSelectionInFocusedPane(utilitySelection);
  };

  const openStudioTab = (leafId = paneWorkspace.focusedLeafId) => {
    closeSidebarPanels();
    if (focusTabWindow(newStudioSelection())) return '';
    const metricToken = beginStudioLoad();
    void loadStudioViewModule()
      .then(() => reportStudioLoadStage('module', '', false, metricToken))
      .catch(() => {});
    const selection = newStudioSelection();
    openUtilityTab(selection, t('Studio'), leafId);
    return navigationKey(selection);
  };

  // The Studio rail entry: bring the open Studio tab forward, a new one only
  // when none is open. Returns the key of the tab now in front.
  const focusStudioTab = useStableEvent((): string => {
    const existing = findStudioTab(paneWorkspace.leaves, paneWorkspace.focusedLeafId);
    if (!existing) return openStudioTab();
    paneWorkspace.activateTab(existing.leafId, existing.key);
    return existing.key;
  });

  // The Sessions rail entry in single-tab mode, where no tab strip leads back: the pane's conversation comes
  // forward from behind Studio.
  const focusConversationTab = useStableEvent(() => {
    if (getSessionTabMode() !== 'single') return;
    const behind = conversationBehindStudio(paneWorkspace.leaves, paneWorkspace.focusedLeafId);
    if (!behind) return;
    if (behind.sessionId) void openSession(behind.sessionId);
    else paneWorkspace.activateTab(behind.leafId, behind.key);
  });

  const openBrowserTab = (url: string, title: string | undefined, leafId = paneWorkspace.focusedLeafId) => {
    // A server window has no browser pane (it drives this PC's browser).
    if (isSshConnectionWindow()) {
      void window.mixdogDesktop?.openExternal?.(url)?.catch(() => {});
      return;
    }
    void prefetchBrowserPane().catch(() => {});
    paneWorkspace.focusLeaf(leafId);
    openSelectionInFocusedPane(newBrowserSelection(url, title));
  };

  const openTerminalTab = (leafId = paneWorkspace.focusedLeafId) => {
    if (isStoredViewShown()) {
      showLocalizedErrorToast(storedViewRefusal());
      return;
    }
    void prefetchTerminalPane().catch(() => {});
    const leaf = paneWorkspace.leaves.find((candidate) => candidate.id === leafId);
    const selection = leaf ? paneActiveSelection(leaf) : null;
    if (selection?.kind === 'session') {
      if (focusPanelWindow('terminal', selection.id)) return;
      const created = openSessionTerminalTab(selection.id);
      requestTerminalFocus(selection.id, created.id);
      if (showTerminalInSidePanel?.(leafId, selection.id, selection.id)) return;
      setSessionSideSurface(selection.id, 'terminal');
      paneSideDocks.select(leafId, 'terminal');
      return;
    }
    const cwd =
      selection?.kind === 'file' || selection?.kind === 'diff' || selection?.kind === 'pull-request'
        ? selection.project || activeProjectPath
        : selection?.kind === 'terminal'
          ? selection.cwd || activeProjectPath
          : activeProjectPath;
    const terminalSelection = newTerminalSelection(cwd);
    requestTerminalFocus('', terminalSelection.id);
    openUtilityTab(terminalSelection, t('Terminal'), leafId);
  };

  const focusedLeaf = paneWorkspace.leaves.find((leaf) => leaf.id === paneWorkspace.focusedLeafId);
  useShownView(viewLabel(focusedLeaf ? paneActiveSelection(focusedLeaf) : null));

  const sessionOwners = paneWorkspace.leaves.map((leaf) => {
    const selection = paneActiveSelection(leaf);
    return {
      leafId: leaf.id,
      sessionId: selection?.kind === 'session' ? selection.id : null,
    };
  });

  useAgentBrowserSurfaceRequests({
    owners: sessionOwners,
    focusedLeafId: paneWorkspace.focusedLeafId,
    surfaces: sessionPaneSurfaces,
    ownerSources,
    prefetch: prefetchBrowserPane,
    select: paneSideDocks.select,
  });

  const openBrowserInMain = useStableEvent((request: BrowserMainRequest) => {
    const { leafId } = browserSurfaceRevealPlan(sessionOwners, request.sessionId, paneWorkspace.focusedLeafId);
    if (!leafId) return;
    // Fold the dock while the leaf still shows the session that owns it.
    closePaneRightRegion(leafId);
    openBrowserTab(request.url, request.title, leafId);
  });
  useEffect(() => onBrowserMainRequested(openBrowserInMain), [openBrowserInMain]);

  useSessionSurfaceReveals({
    paneWorkspace,
    paneSideDocks,
    sessionPaneSurfaces,
    sessionOwners,
    ownerSources,
    showTerminalInSidePanel,
  });

  const openDiffTab = (project: string, rel: string, request: SourceControlDiffRequest) => {
    const target = cleanDiffTarget(project, rel);
    if (!target) return;
    const cleanRel = target.rel;
    void prefetchDiffView().catch(() => {});
    const dockLeafId = singleTabLeaf?.() ?? '';
    if (dockLeafId) {
      paneSideDocks.openDiff(dockLeafId, target.project, cleanRel, request);
      return;
    }
    const diffSelection: Extract<WorkspaceSelection, { kind: 'diff' }> = {
      kind: 'diff',
      ...target,
      ...request,
    };
    const key = navigationKey(diffSelection);
    setTabs((current) =>
      current.some((tab) => tab.key === key)
        ? current
        : [
            ...current,
            {
              key,
              title: t('{{name}} (Diff)', { name: cleanRel.split('/').at(-1) || cleanRel }),
              selection: diffSelection,
            },
          ]
    );
    openSelectionInFocusedPane(diffSelection);
  };

  const openPullRequestTab: PullRequestOpenHandler = (project, pullRequest, mode, toSide = false) => {
    if (!desktopFeatureEnabled('pullRequests')) return;
    const cleanProject = String(project || '').trim();
    if (!cleanProject || !Number.isInteger(pullRequest.number) || pullRequest.number <= 0) return;
    const instanceId = toSide ? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}` : undefined;
    const pullRequestSelection: Extract<WorkspaceSelection, { kind: 'pull-request' }> = {
      kind: 'pull-request',
      project: cleanProject,
      number: pullRequest.number,
      title: pullRequest.title,
      mode,
      ...(instanceId ? { instanceId } : {}),
    };
    const key = navigationKey(pullRequestSelection);
    const title =
      mode === 'changes'
        ? t('Changes in Pull Request #{{number}}', { number: pullRequest.number })
        : pullRequest.title || t('Pull Request #{{number}}', { number: pullRequest.number });
    setTabs((current) => {
      const existing = current.findIndex((tab) => tab.key === key);
      if (existing < 0) return [...current, { key, title, selection: pullRequestSelection }];
      const next = [...current];
      next[existing] = { key, title, selection: pullRequestSelection };
      return next;
    });
    const focusedLeaf = paneWorkspace.focusedLeaf;
    if (toSide && focusedLeaf?.tabs.length) {
      const size = paneSize(focusedLeaf.id);
      if (!size || canSplitPaneSize('row', size.width, size.height)) {
        splitFocusedPane('row', pullRequestSelection, size);
        return;
      }
    }
    openSelectionInFocusedPane(pullRequestSelection);
  };

  const dockOpenFile = useStableEvent((project: string, rel: string, mode?: 'preview' | 'pinned') => {
    openFileTab(project, rel, undefined, undefined, true, mode);
  });
  const dockOpenFileAt = useStableEvent(openFileTab);
  const dockOpenDiff = useStableEvent(openDiffTab);
  const dockOpenPullRequest = useStableEvent(openPullRequestTab);
  const dockOpenLeadSession = useStableEvent((sessionId: string) => {
    void openSession(sessionId);
  });
  const dockOpenAgentSession = useStableEvent(
    (sessionId: string, title: string, _ownerSessionId: string, replaceKey?: string) => {
      const childSessionId = String(sessionId || '').trim();
      if (!childSessionId) return;
      void openSession(childSessionId, false, String(title || '').trim(), replaceKey ?? '');
    }
  );
  const dockPeekAgentSession = useStableEvent((sessionId: string, title: string, ownerSessionId: string) => {
    const childSessionId = String(sessionId || '').trim();
    if (!childSessionId || focusTabWindow({ kind: 'session', id: childSessionId })) return;
    const cleanTitle = String(title || '').trim();
    const target = agentSessionPanelHost(
      paneWorkspace.leaves,
      sessionOwners,
      paneWorkspace.focusedLeafId,
      childSessionId,
      String(ownerSessionId || '').trim()
    );
    if (!target) {
      void openSession(childSessionId, false, cleanTitle);
      return;
    }
    sessionPaneSurfaces.showAgentSessionPanel(target.hostSessionId, { sessionId: childSessionId, title: cleanTitle });
    paneSideDocks.select(target.leafId, 'agent-session');
  });
  // The panel's "Open in tab": the sub-agent leaves the chat's panel and
  // opens in the focused pane, exactly as a row click did before.
  const openAgentSessionPanelAsTab = useStableEvent((hostSessionId: string) => {
    const panel = sessionPaneSurfaces.agentSessionPanels.get(hostSessionId);
    if (!panel) return;
    sessionPaneSurfaces.setSessionPanelView(hostSessionId, null, { agent: true });
    void openSession(panel.sessionId, false, panel.title);
  });
  const chooseFileTab = async (leafId = paneWorkspace.focusedLeafId) => {
    void prefetchEditorPane().catch(() => {});
    // The OS file chooser would open on the host; remote surfaces search the project instead.
    if (isRemoteHostRenderer()) {
      paneWorkspace.focusLeaf(leafId);
      openQuickOpen();
      return;
    }
    const picked = await window.mixdogDesktop?.chooseFiles?.(activeProjectPath || null);
    if (!picked?.length) return;
    paneWorkspace.focusLeaf(leafId);
    for (const entry of picked) {
      if (entry.dir || !entry.projectPath || !entry.relPath) continue;
      openFileTab(entry.projectPath, entry.relPath, undefined, entry.accessToken);
    }
  };

  const openDroppedPaths = useStableEvent(async (leafId: string, paths: string[]) => {
    const entries = await window.mixdogDesktop?.resolveLocalPaths?.(paths);
    if (!entries?.length) return;
    paneWorkspace.focusLeaf(leafId);
    for (const entry of entries) {
      if (!entry.dir && entry.projectPath && entry.relPath) {
        openFileTab(entry.projectPath, entry.relPath, undefined, entry.accessToken);
      }
    }
  });

  return {
    openUtilityTab,
    openStudioTab,
    focusStudioTab,
    focusConversationTab,
    openTerminalTab,
    openBrowserTab,
    openDiffTab,
    openPullRequestTab,
    dockOpenFile,
    dockOpenFileAt,
    dockOpenDiff,
    dockOpenPullRequest,
    dockOpenLeadSession,
    dockOpenAgentSession,
    dockPeekAgentSession,
    openAgentSessionPanelAsTab,
    chooseFileTab,
    openDroppedPaths,
  };
}

/** A session tab in any pane, shown or not. */
function sessionTabOpen(leaves: readonly PaneLeaf[], sessionId: string): boolean {
  return leaves.some((leaf) => leaf.tabs.some((tab) => tab.kind === 'session' && tab.id === sessionId));
}

export function agentSessionPanelHost(
  leaves: readonly PaneLeaf[],
  owners: readonly { leafId: string; sessionId: string | null }[],
  focusedLeafId: string,
  childSessionId: string,
  ownerSessionId: string
): { leafId: string; hostSessionId: string } | null {
  if (sessionTabOpen(leaves, childSessionId)) return null;
  const ownerLeafId = ownerSessionId ? browserSurfaceRevealPlan(owners, ownerSessionId, focusedLeafId).leafId : null;
  if (ownerLeafId) return { leafId: ownerLeafId, hostSessionId: ownerSessionId };
  const focused = owners.find((owner) => owner.leafId === focusedLeafId)?.sessionId;
  if (!focused || focused === childSessionId) return null;
  return { leafId: focusedLeafId, hostSessionId: focused };
}

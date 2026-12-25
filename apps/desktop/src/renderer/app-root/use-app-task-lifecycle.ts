import type React from 'react';
import { useCallback, useEffect, useState } from 'react';
import type { DesktopModelSelection, DesktopWorkflowState, SessionSnapshot } from '../../shared/contract';
import { sessionDisplayTitle } from '../session-display-title';
import type { NavigationSelection, WorkspaceTab } from '../navigation';
import { canSplitPaneSize, type PaneLeaf } from '../pane-layout';
import { sessionOpenReplaceKey, type usePaneWorkspace } from '../pane-workspace-state';
import { defaultSessionLaneStore } from '../session-lane-store';
import { t } from '../i18n';
import { asRecord, displayProject, navigationKey, newDraftSelection } from '../text-format';
import type { ConversationHandoff } from '../use-pane-tab-close';
import { resolvedStoredProjectPath, type DraftPanePrefs } from '../use-draft-pane-preferences';
import { inheritSessionInPlace } from '../app-session-inheritance';
import { useStableEvent } from '../use-stable-event';
import { desktopFeatureEnabled } from '../desktop-feature-config';
import { requestSessionRead } from '../app-snapshot-views';
import { composerScopeHasContent } from '../composer-draft';
import type { useSessionCatalog } from '../app-session-catalog';
import type { useAppProjectCatalog } from '../use-app-project-catalog';
import type { Snapshot } from '../desktop-types';
import type { useDesktopState } from '../app-desktop-state';
import type { useAppShellPanels } from '../use-app-shell-panels';
import { paneSize } from './workspace-targets';
import { setBranchIntent } from '../worktree-branch-model';
import { NEW_TASK_IN_WORKTREE_EVENT, type NewTaskInWorktreeDetail } from '../worktree-session-events';
import { recordNavigationVisit, type NavigationHistory } from '../navigation-history';
import { PANE_SPLIT_SHORTCUT } from '../app-workspace-shortcuts';
import { modalDialogPresented } from '../surface-input-focus';
import { isMobileRemoteSurface } from '../mobile-surface';
import { safeLocalStorage } from '../local-storage';
import { paneDockOwnerOf } from '../pane-side-dock-model';
import { useUnsentInput } from '../use-unsent-input';

export const LAST_SESSION_KEY = 'mixdog.desktop-last-session.v1';

/** The first state of a session this window's own operation created (a new task's start, a fork), as that operation answered. */
export function seedCreatedSessionLane(sessionId: string, next: SessionSnapshot | null): void {
  if (!sessionId || !next || typeof next !== 'object') return;
  const returnedSessionId = String((next as Snapshot).sessionId || '');
  if (returnedSessionId && returnedSessionId !== sessionId) return;
  defaultSessionLaneStore.seedCreatedSession(sessionId, next);
}

/** Adds the tab, or updates the one with the same key; `replaceKey` names a tab this one takes the place of. */
function upsertWorkspaceTab(
  current: WorkspaceTab[],
  nextSelection: NavigationSelection,
  title: string,
  replaceKey: string
): WorkspaceTab[] {
  const key = navigationKey(nextSelection);
  const existing = current.findIndex((tab) => tab.key === key);
  if (replaceKey) {
    const replaced = current.findIndex((tab) => tab.key === replaceKey);
    if (replaced >= 0) {
      const next = [...current];
      next[replaced] = { key, title, selection: nextSelection };
      if (existing >= 0 && existing !== replaced) next.splice(existing, 1);
      return next;
    }
  }
  if (existing >= 0) {
    if (current[existing].title === title && navigationKey(current[existing].selection) === key) return current;
    const next = [...current];
    next[existing] = { key, title, selection: nextSelection };
    return next;
  }
  return [...current, { key, title, selection: nextSelection }];
}

/** A draft tab nobody has touched (the focused group's first): no composer content and no chosen preference. "No project" is what a launch itself sets, so it still counts as untouched. */
function untouchedDraftTab(
  leaves: readonly PaneLeaf[],
  focusedLeafId: string,
  draftPrefs: ReadonlyMap<string, DraftPanePrefs>
): Extract<NavigationSelection, { kind: 'new' }> | undefined {
  const focused = leaves.find((leaf) => leaf.id === focusedLeafId);
  return [...(focused ? [focused] : []), ...leaves]
    .flatMap((leaf) => leaf.tabs)
    .find((tab): tab is Extract<NavigationSelection, { kind: 'new' }> => {
      if (tab.kind !== 'new') return false;
      const key = tab.draftId || 'default';
      if (composerScopeHasContent(`draft:${key}`)) return false;
      const prefs = draftPrefs.get(key);
      return (
        !prefs ||
        Object.entries(prefs).every(([field, value]) =>
          field === 'projectPath' ? value == null || value === '' : value == null
        )
      );
    });
}

/** Whether a reload would leave behind what the composer of an open tab holds. The phone starts without its tabs, on one
 *  conversation (use-app-startup-restore.ts): the last session while it is listed, else the default draft. */
function reloadLeavesFilledTab(leaves: readonly PaneLeaf[], sessions: readonly { id: string }[]): boolean {
  if (!isMobileRemoteSurface()) return false;
  const last = safeLocalStorage()?.getItem(LAST_SESSION_KEY);
  const reopened = last && sessions.some((session) => session.id === last) ? last : 'draft:default';
  return leaves.some((leaf) =>
    leaf.tabs.some((tab) => {
      const scope = paneDockOwnerOf(tab);
      return scope !== '' && scope !== reopened && composerScopeHasContent(scope);
    })
  );
}

export interface UseAppTaskLifecycleOptions {
  // The App owns the committed selection: draft-pane preferences read it
  // earlier in the same render, so it cannot live inside this hook.
  selection: NavigationSelection;
  setSelection: React.Dispatch<React.SetStateAction<NavigationSelection>>;
  selectionRef: React.MutableRefObject<NavigationSelection>;
  paneWorkspace: ReturnType<typeof usePaneWorkspace>;
  paneLeavesRef: React.MutableRefObject<readonly PaneLeaf[]>;
  focusedLeafIdRef: React.MutableRefObject<string>;
  viewedSessionRef: React.MutableRefObject<string>;
  unreadViewedSessionRef: React.MutableRefObject<string>;
  navigationHistory: React.MutableRefObject<NavigationHistory>;
  pendingConversationHandoff: React.MutableRefObject<ConversationHandoff | null>;
  setConversationHandoff: React.Dispatch<React.SetStateAction<ConversationHandoff | null>>;
  navigationEpoch: React.MutableRefObject<number>;
  setRequestedSessionId: React.Dispatch<React.SetStateAction<string>>;
  setComposerFocusRequest: React.Dispatch<React.SetStateAction<number>>;
  closeSidebarForNavigation: (motion?: 'animated' | 'instant') => void;
  newTaskDeferred: boolean;
  lastNewTaskPrefs: React.MutableRefObject<DraftPanePrefs | null>;
  effectiveDraftProjectPath: (path?: string | null) => string;
  preferredDraftProjectPath: string;
  resetNewTaskDraft: (projectPath: string | null, options?: { projectless?: boolean }) => void;
  draftPanePrefs: React.MutableRefObject<Map<string, DraftPanePrefs>>;
  inheritedDraftPrefs: () => DraftPanePrefs;
  persistDraftPanePrefs: () => void;
  setDraftPrefsVersion: React.Dispatch<React.SetStateAction<number>>;
  openSessionRef: React.MutableRefObject<(sessionId: string, force?: boolean) => Promise<void>>;
  openProjects: () => void;
  refreshProjects: () => Promise<unknown>;
  stageNewTaskProject: (path: string, draftKey?: string) => void;
  sessions: ReturnType<typeof useSessionCatalog>['sessions'];
  refreshSessions: ReturnType<typeof useSessionCatalog>['refreshSessions'];
  applySnapshot: ReturnType<typeof useDesktopState>['applySnapshot'];
  projects: ReturnType<typeof useAppProjectCatalog>['projects'];
  clearNewTaskPreferences: () => void;
  setCommandSurface: ReturnType<typeof useAppShellPanels>['setCommandSurface'];
  setCommandSurfaceSessionId: (id: string) => void;
}

export function useAppTaskLifecycle({
  selection,
  setSelection,
  selectionRef,
  paneWorkspace,
  paneLeavesRef,
  focusedLeafIdRef,
  viewedSessionRef,
  unreadViewedSessionRef,
  navigationHistory,
  pendingConversationHandoff,
  setConversationHandoff,
  navigationEpoch,
  setRequestedSessionId,
  setComposerFocusRequest,
  closeSidebarForNavigation,
  newTaskDeferred,
  lastNewTaskPrefs,
  effectiveDraftProjectPath,
  preferredDraftProjectPath,
  resetNewTaskDraft,
  draftPanePrefs,
  inheritedDraftPrefs,
  persistDraftPanePrefs,
  setDraftPrefsVersion,
  openSessionRef,
  openProjects,
  refreshProjects,
  stageNewTaskProject,
  sessions,
  refreshSessions,
  applySnapshot,
  projects,
  clearNewTaskPreferences,
  setCommandSurface,
  setCommandSurfaceSessionId,
}: UseAppTaskLifecycleOptions) {
  const [tabs, setTabs] = useState<WorkspaceTab[]>([]);
  useUnsentInput(() => reloadLeavesFilledTab(paneLeavesRef.current, sessions));

  const {
    now: paneNow,
    openInFocused: openSelectionInFocusedPane,
    promoteInLeaf: promoteSelectionInLeaf,
    splitFocused: splitFocusedPane,
  } = paneWorkspace;

  const registerWorkspaceSelection = useCallback(
    (nextSelection: NavigationSelection, title: string, replaceKey = '') => {
      setTabs((current) => upsertWorkspaceTab(current, nextSelection, title, replaceKey));
    },
    []
  );

  const activateSelection = useCallback(
    (nextSelection: NavigationSelection, title: string, replaceKey = '') => {
      try {
        window.mixdogDesktop?.perfLog?.(
          `selection-commit kind=${nextSelection.kind}` +
            ` target=${nextSelection.kind === 'session' ? nextSelection.id : '(none)'}`
        );
      } catch {
        /* diagnostics only */
      }
      try {
        if (nextSelection.kind === 'session') {
          window.localStorage.setItem(LAST_SESSION_KEY, nextSelection.id);
        } else {
          window.localStorage.removeItem(LAST_SESSION_KEY);
        }
      } catch {
        /* startup restoration remains best-effort */
      }
      // Every session switch passes here (sidebar, agent link, tab strip), so
      // this is the one place Back/Forward history learns of it. Drafts,
      // projects and Settings are not history entries.
      if (nextSelection.kind === 'session') {
        recordNavigationVisit(navigationHistory.current, { kind: 'session', id: nextSelection.id });
      }
      selectionRef.current = nextSelection;
      viewedSessionRef.current = nextSelection.kind === 'session' ? nextSelection.id : '';
      unreadViewedSessionRef.current = viewedSessionRef.current;
      setSelection(nextSelection);
      const singleKey = replaceKey ? '' : sessionOpenReplaceKey(paneNow, nextSelection);
      const placeKey = replaceKey || singleKey;
      // Single tab replaces the pane's conversation even from behind another tab, and shows what was opened.
      openSelectionInFocusedPane(nextSelection, placeKey, { front: Boolean(singleKey) });
      registerWorkspaceSelection(nextSelection, title, placeKey);
    },
    [
      navigationHistory,
      paneNow,
      openSelectionInFocusedPane,
      registerWorkspaceSelection,
      selectionRef,
      setSelection,
      viewedSessionRef,
      unreadViewedSessionRef,
    ]
  );

  useEffect(() => {
    const onPaneSplitKey = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (!PANE_SPLIT_SHORTCUT.matches(event)) return;
      if (modalDialogPresented()) return;
      event.preventDefault();
      const fresh = newDraftSelection();
      const direction = event.shiftKey ? 'column' : 'row';
      const size = paneSize(paneWorkspace.focusedLeafId);
      if (size && !canSplitPaneSize(direction, size.width, size.height)) return;
      splitFocusedPane(direction, fresh, size);
      activateSelection(fresh, t('New task'));
    };
    window.addEventListener('keydown', onPaneSplitKey);
    return () => window.removeEventListener('keydown', onPaneSplitKey);
  }, [activateSelection, paneWorkspace.focusedLeafId, splitFocusedPane]);

  const finishPendingConversationHandoff = useCallback(() => {
    if (!pendingConversationHandoff.current) return;
    pendingConversationHandoff.current = null;
    setConversationHandoff(null);
  }, [pendingConversationHandoff, setConversationHandoff]);

  /** This navigation outranks any open still in flight. */
  const supersedeNavigation = useCallback(() => {
    navigationEpoch.current += 1;
    setRequestedSessionId('');
    finishPendingConversationHandoff();
  }, [finishPendingConversationHandoff, navigationEpoch, setRequestedSessionId]);

  const startTask = useCallback(
    (draft?: NavigationSelection, requestComposerFocus = true, projectless = false) => {
      closeSidebarForNavigation();
      supersedeNavigation();
      const alreadyActive = selectionRef.current.kind === 'new';
      const revisit = draft?.kind === 'new';
      const nextSelection = revisit && draft ? draft : newDraftSelection();
      activateSelection(nextSelection, t('New task'));
      if (requestComposerFocus) setComposerFocusRequest((value) => value + 1);
      if (projectless) {
        resetNewTaskDraft(null, { projectless: true });
        return;
      }
      if (revisit || alreadyActive) return;
      if (newTaskDeferred && tabs.some((tab) => tab.selection.kind === 'new')) return;
      const cachedProjectPath = lastNewTaskPrefs.current?.projectPath ?? null;
      resetNewTaskDraft(
        cachedProjectPath === null
          ? effectiveDraftProjectPath(preferredDraftProjectPath) || null
          : resolvedStoredProjectPath(cachedProjectPath, effectiveDraftProjectPath)
      );
    },
    [
      activateSelection,
      closeSidebarForNavigation,
      effectiveDraftProjectPath,
      lastNewTaskPrefs,
      newTaskDeferred,
      preferredDraftProjectPath,
      resetNewTaskDraft,
      selectionRef,
      setComposerFocusRequest,
      supersedeNavigation,
      tabs,
    ]
  );

  const startProjectlessTask = useCallback(() => startTask(undefined, true, true), [startTask]);

  const startLaunchProjectlessTask = useCallback(() => {
    startTask(untouchedDraftTab(paneLeavesRef.current, focusedLeafIdRef.current, draftPanePrefs.current), true, true);
  }, [draftPanePrefs, focusedLeafIdRef, paneLeavesRef, startTask]);

  // "Open new session here" (Settings → Worktrees): a New Task draft in the
  // worktree's project with its branch chosen, so the first send joins that
  // existing checkout.
  const startTaskInWorktree = useStableEvent((projectPath: string, branch: string) => {
    const draft = newDraftSelection();
    const key = draft.kind === 'new' ? draft.draftId || 'default' : 'default';
    draftPanePrefs.current.set(key, {
      ...inheritedDraftPrefs(),
      // Not a pick made in this draft: it stays inherited.
      modelSelection: null,
      projectPath: effectiveDraftProjectPath(projectPath),
    });
    persistDraftPanePrefs();
    setDraftPrefsVersion((value) => value + 1);
    setBranchIntent(key, branch, false);
    startTask(draft);
  });
  useEffect(() => {
    const open = (event: Event) => {
      const detail = (event as CustomEvent<Partial<NewTaskInWorktreeDetail>>).detail;
      if (typeof detail?.projectPath === 'string' && typeof detail.branch === 'string' && detail.branch) {
        startTaskInWorktree(detail.projectPath, detail.branch);
      }
    };
    window.addEventListener(NEW_TASK_IN_WORKTREE_EVENT, open);
    return () => window.removeEventListener(NEW_TASK_IN_WORKTREE_EVENT, open);
  }, [startTaskInWorktree]);

  const clearSessionToNewTask = useCallback(
    (sessionId: string) => {
      const sessionKey = navigationKey({ kind: 'session', id: sessionId });
      const leaves = paneLeavesRef.current;
      const ownerLeaf =
        leaves.find(
          (leaf) => leaf.id === focusedLeafIdRef.current && leaf.tabs.some((tab) => navigationKey(tab) === sessionKey)
        ) ?? leaves.find((leaf) => leaf.tabs.some((tab) => navigationKey(tab) === sessionKey));
      const source = defaultSessionLaneStore.get(sessionId);
      const inherited = inheritedDraftPrefs();
      const seeded: DraftPanePrefs = {
        projectPath: effectiveDraftProjectPath(
          String(source?.currentProject || source?.project || '') || inherited.projectPath
        ),
        // The cleared session's model is not a pick made in the new draft: the
        // draft inherits the host's Main route (a session's own effort may be
        // older than a Lead edit and must not be written back over it).
        modelSelection: null,
        workflow:
          (asRecord(source?.workflow) ? (source?.workflow as unknown as DesktopWorkflowState) : null) ??
          inherited.workflow,
        orchestrationMode: source?.orchestrationMode ?? inherited.orchestrationMode,
      };
      const draftSelection = newDraftSelection();
      const draftPrefsKey = draftSelection.kind === 'new' ? draftSelection.draftId || 'default' : 'default';
      draftPanePrefs.current.set(draftPrefsKey, seeded);
      lastNewTaskPrefs.current = { ...seeded, modelSelection: lastNewTaskPrefs.current?.modelSelection ?? null };
      persistDraftPanePrefs();
      setDraftPrefsVersion((value) => value + 1);
      supersedeNavigation();
      if (ownerLeaf && ownerLeaf.id !== focusedLeafIdRef.current) {
        promoteSelectionInLeaf(ownerLeaf.id, draftSelection, sessionKey);
        registerWorkspaceSelection(draftSelection, t('New task'), sessionKey);
        return;
      }
      activateSelection(draftSelection, t('New task'), ownerLeaf ? sessionKey : '');
      setComposerFocusRequest((value) => value + 1);
    },
    [
      activateSelection,
      draftPanePrefs,
      effectiveDraftProjectPath,
      focusedLeafIdRef,
      inheritedDraftPrefs,
      lastNewTaskPrefs,
      paneLeavesRef,
      persistDraftPanePrefs,
      promoteSelectionInLeaf,
      registerWorkspaceSelection,
      setComposerFocusRequest,
      setDraftPrefsVersion,
      supersedeNavigation,
    ]
  );

  const synchronizeActualHost = useCallback(async () => {
    const actual = (await window.mixdogDesktop?.getSnapshot().catch(() => null)) ?? null;
    applySnapshot(actual);
    const state = actual && typeof actual === 'object' ? (actual as Snapshot) : null;
    const actualProject = String(state?.currentProject || state?.project || '');
    const actualSessionId = String(state?.sessionId || '');
    const actualSession = actualSessionId ? sessions.find((session) => session?.id === actualSessionId) : undefined;
    if (actualSession) {
      activateSelection(
        { kind: 'session', id: actualSessionId },
        sessionDisplayTitle(actualSession, t('Untitled session'))
      );
    } else if (actualProject) {
      const project = projects.find((item) => item.path === actualProject);
      activateSelection(
        { kind: 'project', path: actualProject },
        project?.alias?.trim() || project?.name?.trim() || displayProject(actualProject).name || 'Project'
      );
    } else if (actualSessionId) {
      activateSelection({ kind: 'new' }, t('New task'));
      clearNewTaskPreferences();
    } else {
      activateSelection({ kind: 'new' }, t('New task'));
    }
  }, [activateSelection, applySnapshot, clearNewTaskPreferences, projects, sessions]);

  const conversationNewTask = useStableEvent(() => startTask());
  const conversationClearToNewTask = useStableEvent(clearSessionToNewTask);
  const conversationClearProject = useStableEvent((draftKey?: string) => stageNewTaskProject('', draftKey));
  const conversationResumeSession = useStableEvent((sessionId: string) => {
    void openSessionRef.current(sessionId);
  });
  const conversationOpenProjects = useStableEvent(() => {
    if (!desktopFeatureEnabled('projects')) return;
    openProjects();
    void refreshProjects().catch(() => undefined);
  });
  const conversationSelectProject = useStableEvent((path: string, draftKey?: string) => {
    stageNewTaskProject(path, draftKey);
  });

  const replaceWithInheritedSession = useStableEvent(
    async (sourceSessionId: string, route: DesktopModelSelection, options?: { compact: boolean }) => {
      const api = window.mixdogDesktop;
      if (typeof api?.inheritSession !== 'function') {
        throw new Error(t('Session inheritance is unavailable on this surface.'));
      }
      await inheritSessionInPlace(
        sourceSessionId,
        route,
        {
          inherit: (id, sel, opts) => api.inheritSession(id, sel, opts),
          leaves: () => paneLeavesRef.current,
          focusedLeafId: () => focusedLeafIdRef.current,
          sourceTitle: () => {
            const row = sessions.find((entry) => entry?.id === sourceSessionId);
            return row
              ? sessionDisplayTitle(row, t('Untitled session'))
              : tabs.find((tab) => tab.key === `session:${sourceSessionId}`)?.title || '';
          },
          refreshSessions,
          readSession: requestSessionRead,
          snapshot: (id) => defaultSessionLaneStore.get(id) as SessionSnapshot,
          prepare: seedCreatedSessionLane,
          replace: (leafId, sel, title, sourceKey, focused) => {
            if (focused) {
              supersedeNavigation();
              activateSelection(sel, title, sourceKey);
            } else {
              promoteSelectionInLeaf(leafId, sel, sourceKey);
              registerWorkspaceSelection(sel, title, sourceKey);
            }
          },
        },
        options
      );
      setCommandSurface(null);
      setCommandSurfaceSessionId('');
    }
  );

  return {
    selection,
    selectionRef,
    setSelection,
    tabs,
    setTabs,
    registerWorkspaceSelection,
    activateSelection,
    finishPendingConversationHandoff,
    startTask,
    startProjectlessTask,
    startLaunchProjectlessTask,
    clearSessionToNewTask,
    synchronizeActualHost,
    conversationNewTask,
    conversationClearToNewTask,
    conversationClearProject,
    conversationResumeSession,
    conversationOpenProjects,
    conversationSelectProject,
    replaceWithInheritedSession,
  };
}

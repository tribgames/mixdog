import { type Dispatch, type MutableRefObject, type SetStateAction, useEffect, useRef, useState } from 'react';

import type { DesktopSessionSummary } from '../shared/contract';
import { displaySessionTitle, sessionDisplayTitle } from './session-display-title';
import { t } from './i18n';
import { markBootStage } from './boot-metrics';
import type { Snapshot } from './desktop-types';
import type { NavigationSelection, WorkspaceSelection } from './navigation';
import { isStoredViewShown } from './remote-connection-state';
import { startupRestorePlan } from './renderer-logic.mjs';
import type { SessionDockOpen } from './boot-session-read';
import { warmSessionContextStatus } from './session-rail-info';
import { resolvedStoredProjectPath } from './use-draft-pane-preferences';

export function startupRestoreCatalogPending({
  projectCatalogReady,
  storedSessionId,
  storedProjectPath,
}: {
  projectCatalogReady: boolean;
  storedSessionId: string;
  storedProjectPath: string;
}): boolean {
  return !projectCatalogReady && Boolean(storedSessionId || storedProjectPath);
}

export function startupRestoreSessionPending({
  sessionCatalogReady,
  storedSessionId,
  storedSessionKnown,
}: {
  sessionCatalogReady: boolean;
  storedSessionId: string;
  storedSessionKnown: boolean;
}): boolean {
  return !sessionCatalogReady && Boolean(storedSessionId) && !storedSessionKnown;
}

export function useAppStartupRestore({
  restoredFromStorage,
  focusedLeafId,
  dockOpen,
  startupFocusedPaneSelection,
  startupNavigationSelection,
  startFresh,
  startProjectlessTask,
  projectCatalogReady,
  snapshot,
  snapshotReady,
  sessions,
  sessionCatalogReady,
  selectionRef,
  viewedSessionRef,
  unreadViewedSessionRef,
  setSelection,
  setStartupSettled,
  activateSelection,
  openSessionRef,
  lastNewTaskPrefs,
  effectiveDraftProjectPath,
  preferredDraftProjectPath,
  setNewTaskDeferred,
  resetNewTaskDraft,
  lastSessionStorageKey,
  lastProjectStorageKey,
}: {
  restoredFromStorage: boolean;
  focusedLeafId?: string;
  dockOpen?: SessionDockOpen;
  startupFocusedPaneSelection: WorkspaceSelection | null | undefined;
  startupNavigationSelection: NavigationSelection | null | undefined;
  /** "Start screen" asks for a projectless new conversation on this launch. */
  startFresh?: boolean;
  startProjectlessTask?(): void;
  projectCatalogReady: boolean;
  snapshot: Snapshot;
  snapshotReady: boolean;
  sessions: DesktopSessionSummary[];
  /** The host has answered the first session listing. */
  sessionCatalogReady: boolean;
  selectionRef: MutableRefObject<NavigationSelection>;
  viewedSessionRef: MutableRefObject<string>;
  unreadViewedSessionRef: MutableRefObject<string>;
  setSelection: Dispatch<SetStateAction<NavigationSelection>>;
  setStartupSettled: Dispatch<SetStateAction<boolean>>;
  activateSelection(selection: NavigationSelection, title: string, replaceKey?: string): void;
  openSessionRef: MutableRefObject<(sessionId: string, force?: boolean) => Promise<void>>;
  lastNewTaskPrefs: MutableRefObject<{ projectPath: string | null } | null>;
  effectiveDraftProjectPath(path: string): string;
  preferredDraftProjectPath: string;
  setNewTaskDeferred: Dispatch<SetStateAction<boolean>>;
  resetNewTaskDraft(projectPath: string | null): void;
  lastSessionStorageKey: string;
  lastProjectStorageKey: string;
}) {
  const restoredStartupNavigation = useRef(false);
  const [settled, setSettled] = useState(false);

  // Told once the view the restore chose is committed: told before, the empty view of the launch was registered first, and a
  // conversation the phone had already loaded was let go of and loaded again.
  useEffect(() => {
    if (!settled) return;
    (window as { __mixdogStartupSettled?: boolean }).__mixdogStartupSettled = true;
    markBootStage('startup-settled');
    window.dispatchEvent(new Event('mixdog:startup-settled'));
  }, [settled]);

  useEffect(() => {
    const settleStartup = () => {
      setStartupSettled(true);
      setSettled(true);
    };
    if (restoredStartupNavigation.current) return;
    // Overrides both the restored panes and the last-session/project fallback;
    // the other restored tabs stay where they are.
    if (startFresh && startProjectlessTask) {
      restoredStartupNavigation.current = true;
      startProjectlessTask();
      settleStartup();
      return;
    }
    if (restoredFromStorage && startupFocusedPaneSelection) {
      restoredStartupNavigation.current = true;
      if (startupNavigationSelection) {
        if (startupNavigationSelection.kind === 'session') {
          warmSessionContextStatus(startupNavigationSelection.id, { leafId: focusedLeafId ?? '', dockOpen });
        }
        selectionRef.current = startupNavigationSelection;
        setSelection(startupNavigationSelection);
        viewedSessionRef.current = startupNavigationSelection.kind === 'session' ? startupNavigationSelection.id : '';
        unreadViewedSessionRef.current = viewedSessionRef.current;
        try {
          if (startupNavigationSelection.kind === 'session') {
            window.localStorage.setItem(lastSessionStorageKey, startupNavigationSelection.id);
          } else {
            window.localStorage.removeItem(lastSessionStorageKey);
          }
        } catch {
          // Startup routing remains best-effort.
        }
      }
      window.requestAnimationFrame(settleStartup);
      return;
    }
    if (!snapshotReady) return;
    let storedSessionId = '';
    let storedProject = '';
    try {
      // An absent stored id is meaningful to startupRestorePlan: it lands on
      // the New task draft.
      storedSessionId = window.localStorage.getItem(lastSessionStorageKey) || '';
      storedProject = window.localStorage.getItem(lastProjectStorageKey) || '';
    } catch {
      // Continue with the safe draft fallback.
    }
    // A truly fresh New Task has no persisted route to validate. Its complete
    // shell can open immediately and adopt the background project catalog when
    // it arrives; persisted session/project routes still wait for authority.
    const storedSessionKnown = Boolean(storedSessionId && sessions.some((session) => session.id === storedSessionId));
    // A conversation this phone stored opens with no word of the PC, whose project list may be long in coming.
    const opensStored = storedSessionKnown && isStoredViewShown();
    if (
      !opensStored &&
      startupRestoreCatalogPending({
        projectCatalogReady,
        storedSessionId,
        storedProjectPath: storedProject,
      })
    )
      return;
    if (startupRestoreSessionPending({ sessionCatalogReady, storedSessionId, storedSessionKnown })) return;
    restoredStartupNavigation.current = true;
    const plan = startupRestorePlan({
      storedSessionId,
      storedSessionKnown,
      engineSessionId: String(snapshot.sessionId || ''),
    });
    if (plan.clearStored) {
      try {
        window.localStorage.removeItem(lastSessionStorageKey);
      } catch {
        // A stale key is harmless.
      }
    }
    try {
      window.mixdogDesktop?.perfLog?.(
        `startup-restore action=${plan.action} target=${plan.sessionId || '(none)'}` +
          ` stored=${storedSessionId || '(none)'}` +
          ` engine=${String(snapshot.sessionId || '') || '(none)'}`
      );
    } catch {
      // Diagnostics only.
    }
    if (plan.action === 'activate') {
      warmSessionContextStatus(plan.sessionId, { leafId: focusedLeafId ?? '', dockOpen });
      const current = sessions.find((session) => session.id === plan.sessionId);
      activateSelection(
        { kind: 'session', id: plan.sessionId },
        current
          ? sessionDisplayTitle(current, t('Untitled session'))
          : displaySessionTitle(String(snapshot.desktopSessionTitle || '')) || t('New task')
      );
      settleStartup();
      return;
    }
    if (plan.action === 'resume') {
      void openSessionRef.current(plan.sessionId, true).finally(settleStartup);
      return;
    }
    const cachedProjectPath = lastNewTaskPrefs.current?.projectPath ?? null;
    const cachedDraftProject =
      cachedProjectPath === null
        ? effectiveDraftProjectPath(storedProject || preferredDraftProjectPath) || null
        : resolvedStoredProjectPath(cachedProjectPath, effectiveDraftProjectPath);
    if (cachedDraftProject === '') {
      setNewTaskDeferred(true);
      settleStartup();
      return;
    }
    resetNewTaskDraft(cachedDraftProject);
    activateSelection({ kind: 'new' }, t('New task'));
    settleStartup();
  }, [
    activateSelection,
    dockOpen,
    effectiveDraftProjectPath,
    focusedLeafId,
    lastNewTaskPrefs,
    lastProjectStorageKey,
    lastSessionStorageKey,
    openSessionRef,
    preferredDraftProjectPath,
    projectCatalogReady,
    resetNewTaskDraft,
    restoredFromStorage,
    selectionRef,
    sessionCatalogReady,
    sessions,
    setNewTaskDeferred,
    setSelection,
    setStartupSettled,
    snapshot,
    snapshotReady,
    startFresh,
    startProjectlessTask,
    startupFocusedPaneSelection,
    startupNavigationSelection,
    unreadViewedSessionRef,
    viewedSessionRef,
  ]);
}

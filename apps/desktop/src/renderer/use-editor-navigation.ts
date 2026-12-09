import { useCallback, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import type { NavigationSelection, WorkspaceSelection, WorkspaceTab } from './navigation';
import { getEditorLanguageSnapshot, subscribeEditorLanguageStore, type EditorProblem } from './editor-language-store';
import { primeEditorFileLoad } from './editor-file-loader';
import { prefetchEditorPane } from './lazy-widgets';
import { reportEditorLoadStage } from './renderer-load-metrics';
import { navigationKey } from './text-format';
import { editorFileOpener } from '../shared/file-preview';
import { openEditorFileExternally } from './editor-external-file';
import { showErrorToast } from './desktop-toasts';
import { errorSummary } from './ErrorNotice';
import { t } from './i18n';
import { isRemoteHostRenderer } from './remote-ui-projection';
import {
  recordNavigationVisit,
  walkNavigationHistory,
  type EditorNavigationLocation,
  type NavigationHistory,
} from './navigation-history';

interface UseEditorNavigationOptions {
  setTabs: Dispatch<SetStateAction<WorkspaceTab[]>>;
  openSelectionInFocusedPane(selection: WorkspaceSelection, replaceKey?: string, options?: { preview?: boolean }): void;
  /** The window's Back/Forward history, shared with session activation. */
  navigationHistory: MutableRefObject<NavigationHistory>;
  /** Re-opens a session entry through the normal open path. */
  openSession(sessionId: string): void | Promise<void>;
  /** False for a session that no longer exists: Back/Forward skip it. */
  sessionAvailable(sessionId: string): boolean;
  /** Whether the focused pane shows this session now (not Studio or a draft in front of it). */
  sessionOnScreen?(sessionId: string): boolean;
  /** Single tab: opens the file in the focused pane's side dock and answers
   *  true; false where files open as main tabs. */
  openInSideDock?(project: string, rel: string, line?: number, accessToken?: string): boolean;
}

export interface EditorNavigationState {
  fileReveal: { key: string; line: number; nonce: number } | null;
  latestEditorLocation: MutableRefObject<EditorNavigationLocation | null>;
  editorNavigationHistory: MutableRefObject<NavigationHistory>;
  openFileTab(
    project: string,
    rel: string,
    line?: number,
    accessToken?: string,
    recordHistory?: boolean,
    openMode?: 'preview' | 'pinned'
  ): void;
  openProblemQuickFix(problem: EditorProblem): void;
  /** Back (-1) / Forward (1) through the window's history: sessions and editor locations. */
  navigateEditorHistory(offset: -1 | 1): void;
}

/** The tab list with `fileSelection`'s tab added, or the existing tab for that
 *  file re-keyed when a newer access token changes its identity. */
function withFileTab(
  tabs: WorkspaceTab[],
  fileSelection: Extract<NavigationSelection, { kind: 'file' }>,
  accessToken: string | undefined
): WorkspaceTab[] {
  const key = navigationKey(fileSelection);
  const existingIndex = tabs.findIndex(
    (tab) =>
      tab.key === key ||
      (tab.selection.kind === 'file' &&
        tab.selection.project === fileSelection.project &&
        tab.selection.rel === fileSelection.rel)
  );
  if (existingIndex < 0) {
    return [
      ...tabs,
      {
        key,
        title: fileSelection.rel.split('/').at(-1) || fileSelection.rel,
        selection: fileSelection,
      },
    ];
  }
  const existing = tabs[existingIndex];
  if (existing.selection.kind !== 'file') return tabs;
  const resolvedAccessToken = accessToken || existing.selection.accessToken;
  const resolvedSelection: NavigationSelection = {
    ...fileSelection,
    ...(resolvedAccessToken ? { accessToken: resolvedAccessToken } : {}),
  };
  const resolvedKey = navigationKey(resolvedSelection);
  if (existing.key === resolvedKey && existing.selection.accessToken === resolvedAccessToken) return tabs;
  return tabs.map((tab, index) =>
    index === existingIndex ? { ...tab, key: resolvedKey, selection: resolvedSelection } : tab
  );
}

export function useEditorNavigation({
  setTabs,
  openSelectionInFocusedPane,
  navigationHistory,
  openSession,
  sessionAvailable,
  sessionOnScreen,
  openInSideDock,
}: UseEditorNavigationOptions): EditorNavigationState {
  const [fileReveal, setFileReveal] = useState<{ key: string; line: number; nonce: number } | null>(null);
  const latestEditorLocation = navigationHistory.current.editorLocation;
  const [, setEditorNavigationRevision] = useState(0);

  const recordEditorNavigation = useCallback(
    (target: EditorNavigationLocation) => {
      recordNavigationVisit(navigationHistory.current, { kind: 'editor', location: target });
      setEditorNavigationRevision((revision) => revision + 1);
    },
    [navigationHistory]
  );

  const openFileTab = useCallback(
    (
      project: string,
      rel: string,
      line?: number,
      accessToken?: string,
      recordHistory = true,
      openMode: 'preview' | 'pinned' = 'pinned'
    ) => {
      const cleanProject = String(project || '').trim();
      const cleanRel = String(rel || '')
        .replace(/\\/g, '/')
        .replace(/^\/+/, '');
      if (!cleanProject || !cleanRel) return;
      if (!isRemoteHostRenderer() && editorFileOpener(cleanRel) === 'os') {
        void openEditorFileExternally(cleanProject, cleanRel, accessToken);
        return;
      }
      void primeEditorFileLoad(window.mixdogDesktop, cleanProject, cleanRel, accessToken)?.catch(() => {});
      void prefetchEditorPane()
        .then(() => reportEditorLoadStage(cleanProject, cleanRel, accessToken, 'module'))
        .catch(() => {});
      const fileSelection: NavigationSelection = {
        kind: 'file',
        project: cleanProject,
        rel: cleanRel,
        ...(accessToken ? { accessToken } : {}),
      };
      const key = navigationKey(fileSelection);
      const targetLocation = {
        project: cleanProject,
        rel: cleanRel,
        line: typeof line === 'number' && line > 0 ? line : 1,
        ...(accessToken ? { accessToken } : {}),
      };
      if (recordHistory) recordEditorNavigation(targetLocation);
      else latestEditorLocation.current = targetLocation;
      setTabs((current) => withFileTab(current, fileSelection, accessToken));
      openSelectionInFocusedPane(fileSelection, '', { preview: openMode === 'preview' });
      if (typeof line === 'number' && line > 0) {
        setFileReveal({ key, line, nonce: Date.now() });
      }
    },
    [latestEditorLocation, openSelectionInFocusedPane, recordEditorNavigation, setTabs]
  );

  /** A file this window's own commands go to (a problem, a history step):
   *  the side dock with a single tab, else a main tab. */
  const openFileHere = useCallback(
    (project: string, rel: string, line?: number, accessToken?: string, recordHistory = true) => {
      if (openInSideDock?.(project, rel, line, accessToken)) return;
      openFileTab(project, rel, line, accessToken, recordHistory);
    },
    [openFileTab, openInSideDock]
  );

  const openProblemQuickFix = useCallback(
    (problem: EditorProblem) => {
      openFileHere(problem.projectPath, problem.relPath, problem.startLineNumber);
      let done = false;
      let timeout = 0;
      let unsubscribe = () => {};
      const stop = () => {
        if (done) return;
        done = true;
        window.clearTimeout(timeout);
        unsubscribe();
      };
      const tryOpen = () => {
        const active = getEditorLanguageSnapshot().active;
        if (
          !active ||
          active.projectPath.replace(/[\\/]+/g, '/').toLocaleLowerCase() !==
            problem.projectPath.replace(/[\\/]+/g, '/').toLocaleLowerCase() ||
          active.relPath.replace(/\\/g, '/').toLocaleLowerCase() !==
            problem.relPath.replace(/\\/g, '/').toLocaleLowerCase()
        )
          return;
        stop();
        window.requestAnimationFrame(() =>
          window.dispatchEvent(
            new CustomEvent('mixdog:editor-action', {
              detail: {
                action: 'quickFix',
                line: problem.startLineNumber,
                column: problem.startColumn,
              },
            })
          )
        );
      };
      unsubscribe = subscribeEditorLanguageStore(tryOpen);
      timeout = window.setTimeout(stop, 4_000);
      tryOpen();
    },
    [openFileHere]
  );

  const navigateEditorHistory = useCallback(
    (offset: -1 | 1) => {
      void walkNavigationHistory(navigationHistory.current, offset, {
        available: (entry) => entry.kind === 'editor' || sessionAvailable(entry.id),
        onScreen: (entry) => entry.kind === 'editor' || !sessionOnScreen || sessionOnScreen(entry.id),
        openSession,
        openEditor: ({ project, rel, line, accessToken }) => openFileHere(project, rel, line, accessToken, false),
      })
        .then((moved) => {
          if (moved) setEditorNavigationRevision((revision) => revision + 1);
        })
        .catch((error: unknown) => {
          // Every candidate failed to open: the index stayed, so tell the user.
          showErrorToast(t('Could not open · {{reason}}', { reason: errorSummary(error) }), error);
        });
    },
    [navigationHistory, openFileHere, openSession, sessionAvailable, sessionOnScreen]
  );

  return {
    fileReveal,
    latestEditorLocation,
    editorNavigationHistory: navigationHistory,
    openFileTab,
    openProblemQuickFix,
    navigateEditorHistory,
  };
}

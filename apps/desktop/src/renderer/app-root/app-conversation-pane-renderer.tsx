import type React from 'react';
import type { ComponentProps } from 'react';
import type { DesktopModelSelection, DesktopOrchestrationMode, DesktopWorkflowState } from '../../shared/contract';
import type { PaneConversation } from '../app-snapshot-views';
import { displaySessionTitle, sessionDisplayTitle } from '../session-display-title';
import { t } from '../i18n';
import { chatLinkMainTabMode, getLinkPreview } from '../link-preview-preference';
import type { NavigationSelection } from '../navigation';
import { AppConversationPaneSurface } from '../app-conversation-pane-surfaces';
import { StableSessionTitle } from '../app-shell-components';
import type { ConversationHandoff } from '../use-pane-tab-close';
import type { DraftPanePrefs, useDraftPanePreferences } from '../use-draft-pane-preferences';
import type { useSessionCatalog } from '../app-session-catalog';
import type { useAppSessionTitle } from '../app-shell-session-title';
import type { useAppProjectCatalog } from '../use-app-project-catalog';
import type { useAppSubmitRouting } from '../use-app-submit-routing';
import type { useDesktopState } from '../app-desktop-state';
import type { useAppShellPanels } from '../use-app-shell-panels';
import type { useAppSettingsRouter } from './use-app-settings-router';

/** A session pane's settings and command replies: the pane shows its session's ordered stream alone, which carries every
 *  change such a call makes, so the reply's state (unordered with that stream, without the transcript) is not applied. */
const ignoreSessionReply = (): void => undefined;

interface PaneConversationRendererOptions {
  conversationHandoff: ConversationHandoff | null;
  resolvedDraftPrefsFor: (draftKey: string) => DraftPanePrefs;
  sessions: ReturnType<typeof useSessionCatalog>['sessions'];
  registeredProjectPath: (path: string) => string;
  projectChromeLabel: (path: string) => string;

  selectedSession: ReturnType<typeof useAppSessionTitle>['selectedSession'];
  headerTitleEditingSessionId: string;
  headerTitleDraft: string;
  headerTitleInvalid: boolean;
  openHeaderTitleEditor: () => void;
  setHeaderTitleDraft: (draft: string) => void;
  commitHeaderTitleEditor: () => void;
  closeHeaderTitleEditor: () => void;

  requestedSessionId: string;
  invokeResult: <T>(action: () => T | Promise<T>) => Promise<T | undefined>;
  errors: string[];
  paneSubmitFor: ReturnType<typeof useAppSubmitRouting>['paneSubmitFor'];
  paneDraftSubmitFor: ReturnType<typeof useAppSubmitRouting>['paneDraftSubmitFor'];
  submit: ReturnType<typeof useAppSubmitRouting>['submit'];
  applySnapshot: ReturnType<typeof useDesktopState>['applySnapshot'];
  composerFocusRequest: number;

  conversationNewTask: () => void;
  conversationClearToNewTask: (sessionId: string) => void;
  conversationClearProject: (draftKey?: string) => void;
  conversationResumeSession: (sessionId: string) => void;
  openSidebar: () => void;
  conversationOpenProjects: () => void;
  openSettings: ReturnType<typeof useAppSettingsRouter>['openSettings'];

  projects: ReturnType<typeof useAppProjectCatalog>['projects'];
  stageNewTaskModelSelection: ReturnType<typeof useDraftPanePreferences>['stageNewTaskModelSelection'];
  rememberSessionRouteForNextTask: ReturnType<typeof useDraftPanePreferences>['rememberSessionRouteForNextTask'];
  stageNewTaskWorkflow: ReturnType<typeof useDraftPanePreferences>['stageNewTaskWorkflow'];
  stageNewTaskOrchestrationMode: ReturnType<typeof useDraftPanePreferences>['stageNewTaskOrchestrationMode'];
  conversationSelectProject: (path: string, draftKey?: string) => void;
  openConversationCommandSurface: ReturnType<typeof useAppShellPanels>['openConversationCommandSurface'];
  openFileTab: (
    project: string,
    rel: string,
    line?: number,
    accessToken?: string,
    recordHistory?: boolean,
    mode?: 'preview' | 'pinned'
  ) => void;
  /** Opens a transcript file link in the pane's side dock; absent where the
   *  surface has no dock, so links keep opening main tabs. */
  openFileInSideDock?: (
    leafId: string,
    project: string,
    rel: string,
    line?: number,
    accessToken?: string,
    column?: number
  ) => void;
  /** Reveals a transcript folder link in the pane's side-dock Files tree;
   *  absent where the surface has no dock. */
  openFolderInSideDock?: (leafId: string, project: string, rel: string) => void;
  /** Opens the pane's side dock on the session diff (the composer island's
   *  files segment); absent where the surface has no dock. */
  openSessionDiffInSideDock?: (leafId: string) => void;
  /** Opens an agent's session (the composer island's jobs panel rows). */
  openAgentSession: (sessionId: string, title: string, ownerSessionId: string) => void;
  replaceWithInheritedSession: (sessionId: string, route: DesktopModelSelection) => Promise<void>;
  /** The sidebar session menu's move to another project (the session panel's Project row). */
  moveSessionToProject?: (sessionId: string, projectPath: string) => Promise<void>;
  addProject?: (onAdded?: (projectPath: string) => void) => void;
}

export function paneSideDockLinkRoutes<T extends object>(rightGroups: readonly unknown[], routes: T): Partial<T> {
  return rightGroups.length > 0 ? routes : {};
}

/** What a pane's conversation routes read when they fire: the render that
 *  last drew the pane. */
interface PaneRouteTarget {
  options: PaneConversationRendererOptions;
  leafId: string;
  paneSessionId: string;
  /** The draft the pane shows; empty for a session. */
  draftKey: string;
  focusPane: () => void;
}

interface PaneRoutes {
  target: PaneRouteTarget;
  openSessions: () => void;
  openCommandSurface: (
    surface: Parameters<PaneConversationRendererOptions['openConversationCommandSurface']>[0]
  ) => void;
  openFile: (project: string, rel: string, line?: number, accessToken?: string, column?: number) => void;
  openFolder: (project: string, rel: string) => void;
  openSessionDiff: () => void;
  openAgentSession: (sessionId: string, title: string, ownerSessionId: string) => void;
  clearProject: () => void;
  selectProject: (path: string) => void;
  stageModelSelection: (selection: DesktopModelSelection) => void;
  stageWorkflow: (workflow: DesktopWorkflowState) => void;
  stageOrchestrationMode: (mode: DesktopOrchestrationMode) => void;
}

const paneRoutes = new Map<string, WeakRef<PaneRoutes>>();
const paneRoutesCleanup =
  typeof FinalizationRegistry === 'function'
    ? new FinalizationRegistry<{ key: string; ref: WeakRef<PaneRoutes> }>(({ key, ref }) => {
        if (paneRoutes.get(key) === ref) paneRoutes.delete(key);
      })
    : null;
const PANE_ROUTES_MAX = 64;

function paneRoutesFor(target: PaneRouteTarget): PaneRoutes {
  // Per pane AND conversation: a pane may draw retained sessions beside its
  // shown one, each with its own routes, and a draft's pickers stage that draft.
  const key = `${target.leafId}\u0000${target.paneSessionId}\u0000${target.draftKey}`;
  const knownRef = paneRoutes.get(key);
  const known = knownRef?.deref();
  if (known && knownRef) {
    known.target = target;
    // Most recently drawn last: eviction takes panes and sessions long gone.
    paneRoutes.delete(key);
    paneRoutes.set(key, knownRef);
    return known;
  }
  if (knownRef) {
    paneRoutes.delete(key);
    paneRoutesCleanup?.unregister(knownRef);
  }
  const routes: PaneRoutes = {
    target,
    openSessions: () => routes.target.options.openSidebar(),
    openCommandSurface: (surface) => {
      const { options, paneSessionId } = routes.target;
      options.openConversationCommandSurface(surface, paneSessionId);
    },
    // A chat link carries its line and, for files outside the Project,
    // its file-scoped access token. Dropping either opened the file at
    // line 1, or failed to open it at all.
    openFile: (project, rel, line, accessToken, column) => {
      const { options, leafId, focusPane } = routes.target;
      focusPane();
      if (options.openFileInSideDock) {
        if (column) options.openFileInSideDock(leafId, project, rel, line, accessToken, column);
        else options.openFileInSideDock(leafId, project, rel, line, accessToken);
      } else {
        // No right side layout: a main tab, the preview one under Link preview.
        options.openFileTab(project, rel, line, accessToken, true, chatLinkMainTabMode(getLinkPreview()));
      }
    },
    openFolder: (project, rel) => {
      const { options, leafId, focusPane } = routes.target;
      focusPane();
      options.openFolderInSideDock?.(leafId, project, rel);
    },
    openSessionDiff: () => {
      const { options, leafId, focusPane } = routes.target;
      focusPane();
      options.openSessionDiffInSideDock?.(leafId);
    },
    openAgentSession: (sessionId, title, ownerSessionId) => {
      const { options, focusPane } = routes.target;
      focusPane();
      options.openAgentSession(sessionId, title, ownerSessionId);
    },
    clearProject: () => {
      const { options, draftKey } = routes.target;
      options.conversationClearProject(draftKey || undefined);
    },
    selectProject: (path) => {
      const { options, draftKey } = routes.target;
      options.conversationSelectProject(path, draftKey || undefined);
    },
    // Each pane's pickers stage its own draft, focused or not: a pane's
    // controls are operated without the pane taking focus.
    stageModelSelection: (selection) => {
      const { options, draftKey } = routes.target;
      options.stageNewTaskModelSelection(selection, draftKey);
    },
    stageWorkflow: (workflow) => {
      const { options, draftKey } = routes.target;
      options.stageNewTaskWorkflow(workflow, draftKey);
    },
    stageOrchestrationMode: (mode) => {
      const { options, draftKey } = routes.target;
      options.stageNewTaskOrchestrationMode(mode, draftKey);
    },
  };
  const ref = new WeakRef(routes);
  paneRoutes.set(key, ref);
  paneRoutesCleanup?.register(routes, { key, ref }, ref);
  for (const [oldest, oldestRef] of paneRoutes) {
    if (paneRoutes.size <= PANE_ROUTES_MAX) break;
    paneRoutes.delete(oldest);
    paneRoutesCleanup?.unregister(oldestRef);
  }
  return routes;
}

export function createPaneConversationRenderer(options: PaneConversationRendererOptions) {
  return function renderPaneConversation(
    paneSelection: NavigationSelection,
    focused: boolean,
    focusPane: () => void,
    leafId: string,
    warm = false,
    visible = true,
    /** The last snapshot of a session that can no longer take input (a
     *  side-panel sub-agent whose session ended): shown read-only. */
    heldSnapshot: ComponentProps<typeof PaneConversation>['heldSnapshot'] = null,
    /** The pane's own conversation (not a sub-agent's in its dock): only it
     *  may draw into the pane's session panel. */
    paneOwned = true
  ): React.ReactElement {
    // A warm (retained) surface already shows its own session; a close
    // handoff presents the closed one only in the pane's cold surface.
    const activeHandoff = !warm && options.conversationHandoff?.leafId === leafId ? options.conversationHandoff : null;
    const presentedSelection = activeHandoff?.selection ?? paneSelection;
    const paneSessionId = presentedSelection.kind === 'session' ? presentedSelection.id : '';
    const draftKey = presentedSelection.kind === 'new' ? presentedSelection.draftId || 'default' : '';
    const prefs = options.resolvedDraftPrefsFor(draftKey);
    const sessionRow = paneSessionId ? options.sessions.find((row) => row?.id === paneSessionId) : undefined;
    const paneProjectPath = paneSessionId
      ? options.registeredProjectPath(sessionRow?.projectPath || '')
      : prefs.projectPath || '';
    const paneProjectLabel = options.projectChromeLabel(paneProjectPath);
    const pinnedPaneTitle = presentedSelection.kind === 'session' ? String(presentedSelection.title || '').trim() : '';
    let paneTitle = t('New task');
    if (paneSessionId) {
      if (pinnedPaneTitle) {
        paneTitle = displaySessionTitle(pinnedPaneTitle);
      } else if (sessionRow) {
        paneTitle = sessionDisplayTitle(sessionRow, t('Untitled session'));
      } else {
        paneTitle = t('Untitled session');
      }
    }
    const focusedSession = focused && Boolean(paneSessionId);

    const routes = paneRoutesFor({ options, leafId, paneSessionId, draftKey, focusPane });
    let submit = options.submit;
    if (paneSessionId) {
      submit = options.paneSubmitFor(paneSessionId);
    } else if (presentedSelection.kind === 'new') {
      submit = options.paneDraftSubmitFor(presentedSelection, leafId);
    }

    return (
      <AppConversationPaneSurface
        focused={focused}
        focusPane={focusPane}
        handoffActive={Boolean(activeHandoff)}
        title={paneTitle}
        projectLabel={paneSessionId ? paneProjectLabel : ''}
        titleContent={
          focusedSession && options.selectedSession ? (
            <StableSessionTitle
              title={paneTitle}
              editing={options.headerTitleEditingSessionId === options.selectedSession.id}
              draft={options.headerTitleDraft}
              invalid={options.headerTitleInvalid}
              onOpen={options.openHeaderTitleEditor}
              onDraftChange={options.setHeaderTitleDraft}
              onCommit={options.commitHeaderTitleEditor}
              onCancel={options.closeHeaderTitleEditor}
            />
          ) : (
            paneTitle
          )
        }
        conversationProps={{
          focused,
          sessionId: paneSessionId,
          // Kept behind another surface it stands still by its surface (surface-activity.ts `useReadWhileShown`): `hidden`
          // would let go of the rows a return shows at once.
          hidden: false,
          surfaceVisible: visible,
          reconcileOnMount: paneSessionId !== options.requestedSessionId,
          invokeResult: options.invokeResult,
          errors: options.errors,
          submit,
          applySnapshot: paneSessionId ? ignoreSessionReply : options.applySnapshot,
          transitioning: false,
          composerFocusRequest: focused ? options.composerFocusRequest : 0,
          onNewTask: options.conversationNewTask,
          onClearToNewTask: options.conversationClearToNewTask,
          onClearProject: routes.clearProject,
          onResumeSession: options.conversationResumeSession,
          onOpenSessions: routes.openSessions,
          onOpenProjects: options.conversationOpenProjects,
          onOpenSettings: options.openSettings,
          projects: options.projects,
          showProjectSelector: Boolean(draftKey),
          draftMode: Boolean(draftKey),
          draftId: draftKey,
          draftModelSelection: draftKey ? prefs.modelSelection : undefined,
          draftWorkflow: draftKey ? prefs.workflow : undefined,
          draftOrchestrationMode: draftKey ? prefs.orchestrationMode : undefined,
          onDraftModelSelection: draftKey ? routes.stageModelSelection : undefined,
          onRoutePreferenceApplied: options.rememberSessionRouteForNextTask,
          onDraftWorkflow: draftKey ? routes.stageWorkflow : undefined,
          onDraftOrchestrationMode: draftKey ? routes.stageOrchestrationMode : undefined,
          activeProjectPath: paneProjectPath,
          activeProjectLabel: paneProjectLabel,
          onSelectProject: routes.selectProject,
          onOpenCommandSurface: routes.openCommandSurface,
          onOpenFile: routes.openFile,
          onOpenFolder: options.openFolderInSideDock ? routes.openFolder : undefined,
          onOpenSessionDiff: options.openSessionDiffInSideDock ? routes.openSessionDiff : undefined,
          onOpenAgentSession: routes.openAgentSession,
          onInheritSession: options.replaceWithInheritedSession,
          onMoveSessionToProject: options.moveSessionToProject,
          onAddProject: options.addProject,
          paneLeafId: paneOwned ? leafId : undefined,
          ...(heldSnapshot ? { readOnly: true, heldSnapshot } : {}),
        }}
      />
    );
  };
}

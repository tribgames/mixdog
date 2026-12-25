// What a conversation in a window of its own opens outside itself, done here as for the conversations of this window.
import { useEffect, useRef } from 'react';

import type { SeparatePanelKind } from '../../shared/separate-window';
import type { AppSessionCommands } from '../app-root/use-app-session-commands';
import type { AppSessionLifecycle } from '../app-root/use-app-session-lifecycle';
import type { AppTabWorkflow } from '../app-root/use-app-tab-workflow';
import type { AppWorkbenchHubs } from '../app-root/use-app-workbench-hubs';
import type { AppWorkspaceShell } from '../app-root/use-app-workspace-shell';
import { useComposerElementActionValues } from '../app-root/use-composer-element-actions';
import { t } from '../i18n';
import { showErrorToast } from '../notifications';
import { requestOpenDockTab } from '../open-dock-tab-event';
import { useStableEvent } from '../use-stable-event';
import {
  answerConversationRequests,
  type ConversationRequestHandlers,
  type ConversationRequests,
} from './conversation-requests';
import { separateWindows } from './out-parts';
import type { SeparateWindowsSide } from './use-separate-windows';

const PANEL_OF_REVEAL: Readonly<Record<string, SeparatePanelKind>> = {
  'reveal-terminal': 'terminal',
  'reveal-browser': 'browser',
  'reveal-visualize': 'visualize',
};

export function useConversationRequests(
  { showPanelOfOut, bringHome }: SeparateWindowsSide,
  shell: AppWorkspaceShell,
  lifecycle: AppSessionLifecycle,
  commands: AppSessionCommands,
  tabWorkflow: AppTabWorkflow,
  hubs: AppWorkbenchHubs
): void {
  const { taskLifecycle } = lifecycle;
  const { sideDocks, paneWorkspace } = shell;
  const composer = useComposerElementActionValues(shell, hubs);
  const pane = () => paneWorkspace.now().focusedLeafId;
  const handlers = useRef({} as ConversationRequestHandlers);
  Object.assign(handlers.current, {
    'open-session': ({ sessionId }) => taskLifecycle.conversationResumeSession(sessionId),
    'new-task': ({ sessionId, inherit, projectless }) => {
      if (inherit) bringHome(sessionId, () => taskLifecycle.conversationClearToNewTask(sessionId));
      else if (projectless) taskLifecycle.startProjectlessTask();
      else taskLifecycle.conversationNewTask();
    },
    'inherit-session': ({ sessionId, route, compact }) =>
      bringHome(sessionId, () => {
        taskLifecycle
          .replaceWithInheritedSession(sessionId, route, compact === undefined ? undefined : { compact })
          .catch((error: unknown) => showErrorToast(t('The inherited session was not created.'), error));
      }),
    'open-file': ({ project, rel, line, accessToken, column }) => {
      if (sideDocks.workbenchSideLayout.layout.right.length)
        tabWorkflow.openFileInSideDock(pane(), project, rel, line, accessToken, column);
      else tabWorkflow.openFileTab(project, rel, line, accessToken, true);
    },
    'open-folder': ({ project, rel }) => sideDocks.sideViewPlaces.openFolder(pane(), project, rel),
    'open-session-diff': ({ sessionId }) =>
      bringHome(sessionId, (leafId) => hubs.selectWorkbenchSideView('session-diff', leafId)),
    'open-view': ({ sessionId, view, projectPath }) => {
      if (view === 'files') composer.openView(view, pane(), projectPath);
      else showPanelOfOut(view, sessionId);
    },
    'open-palette': ({ mode }) => {
      if (mode !== 'find') {
        shell.setQuickAccessMode(mode);
        return;
      }
      requestOpenDockTab('search');
      window.dispatchEvent(new CustomEvent('mixdog:focus-dock-search'));
    },
    'open-sessions': composer.openSessions,
    'open-projects': taskLifecycle.conversationOpenProjects,
    'add-project': () => hubs.openProjectAdd(),
    'open-settings': ({ section }) => commands.openSettings(section),
  } satisfies ConversationRequestHandlers);

  const reveal = useStableEvent((name: string, detail: unknown) => {
    const kind = PANEL_OF_REVEAL[name];
    if (kind) showPanelOfOut(kind, (detail as ConversationRequests['reveal-browser']).sessionId);
  });
  useEffect(() => {
    const api = separateWindows();
    if (!api) return undefined;
    const answer = answerConversationRequests(api, handlers.current);
    const show = api.on((event) => {
      if (event.type === 'message' && event.part.kind === 'conversation')
        reveal(event.message.name, event.message.detail);
    });
    return () => {
      answer();
      show();
    };
  }, [reveal]);
}
